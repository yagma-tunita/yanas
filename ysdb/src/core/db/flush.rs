use super::*;
use crate::core::sstable::write_sstable;
use std::sync::Arc;

impl Database {
    pub fn flush(&mut self) -> Result<(), Err> {
        self.ensure_writable("flush")?;
        self.ensure_no_tx("flush")?;
        self.poll_background_compaction()?;
        let keys: Vec<(String, u32)> = self
            .memtables
            .iter()
            .filter(|(_, mt)| !mt.is_empty())
            .map(|(k, _)| k.clone())
            .collect();
        let mut pending: Vec<((String, u32), SstRef, SsTable)> = Vec::new();
        let mut created: Vec<PathBuf> = Vec::new();
        let result = (|| -> Result<(), Err> {
            for (table, cf_id) in keys {
                let Some(mt) = self.memtables.get(&(table.clone(), cf_id)).cloned() else {
                    continue;
                };
                if mt.is_empty() {
                    continue;
                }
                let file_id = self.manifest.next_file_id.max(1);
                self.manifest.next_file_id = file_id + 1;
                let tmp = sst_tmp_path(&self.path, &table, cf_id, file_id);
                let finalp = sst_path(&self.path, &table, cf_id, file_id);
                if self.fs.exists(&tmp) {
                    let _ = self.fs.remove_file(&tmp);
                }
                let entries = mt.to_entries();
                let meta = write_sstable(&*self.fs, &tmp, &table, cf_id, 0, &entries)?;
                self.fs.rename_replace(&tmp, &finalp)?;
                created.push(finalp.clone());
                let r = SstRef {
                    table: table.clone(),
                    cf_id,
                    file_id,
                    level: 0,
                    entry_count: meta.entry_count,
                    seq_min: meta.seq_min,
                    seq_max: meta.seq_max,
                    min_key: meta.min_key,
                    max_key: meta.max_key,
                };
                let sst = SsTable::open(&*self.fs, &finalp, self.options.verify_on_open)?;
                pending.push(((table, cf_id), r, sst));
            }
            sync_parent_dir(&*self.fs, &self.path)?;
            Ok(())
        })();
        if let Err(e) = result {
            for p in &created {
                let _ = self.fs.remove_file(p);
            }
            return Err(e);
        }
        if pending.is_empty() {
            if self.manifest_dirty {
                let mpath = manifest_path(&self.path);
                let old_catalog = self.manifest.catalog.clone();
                let old_last_seq = self.manifest.last_seq;
                self.manifest.catalog = self.catalog.clone();
                self.manifest.last_seq = self.next_seq.saturating_sub(1);
                if let Err(e) = save_manifest(&*self.fs, &mpath, &mut self.manifest) {
                    self.manifest.catalog = old_catalog;
                    self.manifest.last_seq = old_last_seq;
                    return Err(e);
                }
                self.manifest_dirty = false;
            }
            self.log.sync()?;
            return Ok(());
        }
        let mpath = manifest_path(&self.path);
        let old_ssts = self.manifest.ssts.clone();
        let old_catalog = self.manifest.catalog.clone();
        let old_last_seq = self.manifest.last_seq;
        for (_, r, _) in &pending {
            self.manifest.ssts.push(r.clone());
        }
        self.manifest.catalog = self.catalog.clone();
        self.manifest.last_seq = self.next_seq.saturating_sub(1);
        if let Err(e) = save_manifest(&*self.fs, &mpath, &mut self.manifest) {
            self.manifest.ssts = old_ssts;
            self.manifest.catalog = old_catalog;
            self.manifest.last_seq = old_last_seq;
            for p in &created {
                let _ = self.fs.remove_file(p);
            }
            return Err(e);
        }
        self.manifest_dirty = false;
        for (key, _, sst) in pending {
            self.ssts.entry(key).or_default().push(Arc::new(sst));
        }
        self.memtables.clear();
        let old_log_path = self.log_active_path.clone();
        let old_log_max_seq = self.next_seq.saturating_sub(1);
        let new_id = self.next_seq;
        let new_path = with_suffix(&self.path, &format!(".log.{new_id}"));
        let new_log = self.fs.open_rw(&new_path)?;
        self.log = new_log;
        self.log_active_path = new_path;
        self.log.sync()?;
        let _ = sync_parent_dir(&*self.fs, &self.path);
        let _ = write_log_meta(&*self.fs, &old_log_path, old_log_max_seq);
        let _ = self.collect_garbage();
        if self.options.log_retention_bytes > 0 {
            let _ = self.prune_logs_to_size(self.options.log_retention_bytes);
        }
        self.maybe_compact()?;
        let total_ssts: usize = self.ssts.values().map(Vec::len).sum();
        let stall_at = self.options.compaction_fanout.saturating_mul(2).max(2);
        if self.background.is_some() && total_ssts >= stall_at {
            self.finish_background_compaction(true)?;
        }
        Ok(())
    }

