use super::*;

impl Database {
    pub fn backup_to(&self, target_base: &Path) -> Result<(), Err> {
        self.ensure_no_tx("backup")?;
        if self.fs.exists(target_base) {
            return Err(Err::new(ErrCode::Exists, "backup target already exists"));
        }
        let mut created = Vec::new();
        let result = self.backup_to_inner(target_base, &mut created);
        if result.is_err() {
            for path in created {
                let _ = self.fs.remove_file(&path);
            }
        }
        result
    }

    fn backup_to_inner(&self, target_base: &Path, created: &mut Vec<PathBuf>) -> Result<(), Err> {
        let copy = |src: &Path, dst: &Path, created: &mut Vec<PathBuf>| -> Result<(), Err> {
            let data = self.fs.read_all(src)?;
            let mut f = self.fs.create_new(dst)?;
            created.push(dst.to_path_buf());
            f.write_at(0, &data)?;
            f.sync()?;
            Ok(())
        };
        let parent = match target_base.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let marker = backup_marker_path(target_base);
        let mut marker_file = self.fs.create_new(&marker)?;
        created.push(marker.clone());
        marker_file.write_at(0, b"ysdb backup in progress\n")?;
        marker_file.sync()?;
        drop(marker_file);
        let dst_lock = with_suffix(target_base, ".lock");
        let mut lock_file = self.fs.create_new(&dst_lock)?;
        created.push(dst_lock);
        lock_file.sync()?;
        drop(lock_file);
        let _ = self.fs.sync_dir(&parent);

        // Copy data dependencies first and the manifest last. Every file is
        // fsynced; the parent directory is synced and the marker is removed
        // only after the complete set is durable.
        copy(&self.path, target_base, created)?;
        for r in &self.manifest.ssts {
            let src = sst_path(&self.path, &r.table, r.cf_id, r.file_id);
            let dst = sst_path(target_base, &r.table, r.cf_id, r.file_id);
            if self.fs.exists(&src) {
                copy(&src, &dst, created)?;
            }
        }
        let src_name = self
            .path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dst_name = target_base
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        for seg in self.log_segments()? {
            let name = seg
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let suffix = name.strip_prefix(&src_name).unwrap_or(&name);
            let dst = parent.join(format!("{dst_name}{suffix}"));
            copy(&seg, &dst, created)?;
        }
        let topo_src = topology_path(&self.path);
        if self.fs.exists(&topo_src) {
            copy(&topo_src, &topology_path(target_base), created)?;
        }
        copy(
            &manifest_path(&self.path),
            &manifest_path(target_base),
            created,
        )?;
        self.fs.sync_dir(&parent)?;
        self.fs.remove_file(&marker)?;
        created.retain(|p| p != &marker);
        let _ = self.fs.sync_dir(&parent);
        Ok(())
    }
    pub fn fork_to(
        source_base: &Path,
        target_base: &Path,
        at_seq: Option<u64>,
    ) -> Result<Database, Err> {
        if target_base.exists() {
            return Err(Err::new(ErrCode::Exists, "branch target already exists"));
        }
        let result = (|| -> Result<Database, Err> {
            let mut target = Database::open(target_base)?;
            let applied = target.catch_up_from(source_base, at_seq)?;
            target.flush()?;
            if applied == 0 && target.applied_seq() == 0 {
                return Err(Err::new(
                    ErrCode::Corrupt,
                    "fork source has no log history to replay",
                ));
            }
            Ok(target)
        })();
        if result.is_err() {
            cleanup_database_files(target_base);
        }
        result
    }

    pub fn apply_log_bytes(&mut self, bytes: &[u8]) -> Result<u64, Err> {
        self.ensure_writable("apply_log_bytes")?;
        self.ensure_no_tx("apply_log_bytes")?;
        let batches = crate::core::log::decode_stream(bytes, ReplayMode::Lenient)?;
        self.apply_stream_batches(batches, None, false)
    }

