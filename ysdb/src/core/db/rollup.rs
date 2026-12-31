use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollupAgg {
    Sum,
    Avg,
    Min,
    Max,
    Count,
}

impl Database {
    pub fn rollup(
        &mut self,
        source_table: &str,
        time_column: &str,
        value_column: &str,
        bucket_us: u64,
        dest_table: &str,
        agg: RollupAgg,
    ) -> Result<usize, Err> {
        if bucket_us == 0 {
            return Err(Err::new(ErrCode::InvalidArg, "bucket_us must be > 0"));
        }
        if !self.catalog.tables.contains_key(source_table) {
            return Err(not_found(format!("table '{source_table}' not found")));
        }
        let cells = self.scan_bounded(source_table, b"\x00\x00", None, None, None, None)?;
        type RowAcc = (Option<u64>, Option<Vec<u8>>);
        let mut rows: BTreeMap<Vec<u8>, RowAcc> = BTreeMap::new();
        for c in cells {
            let entry = rows.entry(c.row_key).or_default();
            if c.qualifier == time_column.as_bytes() && c.value.len() == 8 {
                entry.0 = Some(u64::from_be_bytes(c.value.try_into().unwrap()));
            } else if c.qualifier == value_column.as_bytes() {
                entry.1 = Some(c.value);
            }
        }
        let mut buckets: BTreeMap<u64, Vec<f64>> = BTreeMap::new();
        for (_, (t, v)) in rows {
            let (Some(t), Some(v)) = (t, v) else {
                continue;
            };
            let val = if v.len() == 8 {
                f64::from_be_bytes(v.try_into().unwrap())
            } else if v.len() == 4 {
                f32::from_be_bytes(v.try_into().unwrap()) as f64
            } else {
                continue;
            };
            buckets.entry(t / bucket_us).or_default().push(val);
        }
        if buckets.is_empty() {
            return Ok(0);
        }
        self.ensure_table(dest_table)?;
        let mut ops = Vec::new();
        for (bucket, vals) in &buckets {
            let result = match agg {
                RollupAgg::Count => vals.len() as f64,
                RollupAgg::Sum => vals.iter().sum(),
                RollupAgg::Avg => vals.iter().sum::<f64>() / vals.len() as f64,
                RollupAgg::Min => vals.iter().cloned().fold(f64::INFINITY, f64::min),
                RollupAgg::Max => vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
            };
            let row_key = bucket.to_be_bytes().to_vec();
            let bucket_start = bucket.saturating_mul(bucket_us);
            ops.push(WriteOp::Put {
                table: dest_table.to_string(),
                row_key: row_key.clone(),
                family: "cf_default".to_string(),
                qualifier: b"time".to_vec(),
                ts: None,
                value: bucket_start.to_be_bytes().to_vec(),
            });
            ops.push(WriteOp::Put {
                table: dest_table.to_string(),
                row_key,
                family: "cf_default".to_string(),
                qualifier: b"value".to_vec(),
                ts: None,
                value: result.to_be_bytes().to_vec(),
            });
        }
        let count = buckets.len();
        self.write_batch(ops)?;
        Ok(count)
    }
}