    pub fn compact(&mut self) -> Result<(), Err> {
        self.ensure_writable("compact")?;
        self.ensure_no_tx("compact")?;
        self.finish_background_compaction(true)?;
        let tasks: Vec<CompactTask> = self
            .ssts
            .keys()
            .map(|(table, cf_id)| CompactTask {
                table: table.clone(),
                cf_id: *cf_id,
                level: None,
                dst_level: 1,
            })
            .collect();
        if tasks.is_empty() {
            return Ok(());
        }
        self.compact_tasks(tasks)
    }

    pub fn background_compaction_active(&self) -> bool {
        self.background.is_some()
    }

    /// Wait for the currently scheduled background compaction job (if any)
    /// and install its result atomically.
    pub fn wait_background_compaction(&mut self) -> Result<(), Err> {
        self.finish_background_compaction(true)
    }

    pub(super) fn poll_background_compaction(&mut self) -> Result<(), Err> {
        if self
            .background
            .as_ref()
            .is_some_and(|job| job.join.as_ref().is_some_and(|j| j.is_finished()))
        {
            self.finish_background_compaction(false)?;
        }
        Ok(())
    }

    fn maybe_compact(&mut self) -> Result<(), Err> {
        self.poll_background_compaction()?;
        if self.background.is_some() {
            return Ok(());
        }
        self.start_background_compaction()
    }