    /// Apply a partition-filtered replication stream. Source sequence numbers
    /// of omitted operations appear as gaps; `next_seq` jumps over each gap so
    /// applied source seqs stay meaningful for incremental pulls.
    pub fn apply_filtered_log_bytes(&mut self, bytes: &[u8]) -> Result<u64, Err> {
        self.ensure_writable("apply_filtered_log_bytes")?;
        self.ensure_no_tx("apply_filtered_log_bytes")?;
        let batches = crate::core::log::decode_stream(bytes, ReplayMode::Lenient)?;
        self.apply_stream_batches(batches, None, true)
    }

    fn apply_stream_batches(
        &mut self,
        batches: Vec<LogBatch>,
        target_seq: Option<u64>,
        allow_gaps: bool,
    ) -> Result<u64, Err> {
        let mut pending: Vec<LogBatch> = Vec::new();
        let mut next_seq = self.next_seq;
        let mut applied = 0u64;
        let mut preview = self.catalog.clone();
        for batch in batches {
            let mut new_ops = Vec::new();
            let mut first_seq = 0u64;
            for (i, op) in batch.ops.iter().enumerate() {
                let seq = batch.seq_first + i as u64;
                if seq < self.next_seq {
                    continue;
                }
                if let Some(limit) = target_seq
                    && seq > limit
                {
                    break;
                }
                if seq > next_seq {
                    if !allow_gaps {
                        return Err(corrupt(format!(
                            "log gap while applying stream: expected {next_seq}, got {seq}"
                        )));
                    }
                    next_seq = seq;
                }
                if seq < next_seq {
                    continue;
                }
                validate_preview_op(&mut preview, op)?;
                if new_ops.is_empty() {
                    first_seq = seq;
                }
                new_ops.push(op.clone());
                next_seq += 1;
                applied += 1;
            }
            if !new_ops.is_empty() {
                pending.push(LogBatch {
                    seq_first: first_seq,
                    ops: new_ops,
                });
            }
            if let Some(limit) = target_seq
                && next_seq > limit
            {
                break;
            }
        }
        // Validation above guarantees replay_op cannot fail; append every
        // pending batch before exposing it in memory.
        for nb in pending {
            append_batch(&mut *self.log, &nb, self.options.sync_mode)?;
            for (i, op) in nb.ops.iter().enumerate() {
                let seq = nb.seq_first + i as u64;
                self.replay_op(op, seq)?;
                self.next_seq = seq + 1;
            }
        }
        Ok(applied)
    }

    pub fn applied_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    pub fn latest_seq(&self) -> u64 {
        self.applied_seq()
    }

    pub fn log_path(&self) -> PathBuf {
        self.log_active_path.clone()
    }

    pub fn log_segments(&self) -> Result<Vec<PathBuf>, Err> {
        log_segment_files(&*self.fs, &self.path)
    }

    pub fn log_changes_since(&self, since_seq: u64) -> Result<Vec<Change>, Err> {
        let mut out = Vec::new();
        for seg in self.log_segments()? {
            let mut f = self.fs.open_read(&seg)?;
            let (batches, _) = replay_file_readonly(&mut *f, ReplayMode::Lenient)?;
            for batch in batches {
                for (i, op) in batch.ops.iter().enumerate() {
                    let seq = batch.seq_first + i as u64;
                    if seq <= since_seq {
                        continue;
                    }
                    match op {
                        LogOp::Put {
                            table,
                            cf_id,
                            ts,
                            row_key,
                            qualifier,
                            value,
                        } => out.push(Change {
                            seq,
                            table: table.clone(),
                            cf_id: *cf_id,
                            ts: *ts,
                            row_key: row_key.clone(),
                            qualifier: qualifier.clone(),
                            value: Some(value.clone()),
                        }),
                        LogOp::Delete {
                            table,
                            cf_id,
                            ts,
                            row_key,
                            qualifier,
                        } => out.push(Change {
                            seq,
                            table: table.clone(),
                            cf_id: *cf_id,
                            ts: *ts,
                            row_key: row_key.clone(),
                            qualifier: qualifier.clone(),
                            value: None,
                        }),
                        _ => {}
                    }
                }
            }
        }
        out.sort_by_key(|c| c.seq);
        Ok(out)
    }

