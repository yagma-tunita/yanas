use super::*;

impl Database {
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
            let mut f = self.fs.open_rw(&seg)?;
            let (batches, _) = replay_file(&mut *f, ReplayMode::Lenient)?;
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

    pub fn prune_logs_before(&mut self, before_seq: u64) -> Result<usize, Err> {
        let active = self.log_active_path.clone();
        let mut removed = 0usize;
        for seg in log_segment_files(&*self.fs, &self.path)? {
            if seg == active {
                continue;
            }
            let mut f = self.fs.open_rw(&seg)?;
            let (batches, _) = replay_file(&mut *f, ReplayMode::Lenient)?;
            let mut max_seq = 0u64;
            for b in &batches {
                if let Some(s) = b.last_seq() {
                    max_seq = max_seq.max(s);
                }
            }
            if max_seq < before_seq {
                self.fs.remove_file(&seg)?;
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
        let mut applied = 0u64;
        for seg in log_segment_files(&*self.fs, source_base)? {
            let mut f = self.fs.open_rw(&seg)?;
            let (batches, _) = replay_file(&mut *f, ReplayMode::Lenient)?;
            for batch in batches {
                let mut new_ops = Vec::new();
                let mut first_seq = 0u64;
                for (i, op) in batch.ops.iter().enumerate() {
                    let seq = batch.seq_first + i as u64;
                    if seq < self.next_seq {
                        continue;
                    }
                    let expected = self.next_seq + new_ops.len() as u64;
                    if seq > expected {
                        return Err(corrupt(format!(
                            "log gap while catching up: expected seq {expected}, got {seq}"
                        )));
                    }
                    if let Some(limit) = target_seq
                        && seq > limit
                    {
                        break;
                    }
                    if new_ops.is_empty() {
                        first_seq = seq;
                    }
                    new_ops.push(op.clone());
                }
                if new_ops.is_empty() {
                    continue;
                }
                let nb = LogBatch {
                    seq_first: first_seq,
                    ops: new_ops,
                };
                append_batch(&mut *self.log, &nb, self.options.sync_mode)?;
                for (i, op) in nb.ops.iter().enumerate() {
                    let seq = nb.seq_first + i as u64;
                    self.replay_op(op, seq)?;
                    self.next_seq = seq + 1;
                    applied += 1;
                }
            }
        }
        Ok(applied)
    }
}