    fn start_background_compaction(&mut self) -> Result<(), Err> {
        let fanout = self.options.compaction_fanout;
        if fanout < 2 || self.background.is_some() {
            return Ok(());
        }
        let mut next: Option<CompactTask> = None;
        'outer: for ((table, cf_id), list) in &self.ssts {
            let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
            for sst in list {
                *counts.entry(sst.meta().level).or_insert(0) += 1;
            }
            if let Some((&level, _)) = counts.iter().find(|(_, count)| **count >= fanout) {
                next = Some(CompactTask {
                    table: table.clone(),
                    cf_id: *cf_id,
                    level: Some(level),
                    dst_level: level.saturating_add(1),
                });
                break 'outer;
            }
        }
        let Some(task) = next else {
            return Ok(());
        };
        let key = (task.table.clone(), task.cf_id);
        let sel_refs: Vec<SstRef> = self
            .manifest
            .ssts
            .iter()
            .filter(|r| {
                r.table == task.table
                    && r.cf_id == task.cf_id
                    && task.level.is_none_or(|l| r.level == l)
            })
            .cloned()
            .collect();
        let Some(list) = self.ssts.get(&key) else {
            return Ok(());
        };
        let selected: Vec<Arc<SsTable>> = list
            .iter()
            .filter(|sst| task.level.is_none_or(|l| sst.meta().level == l))
            .cloned()
            .collect();
        if selected.is_empty() || selected.len() != sel_refs.len() {
            return Ok(());
        }
        let versions = self
            .catalog
            .get(&task.table)
            .map(|s| s.versions.max(1) as usize)
            .unwrap_or(1);
        let snap_seqs: Vec<u64> = self.manifest.snapshots.values().copied().collect();
        let ttl_us = self
            .catalog
            .get(&task.table)
            .and_then(|s| s.ttl)
            .map(|t| t.saturating_mul(1_000_000));
        let now = self.clock.now_micros();
        let file_id = self.manifest.next_file_id.max(1);
        self.manifest.next_file_id = file_id
            .checked_add(1)
            .ok_or_else(|| corrupt("sstable file id space exhausted"))?;
        let bg_path = with_suffix(
            &self.path,
            &format!(
                ".sst.{}.{}.{}.bg",
                table_component(&task.table),
                task.cf_id,
                file_id
            ),
        );
        let final_path = sst_path(&self.path, &task.table, task.cf_id, file_id);
        let removed_refs: BTreeSet<(String, u32, u64)> = sel_refs
            .iter()
            .map(|r| (r.table.clone(), r.cf_id, r.file_id))
            .collect();
        let fs = self.fs.clone();
        let table = task.table.clone();
        let cf_id = task.cf_id;
        let dst_level = task.dst_level;
        let worker_bg = bg_path.clone();
        let cleanup_bg = bg_path.clone();
        let join = std::thread::Builder::new()
            .name("ysdb-bg-compact".into())
            .spawn(move || -> Result<BackgroundOutput, Err> {
                let res = (|| -> Result<BackgroundOutput, Err> {
                    let refs: Vec<&SsTable> = selected.iter().map(|a| a.as_ref()).collect();
                    let kept = merge_keep_entries(
                        &table, cf_id, &refs, versions, &snap_seqs, ttl_us, now,
                    )?;
                    if kept.is_empty() {
                        return Ok(BackgroundOutput {
                            new_refs: Vec::new(),
                            files: Vec::new(),
                        });
                    }
                    if fs.exists(&worker_bg) {
                        let _ = fs.remove_file(&worker_bg);
                    }
                    let meta = write_sstable(&*fs, &worker_bg, &table, cf_id, dst_level, &kept)?;
                    let r = SstRef {
                        table: table.clone(),
                        cf_id,
                        file_id,
                        level: dst_level,
                        entry_count: meta.entry_count,
                        seq_min: meta.seq_min,
                        seq_max: meta.seq_max,
                        min_key: meta.min_key,
                        max_key: meta.max_key,
                    };
                    Ok(BackgroundOutput {
                        new_refs: vec![r],
                        files: vec![(worker_bg.clone(), final_path)],
                    })
                })();
                if res.is_err() {
                    let _ = fs.remove_file(&cleanup_bg);
                }
                res
            })
            .map_err(|e| {
                Err::new(
                    ErrCode::Io,
                    format!("failed to spawn background compaction worker: {e}"),
                )
            })?;
        self.background = Some(BackgroundCompaction {
            join: Some(join),
            removed_refs,
            removed_meta: sel_refs,
            bg_paths: vec![bg_path],
        });
        Ok(())
    }

    pub(super) fn finish_background_compaction(&mut self, wait: bool) -> Result<(), Err> {
        let Some(job) = self.background.as_ref() else {
            return Ok(());
        };
        let is_finished = job.join.as_ref().is_some_and(|j| j.is_finished());
        if !wait && !is_finished {
            return Ok(());
        }
        let job = self
            .background
            .take()
            .expect("background job checked above");
        let Some(join) = job.join else {
            return Ok(());
        };
        let joined = join.join();
        let output = match joined {
            Ok(Ok(output)) => output,
            Ok(Err(e)) => {
                for p in &job.bg_paths {
                    let _ = self.fs.remove_file(p);
                }
                return Err(e);
            }
            Err(_) => {
                for p in &job.bg_paths {
                    let _ = self.fs.remove_file(p);
                }
                return Err(Err::new(
                    ErrCode::Internal,
                    "background compaction worker panicked",
                ));
            }
        };
        let present: BTreeSet<(String, u32, u64)> = self
            .manifest
            .ssts
            .iter()
            .map(|r| (r.table.clone(), r.cf_id, r.file_id))
            .collect();
        if !job.removed_refs.iter().all(|r| present.contains(r)) {
            for (bg, finalp) in &output.files {
                let _ = self.fs.remove_file(bg);
                let _ = self.fs.remove_file(finalp);
            }
            for p in &job.bg_paths {
                let _ = self.fs.remove_file(p);
            }
            return Ok(());
        }
        if output.files.len() != output.new_refs.len() {
            for (bg, finalp) in &output.files {
                let _ = self.fs.remove_file(bg);
                let _ = self.fs.remove_file(finalp);
            }
            return Err(corrupt("background compaction output mismatch"));
        }
        let mut new_handles: Vec<Arc<SsTable>> = Vec::new();
        let mut renamed: Vec<PathBuf> = Vec::new();
        let verify = self.options.verify_on_open;
        let install_result = (|| -> Result<(), Err> {
            for ((bg, finalp), r) in output.files.iter().zip(output.new_refs.iter()) {
                if self.fs.exists(finalp) {
                    return Err(corrupt(format!(
                        "background compaction target already exists: {}",
                        finalp.display()
                    )));
                }
                self.fs.rename_replace(bg, finalp)?;
                renamed.push(finalp.clone());
                let sst = SsTable::open(&*self.fs, finalp, verify)?;
                let meta = sst.meta();
                if meta.table != r.table
                    || meta.cf_id != r.cf_id
                    || meta.level != r.level
                    || meta.entry_count != r.entry_count
                    || meta.seq_min != r.seq_min
                    || meta.seq_max != r.seq_max
                    || meta.min_key != r.min_key
                    || meta.max_key != r.max_key
                {
                    return Err(corrupt(format!(
                        "background sstable {} metadata mismatch",
                        finalp.display()
                    )));
                }
                new_handles.push(Arc::new(sst));
            }
            sync_parent_dir(&*self.fs, &self.path)?;
            Ok(())
        })();
        if let Err(e) = install_result {
            for p in &renamed {
                let _ = self.fs.remove_file(p);
            }
            for (bg, _) in &output.files {
                let _ = self.fs.remove_file(bg);
            }
            for p in &job.bg_paths {
                let _ = self.fs.remove_file(p);
            }
            return Err(e);
        }
        let mpath = manifest_path(&self.path);
        let old_manifest_ssts = self.manifest.ssts.clone();
        let mut all_refs: Vec<SstRef> = self
            .manifest
            .ssts
            .iter()
            .filter(|r| {
                !job.removed_refs
                    .contains(&(r.table.clone(), r.cf_id, r.file_id))
            })
            .cloned()
            .collect();
        all_refs.extend(output.new_refs.iter().cloned());
        self.manifest.ssts = all_refs;
        if let Err(e) = save_manifest(&*self.fs, &mpath, &mut self.manifest) {
            self.manifest.ssts = old_manifest_ssts;
            for p in &renamed {
                let _ = self.fs.remove_file(p);
            }
            return Err(e);
        }
        for r in &job.removed_meta {
            let key = (r.table.clone(), r.cf_id);
            if let Some(list) = self.ssts.get_mut(&key)
                && let Some(pos) = list.iter().position(|sst| handle_matches_ref(sst, r))
            {
                list.remove(pos);
            }
        }
        let empty_keys: Vec<(String, u32)> = self
            .ssts
            .iter()
            .filter(|(_, list)| list.is_empty())
            .map(|(k, _)| k.clone())
            .collect();
        for k in empty_keys {
            self.ssts.remove(&k);
        }
        for (r, handle) in output.new_refs.into_iter().zip(new_handles) {
            self.ssts
                .entry((r.table, r.cf_id))
                .or_default()
                .push(handle);
        }
        let _ = self.collect_garbage();
        Ok(())
    }

    pub(super) fn abandon_background_compaction(&mut self) {
        let Some(job) = self.background.take() else {
            return;
        };
        if let Some(join) = job.join {
            match join.join() {
                Ok(Ok(output)) => {
                    for (bg, finalp) in output.files {
                        let _ = self.fs.remove_file(&bg);
                        let _ = self.fs.remove_file(&finalp);
                    }
                    for p in job.bg_paths {
                        let _ = self.fs.remove_file(&p);
                    }
                }
                _ => {
                    for p in job.bg_paths {
                        let _ = self.fs.remove_file(&p);
                    }
                }
            }
        }
    }

    fn merge_keep(
        &self,
        table: &str,
        cf_id: u32,
        selected: &[&SsTable],
    ) -> Result<BTreeMap<Vec<u8>, MemEntry>, Err> {
        let versions = self
            .catalog
            .get(table)
            .map(|s| s.versions.max(1) as usize)
            .unwrap_or(1);
        let snap_seqs: Vec<u64> = self.manifest.snapshots.values().copied().collect();
        let ttl_us = self
            .catalog
            .get(table)
            .and_then(|s| s.ttl)
            .map(|t| t.saturating_mul(1_000_000));
        let now = self.clock.now_micros();
        merge_keep_entries(table, cf_id, selected, versions, &snap_seqs, ttl_us, now)
    }

    fn compact_tasks(&mut self, tasks: Vec<CompactTask>) -> Result<(), Err> {
        let mpath = manifest_path(&self.path);
        let prev_next_file_id = self.manifest.next_file_id;
        let mut next_file_id = prev_next_file_id.max(1);
        let mut created: Vec<PathBuf> = Vec::new();
        let mut new_refs: Vec<SstRef> = Vec::new();
        let mut new_handles: Vec<((String, u32), Arc<SsTable>)> = Vec::new();
        let mut removed_refs: BTreeSet<(String, u32, u64)> = BTreeSet::new();
        let result = (|| -> Result<(), Err> {
            for task in &tasks {
                let sel_refs: Vec<SstRef> = self
                    .manifest
                    .ssts
                    .iter()
                    .filter(|r| {
                        r.table == task.table
                            && r.cf_id == task.cf_id
                            && task.level.is_none_or(|l| r.level == l)
                    })
                    .cloned()
                    .collect();
                if sel_refs.is_empty() {
                    continue;
                }
                let key = (task.table.clone(), task.cf_id);
                let Some(list) = self.ssts.get(&key) else {
                    return Err(corrupt("manifest references sstable set missing in memory"));
                };
                let selected: Vec<&SsTable> = list
                    .iter()
                    .map(|sst| sst.as_ref())
                    .filter(|sst| task.level.is_none_or(|l| sst.meta().level == l))
                    .collect();
                if selected.len() != sel_refs.len() {
                    return Err(corrupt(format!(
                        "manifest/in-memory sstable mismatch for '{}/{}'",
                        task.table, task.cf_id
                    )));
                }
                let kept = self.merge_keep(&task.table, task.cf_id, &selected)?;
                for r in &sel_refs {
                    removed_refs.insert((r.table.clone(), r.cf_id, r.file_id));
                }
                if kept.is_empty() {
                    continue;
                }
                let file_id = next_file_id;
                next_file_id = next_file_id
                    .checked_add(1)
                    .ok_or_else(|| corrupt("sstable file id space exhausted"))?;
                let tmp = sst_tmp_path(&self.path, &task.table, task.cf_id, file_id);
                let finalp = sst_path(&self.path, &task.table, task.cf_id, file_id);
                if self.fs.exists(&tmp) {
                    let _ = self.fs.remove_file(&tmp);
                }
                let meta = write_sstable(
                    &*self.fs,
                    &tmp,
                    &task.table,
                    task.cf_id,
                    task.dst_level,
                    &kept,
                )?;
                self.fs.rename_replace(&tmp, &finalp)?;
                created.push(finalp.clone());
                let r = SstRef {
                    table: task.table.clone(),
                    cf_id: task.cf_id,
                    file_id,
                    level: task.dst_level,
                    entry_count: meta.entry_count,
                    seq_min: meta.seq_min,
                    seq_max: meta.seq_max,
                    min_key: meta.min_key,
                    max_key: meta.max_key,
                };
                let sst = SsTable::open(&*self.fs, &finalp, self.options.verify_on_open)?;
                new_refs.push(r);
                new_handles.push((key, Arc::new(sst)));
            }
            sync_parent_dir(&*self.fs, &self.path)?;
            Ok(())
        })();
        if let Err(e) = result {
            for p in &created {
                let _ = self.fs.remove_file(p);
            }
            return Err(e);
        }
        let old_manifest_ssts = self.manifest.ssts.clone();
        let mut all_refs: Vec<SstRef> = self
            .manifest
            .ssts
            .iter()
            .filter(|r| !removed_refs.contains(&(r.table.clone(), r.cf_id, r.file_id)))
            .cloned()
            .collect();
        all_refs.extend(new_refs);
        self.manifest.ssts = all_refs;
        self.manifest.next_file_id = next_file_id;
        if let Err(e) = save_manifest(&*self.fs, &mpath, &mut self.manifest) {
            self.manifest.ssts = old_manifest_ssts;
            self.manifest.next_file_id = prev_next_file_id;
            for p in &created {
                let _ = self.fs.remove_file(p);
            }
            return Err(e);
        }
        for task in &tasks {
            let key = (task.table.clone(), task.cf_id);
            if let Some(list) = self.ssts.get_mut(&key) {
                match task.level {
                    Some(level) => list.retain(|sst| sst.meta().level != level),
                    None => list.clear(),
                }
            }
            if self.ssts.get(&key).is_some_and(Vec::is_empty) {
                self.ssts.remove(&key);
            }
        }
        for (key, sst) in new_handles {
            self.ssts.entry(key).or_default().push(sst);
        }
        let _ = self.collect_garbage();
        Ok(())
    }
}