    fn durable_manifest_seq(&self) -> Result<u64, Err> {
        // A log segment is only prunable if every durable manifest slot is
        // already past it: if the newest slot later becomes unreadable, the
        // previous generation must still be able to replay from its last_seq.
        let mpath = manifest_path(&self.path);
        let (older, newer) = crate::core::manifest::load_manifest_generations(&*self.fs, &mpath)?;
        Ok(match (&older, &newer) {
            (Some(a), Some(b)) => a.last_seq.min(b.last_seq),
            (None, Some(b)) => b.last_seq,
            (Some(a), None) => a.last_seq,
            (None, None) => self.manifest.last_seq,
        })
    }

    fn segment_max_seq(&self, seg: &Path) -> Result<(u64, bool), Err> {
        let mut f = self.fs.open_read(seg)?;
        let (batches, _) = replay_file_readonly(&mut *f, ReplayMode::Lenient)?;
        let mut max_seq = 0u64;
        for b in &batches {
            if let Some(s) = b.last_seq() {
                max_seq = max_seq.max(s);
            }
        }
        Ok((max_seq, batches.is_empty()))
    }

    /// Prune covered inactive log segments oldest-first until the total log
    /// directory size is at most `limit_bytes`. The active segment and any
    /// segment past the older manifest generation's `last_seq` are retained.
    pub fn prune_logs_to_size(&mut self, limit_bytes: u64) -> Result<usize, Err> {
        self.ensure_writable("prune_logs")?;
        self.ensure_no_tx("prune_logs")?;
        if limit_bytes == 0 {
            return Ok(0);
        }
        let active = self.log_active_path.clone();
        let durable_seq = self.durable_manifest_seq()?;
        let segs = log_segment_files(&*self.fs, &self.path)?;
        let mut total = 0u64;
        for seg in &segs {
            total = total.saturating_add(self.fs.open_read(seg)?.len()?);
        }
        if total <= limit_bytes {
            return Ok(0);
        }
        let mut removed = 0usize;
        for seg in segs {
            if total <= limit_bytes {
                break;
            }
            if seg == active {
                continue;
            }
            let (max_seq, empty) = self.segment_max_seq(&seg)?;
            if !(empty || max_seq <= durable_seq) {
                continue;
            }
            let len = self.fs.open_read(&seg)?.len()?;
            self.fs.remove_file(&seg)?;
            let _ = self.fs.remove_file(&with_suffix(&seg, ".meta"));
            total = total.saturating_sub(len);
            removed += 1;
        }
        Ok(removed)
    }

    pub fn prune_logs_before(&mut self, before_seq: u64) -> Result<usize, Err> {
        self.ensure_writable("prune_logs")?;
        self.ensure_no_tx("prune_logs")?;
        let active = self.log_active_path.clone();
        let durable_seq = self.durable_manifest_seq()?;
        let mut removed = 0usize;
        for seg in log_segment_files(&*self.fs, &self.path)? {
            if seg == active {
                continue;
            }
            let mut f = self.fs.open_read(&seg)?;
            let (batches, _) = replay_file_readonly(&mut *f, ReplayMode::Lenient)?;
            let mut max_seq = 0u64;
            for b in &batches {
                if let Some(s) = b.last_seq() {
                    max_seq = max_seq.max(s);
                }
            }
            let durable = batches.is_empty() || max_seq <= durable_seq;
            if durable && max_seq < before_seq {
                self.fs.remove_file(&seg)?;
                let _ = self.fs.remove_file(&with_suffix(&seg, ".meta"));
                removed += 1;
            }
        }
        Ok(removed)
    }

    pub fn catch_up_from(
        &mut self,
        source_base: &Path,
        target_seq: Option<u64>,
    ) -> Result<u64, Err> {
        self.ensure_writable("catch_up_from")?;
        self.ensure_no_tx("catch_up_from")?;
        let mut batches = Vec::new();
        for seg in log_segment_files(&*self.fs, source_base)? {
            let mut f = self.fs.open_read(&seg)?;
            let (mut seg_batches, _) = replay_file_readonly(&mut *f, ReplayMode::Lenient)?;
            batches.append(&mut seg_batches);
        }
        self.apply_stream_batches(batches, target_seq, false)
    }

