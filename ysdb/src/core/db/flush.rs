use super::*;

impl Database {
    pub fn flush(&mut self) -> Result<(), Err> {
        let keys: Vec<(String, u32)> = self
            .memtables
            .iter()
            .filter(|(_, mt)| !mt.is_empty())
            .map(|(k, _)| k.clone())
            .collect();
        let mut pending: Vec<((String, u32), SstRef, SsTable)> = Vec::new();
        for (table, cf_id) in keys {
            let Some(mt) = self.memtables.get(&(table.clone(), cf_id)).cloned() else {
                continue;
            };
            if mt.is_empty() {
                continue;
            }
            let file_id = self.manifest.next_file_id.max(1);
            self.manifest.next_file_id = file_id + 1;
            let tmp = sst_tmp_path(&self.path, file_id);
            let finalp = sst_path(&self.path, file_id);
            let entries = mt.to_entries();
            let meta = write_sstable(&*self.fs, &tmp, cf_id, 0, &entries)?;
            self.fs.rename_replace(&tmp, &finalp)?;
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
        if pending.is_empty() {
            self.log.sync()?;
            return Ok(());
        }
        let mpath = manifest_path(&self.path);
        for (_, r, _) in &pending {
            self.manifest.ssts.push(r.clone());
        }
        self.manifest.catalog = self.catalog.clone();
        self.manifest.last_seq = self.next_seq.saturating_sub(1);
        save_manifest(&*self.fs, &mpath, &mut self.manifest)?;
        for (key, _, sst) in pending {
            self.ssts.entry(key).or_default().push(sst);
        }
        self.memtables.clear();
        let new_id = self.next_seq;
        let new_path = with_suffix(&self.path, &format!(".log.{new_id}"));
        let new_log = self.fs.open_rw(&new_path)?;
        self.log = new_log;
        self.log_active_path = new_path;
        self.log.sync()?;
        Ok(())
    }

    pub fn compact(&mut self) -> Result<(), Err> {
        let keys: Vec<(String, u32)> = self.ssts.keys().cloned().collect();
        if keys.is_empty() {
            return Ok(());
        }
        let mpath = manifest_path(&self.path);
        let old_ids: Vec<u64> = self
            .manifest
            .ssts
            .iter()
            .filter(|r| keys.contains(&(r.table.clone(), r.cf_id)))
            .map(|r| r.file_id)
            .collect();
        let mut new_refs: Vec<SstRef> = self
            .manifest
            .ssts
            .iter()
            .filter(|r| !keys.contains(&(r.table.clone(), r.cf_id)))
            .cloned()
            .collect();
        let mut new_handles: Vec<((String, u32), SsTable)> = Vec::new();
        for (table, cf_id) in &keys {
            let versions = self
                .catalog
                .get(table)
                .map(|s| s.versions.max(1) as usize)
                .unwrap_or(1);
            let mut merged: BTreeMap<Vec<u8>, MemEntry> = BTreeMap::new();
            if let Some(list) = self.ssts.remove(&(table.clone(), *cf_id)) {
                for sst in list {
                    for (k, e) in sst.entries()? {
                        merged.insert(k, e);
                    }
                }
            }
            let snap_seqs: Vec<u64> = self.manifest.snapshots.values().copied().collect();
            let ttl_us = self
                .catalog
                .get(table)
                .and_then(|s| s.ttl)
                .map(|t| t.saturating_mul(1_000_000));
            let now = self.clock.now_micros();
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
                for s in &snap_seqs {
                    if let Some((k, _)) = list.iter().find(|(_, e)| e.seq <= *s) {
                        needed.insert(k.clone());
                        snapshot_needed.insert(k.clone());
                    }
                }
                for (k, e) in list {
                    if !needed.contains(&k) {
                        continue;
                    }
                    let expired = ttl_us
                        .is_some_and(|ttl| e.value.is_some() && e.ts.saturating_add(ttl) <= now);
                    if expired && !snapshot_needed.contains(&k) {
                        continue;
                    }
                    kept.insert(k, e);
                }
            }
            if kept.is_empty() {
                continue;
            }
            let file_id = self.manifest.next_file_id.max(1);
            self.manifest.next_file_id = file_id + 1;
            let tmp = sst_tmp_path(&self.path, file_id);
            let finalp = sst_path(&self.path, file_id);
            let meta = write_sstable(&*self.fs, &tmp, *cf_id, 1, &kept)?;
            self.fs.rename_replace(&tmp, &finalp)?;
            let r = SstRef {
                table: table.clone(),
                cf_id: *cf_id,
                file_id,
                level: 1,
                entry_count: meta.entry_count,
                seq_min: meta.seq_min,
                seq_max: meta.seq_max,
                min_key: meta.min_key,
                max_key: meta.max_key,
            };
            let sst = SsTable::open(&*self.fs, &finalp, self.options.verify_on_open)?;
            new_refs.push(r);
            new_handles.push(((table.clone(), *cf_id), sst));
        }
        self.manifest.ssts = new_refs;
        self.manifest.catalog = self.catalog.clone();
        save_manifest(&*self.fs, &mpath, &mut self.manifest)?;
        for id in old_ids {
            let _ = self.fs.remove_file(&sst_path(&self.path, id));
        }
        for (key, sst) in new_handles {
            self.ssts.entry(key).or_default().push(sst);
        }
        if self.ssts.values().any(|list| list.len() >= 8) {
            self.compact()?;
        }
        Ok(())
    }
}