#[derive(Clone)]
struct CompactTask {
    table: String,
    cf_id: u32,
    level: Option<u32>,
    dst_level: u32,
}

pub(super) struct BackgroundOutput {
    new_refs: Vec<SstRef>,
    files: Vec<(PathBuf, PathBuf)>,
}

pub(super) struct BackgroundCompaction {
    join: Option<std::thread::JoinHandle<Result<BackgroundOutput, Err>>>,
    removed_refs: BTreeSet<(String, u32, u64)>,
    removed_meta: Vec<SstRef>,
    bg_paths: Vec<PathBuf>,
}

fn handle_matches_ref(sst: &SsTable, r: &SstRef) -> bool {
    let meta = sst.meta();
    meta.table == r.table
        && meta.cf_id == r.cf_id
        && meta.level == r.level
        && meta.entry_count == r.entry_count
        && meta.seq_min == r.seq_min
        && meta.seq_max == r.seq_max
        && meta.min_key == r.min_key
        && meta.max_key == r.max_key
}

fn merge_keep_entries(
    table: &str,
    cf_id: u32,
    selected: &[&SsTable],
    versions: usize,
    snap_seqs: &[u64],
    ttl_us: Option<u64>,
    now: u64,
) -> Result<BTreeMap<Vec<u8>, MemEntry>, Err> {
    let mut merged: BTreeMap<Vec<u8>, MemEntry> = BTreeMap::new();
    for sst in selected {
        for (k, e) in sst.entries()? {
            merged.insert(k, e);
        }
    }
    let mut groups: BTreeMap<CellKey, Vec<(Vec<u8>, MemEntry)>> = BTreeMap::new();
    for (k, e) in merged {
        let ik = decode_key(&k)?;
        groups
            .entry((ik.row_key, ik.cf_id, ik.qualifier))
            .or_default()
            .push((k, e));
    }
    let mut kept: BTreeMap<Vec<u8>, MemEntry> = BTreeMap::new();
    for list in groups.into_values() {
        let mut needed: BTreeSet<Vec<u8>> = BTreeSet::new();
        for (k, _) in list.iter().take(versions) {
            needed.insert(k.clone());
        }
        let mut snapshot_needed: BTreeSet<Vec<u8>> = BTreeSet::new();
        for s in snap_seqs {
            if let Some((k, _)) = list.iter().find(|(_, e)| e.seq <= *s) {
                needed.insert(k.clone());
                snapshot_needed.insert(k.clone());
            }
        }
        for (k, e) in list {
            if !needed.contains(&k) {
                continue;
            }
            let expired =
                ttl_us.is_some_and(|ttl| e.value.is_some() && e.ts.saturating_add(ttl) <= now);
            if expired && !snapshot_needed.contains(&k) {
                continue;
            }
            kept.insert(k, e);
        }
    }
    let _ = (table, cf_id);
    Ok(kept)
}

pub(super) fn cleanup_stale_background_files(fs: &dyn FileSystem, base: &Path) -> Result<(), Err> {
    let parent = match base.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let fname = base
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let prefix = format!("{fname}.sst.");
    let mut removed = false;
    for name in fs.list_dir(&parent)? {
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('.').collect();
        if parts.len() == 4 && parts[3] == "bg" && fs.remove_file(&parent.join(&name)).is_ok() {
            removed = true;
        }
    }
    if removed {
        let _ = fs.sync_dir(&parent);
    }
    Ok(())
}