    /// Export all log records for one topology partition (catalog records plus
    /// matching row-key data records, preserving original source seqs) into a
    /// fresh database at `target_base`, flush and deep-verify the target.
    pub fn export_partition_to(
        &self,
        partition_name: &str,
        target_base: &Path,
    ) -> Result<PartitionExport, Err> {
        let Some(topo) = self.topology.as_ref() else {
            return Err(Err::new(ErrCode::NotFound, "topology is not configured"));
        };
        let Some(part) = topo.partitions.iter().find(|p| p.name == partition_name) else {
            return Err(not_found(format!("partition '{partition_name}' not found")));
        };
        if self.fs.exists(target_base) {
            return Err(Err::new(ErrCode::Exists, "export target already exists"));
        }
        let start = part.start_key.clone();
        let end = part.end_key.clone();
        let mut bytes = Vec::new();
        let mut ops = 0usize;
        for seg in self.log_segments()? {
            let mut f = self.fs.open_read(&seg)?;
            let (batches, _) = replay_file_readonly(&mut *f, ReplayMode::Lenient)?;
            for batch in batches {
                for (i, op) in batch.ops.iter().enumerate() {
                    let seq = batch.seq_first + i as u64;
                    let include = match op {
                        LogOp::CreateTable { .. } | LogOp::DropTable { .. } => true,
                        LogOp::Put { row_key, .. } | LogOp::Delete { row_key, .. } => {
                            row_key.as_slice() >= start.as_slice()
                                && end.as_deref().is_none_or(|e| row_key.as_slice() < e)
                        }
                    };
                    if !include {
                        continue;
                    }
                    let rec = encode_record(&LogBatch {
                        seq_first: seq,
                        ops: vec![op.clone()],
                    })?;
                    bytes.extend_from_slice(&rec);
                    ops += 1;
                }
            }
        }
        let options = Options {
            sync_mode: self.options.sync_mode,
            ..Options::default()
        };
        let result = (|| -> Result<PartitionExport, Err> {
            let mut dst = Self::open_shared(
                target_base,
                self.fs.clone(),
                Box::new(crate::core::clock::SystemClock),
                options,
            )?;
            let applied_ops = dst.apply_filtered_log_bytes(&bytes)?;
            dst.flush()?;
            let rep = dst.verify_integrity()?;
            Ok(PartitionExport {
                partition: partition_name.to_string(),
                ops,
                applied_ops,
                applied_seq: rep.applied_seq,
                tables: rep.tables,
                sst_files: rep.sst_files,
            })
        })();
        if result.is_err() {
            cleanup_target_prefix(&*self.fs, target_base);
        }
        result
    }
}

fn cleanup_target_prefix(fs: &dyn FileSystem, base: &Path) {
    let Some(fname) = base.file_name().map(|s| s.to_string_lossy().into_owned()) else {
        return;
    };
    let parent = base
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let prefix = format!("{fname}.");
    if let Ok(entries) = fs.list_dir(parent) {
        for name in entries {
            if name == fname || name.starts_with(&prefix) {
                let _ = fs.remove_file(&parent.join(name));
            }
        }
    }
}

fn cleanup_database_files(base: &Path) {
    let Some(fname) = base.file_name().map(|s| s.to_string_lossy().into_owned()) else {
        return;
    };
    let parent = base
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let prefix = format!("{fname}.");
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == fname || name.starts_with(&prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn validate_preview_op(catalog: &mut Catalog, op: &LogOp) -> Result<(), Err> {
    match op {
        LogOp::CreateTable { name, schema } => {
            let schema = TableSchema::decode(schema)?;
            if schema.name != *name {
                return Err(corrupt("log table name does not match schema name"));
            }
            catalog.tables.insert(name.clone(), schema);
        }
        LogOp::DropTable { name } => {
            catalog.tables.remove(name);
        }
        LogOp::Put { table, cf_id, .. } | LogOp::Delete { table, cf_id, .. } => {
            let Some(schema) = catalog.tables.get(table) else {
                return Err(corrupt(format!(
                    "log operation references unknown table '{table}'"
                )));
            };
            if !schema.families.values().any(|&id| id == *cf_id) {
                return Err(corrupt(format!(
                    "cf_id {cf_id} not in table '{table}' during apply"
                )));
            }
        }
    }
    Ok(())
}
