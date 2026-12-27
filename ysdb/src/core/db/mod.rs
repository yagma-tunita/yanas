use crate::core::catalog::{Catalog, TableSchema};
use crate::core::clock::{Clock, SystemClock};
use crate::core::error::{Err, ErrCode};
use crate::core::fs::{FileOps, FileSystem, StdFs};
use crate::core::keys::{InternalKey, cell_end, cell_start, decode_key, encode_key};
use crate::core::log::{LogBatch, LogOp, ReplayMode, SyncMode, append_batch, replay_file};
use crate::core::manifest::{ManifestData, SstRef, load_manifest, save_manifest};
use crate::core::memtable::MemTable;
use crate::core::sstable::{SsTable, write_sstable};
use crate::core::types::{Change, MemEntry, ScanEntry, Version, WriteOp};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

type CellKey = (Vec<u8>, u32, Vec<u8>);
pub type KvPair = (Vec<u8>, Vec<u8>);

const HEADER_MAGIC: &[u8; 8] = b"YANASDB\0";
const HEADER_BYTES: usize = 32;

#[derive(Debug, Clone)]
pub struct Options {
    pub sync_mode: SyncMode,
    pub replay_mode: ReplayMode,
    pub create_if_missing: bool,
    pub verify_on_open: bool,
    pub auto_flush_entries: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            sync_mode: SyncMode::Full,
            replay_mode: ReplayMode::Lenient,
            create_if_missing: true,
            verify_on_open: true,
            auto_flush_entries: 10_000,
        }
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn corrupt(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::Corrupt, msg)
}

fn not_found(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::NotFound, msg)
}

fn encode_header() -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_BYTES);
    out.extend_from_slice(HEADER_MAGIC);
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let crc = crate::core::crc32c::crc32c(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

fn validate_header(bytes: &[u8]) -> Result<(), Err> {
    if bytes.len() < HEADER_BYTES {
        return Err(corrupt("database main file header truncated"));
    }
    if &bytes[0..8] != HEADER_MAGIC {
        return Err(corrupt("bad database magic"));
    }
    let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if version != 1 {
        return Err(corrupt(format!(
            "unsupported database format version {version}"
        )));
    }
    let stored = u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]);
    let actual = crate::core::crc32c::crc32c(&bytes[0..28]);
    if stored != actual {
        return Err(corrupt("database header crc mismatch"));
    }
    Ok(())
}

pub struct Database {
    path: PathBuf,
    fs: Box<dyn FileSystem>,
    clock: Box<dyn Clock>,
    options: Options,
    catalog: Catalog,
    manifest: ManifestData,
    ssts: BTreeMap<(String, u32), Vec<SsTable>>,
    memtables: BTreeMap<(String, u32), MemTable>,
    changes: Vec<Change>,
    next_seq: u64,
    log: Box<dyn FileOps>,
    log_active_path: PathBuf,
    _lock: Box<dyn FileOps>,
}

fn log_segment_files(fs: &dyn FileSystem, base: &Path) -> Result<Vec<PathBuf>, Err> {
    let parent = match base.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let fname = base
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let prefix = format!("{fname}.log");
    let mut segs: Vec<(u64, PathBuf)> = Vec::new();
    for name in fs.list_dir(&parent)? {
        if name == prefix {
            segs.push((0, parent.join(name)));
        } else if let Some(rest) = name.strip_prefix(&format!("{prefix}."))
            && let Ok(n) = rest.parse::<u64>()
        {
            segs.push((n, parent.join(name)));
        }
    }
    segs.sort_by_key(|(n, _)| *n);
    Ok(segs.into_iter().map(|(_, p)| p).collect())
}

fn sst_path(base: &Path, file_id: u64) -> PathBuf {
    with_suffix(base, &format!(".sst.{file_id}"))
}

fn sst_tmp_path(base: &Path, file_id: u64) -> PathBuf {
    with_suffix(base, &format!(".sst.{file_id}.tmp"))
}

fn manifest_path(base: &Path) -> PathBuf {
    with_suffix(base, ".manifest")
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Err> {
        Self::open_with(
            path,
            Box::new(StdFs::new()),
            Box::new(SystemClock),
            Options::default(),
        )
    }

    pub fn open_with(
        path: impl AsRef<Path>,
        fs: Box<dyn FileSystem>,
        clock: Box<dyn Clock>,
        options: Options,
    ) -> Result<Self, Err> {
        let path = path.as_ref().to_path_buf();
        let main_path = &path;
        let lock_path = with_suffix(&path, ".lock");

        let mut lock = fs.open_rw(&lock_path)?;
        if !lock.try_lock()? {
            return Err(Err::new(
                ErrCode::Io,
                format!("database '{}' is locked", path.display()),
            ));
        }

        if fs.exists(main_path) {
            let bytes = fs.read_all(main_path)?;
            validate_header(&bytes)?;
        } else if options.create_if_missing {
            let header = encode_header();
            let mut main = fs.create_new(main_path)?;
            main.write_at(0, &header)?;
            main.sync()?;
        } else {
            return Err(not_found(format!(
                "database '{}' does not exist",
                path.display()
            )));
        }

        let mpath = manifest_path(&path);
        let mut manifest = load_manifest(&*fs, &mpath)?.unwrap_or_default();
        if manifest.next_file_id == 0 {
            manifest.next_file_id = 1;
        }
        let loaded_catalog = manifest.catalog.clone();

        let segments = log_segment_files(&*fs, &path)?;
        let mut batches = Vec::new();
        let mut max_seq = 0u64;
        for seg in &segments {
            let mut f = fs.open_rw(seg)?;
            let (b, report) = replay_file(&mut *f, options.replay_mode)?;
            batches.extend(b);
            if let Some(m) = report.max_seq {
                max_seq = max_seq.max(m);
            }
        }
        let log_active_path = segments
            .last()
            .cloned()
            .unwrap_or_else(|| with_suffix(&path, ".log"));
        let log = fs.open_rw(&log_active_path)?;
        let next_seq = manifest.last_seq.max(max_seq) + 1;
        let mut db = Self {
            path: path.clone(),
            fs,
            clock,
            options,
            catalog: loaded_catalog,
            manifest,
            ssts: BTreeMap::new(),
            memtables: BTreeMap::new(),
            changes: Vec::new(),
            next_seq,
            log,
            log_active_path,
            _lock: lock,
        };
        for batch in batches {
            for (i, op) in batch.ops.iter().enumerate() {
                let seq = batch.seq_first + i as u64;
                if seq <= db.manifest.last_seq {
                    continue;
                }
                db.replay_op(op, seq)?;
            }
        }
        db.open_manifest_ssts()?;
        Ok(db)
    }

    fn open_manifest_ssts(&mut self) -> Result<(), Err> {
        let refs: Vec<SstRef> = self.manifest.ssts.clone();
        let mut opened: BTreeMap<(String, u32), Vec<SsTable>> = BTreeMap::new();
        let mut keep_refs = Vec::new();
        for r in refs {
            let table_exists = self.catalog.tables.contains_key(&r.table);
            let family_valid = self
                .catalog
                .get(&r.table)
                .map(|s| s.families.values().any(|&id| id == r.cf_id))
                .unwrap_or(false);
            if !table_exists || !family_valid {
                continue;
            }
            let path = sst_path(&self.path, r.file_id);
            let sst = SsTable::open(&*self.fs, &path, self.options.verify_on_open)?;
            let meta = sst.meta();
            if meta.cf_id != r.cf_id
                || meta.entry_count != r.entry_count
                || meta.min_key != r.min_key
                || meta.max_key != r.max_key
            {
                return Err(corrupt(format!(
                    "sstable {} metadata does not match manifest",
                    path.display()
                )));
            }
            opened
                .entry((r.table.clone(), r.cf_id))
                .or_default()
                .push(sst);
            if r.file_id >= self.manifest.next_file_id {
                self.manifest.next_file_id = r.file_id + 1;
            }
            keep_refs.push(r);
        }
        self.manifest.ssts = keep_refs;
        self.ssts = opened;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    pub fn now_micros(&self) -> u64 {
        self.clock.now_micros()
    }

    pub fn create_table(&mut self, schema: TableSchema) -> Result<(), Err> {
        if self.catalog.tables.contains_key(&schema.name) {
            return Err(Err::new(
                ErrCode::Exists,
                format!("table '{}' already exists", schema.name),
            ));
        }
        let encoded = schema.encode()?;
        let name = schema.name.clone();
        let seq = self.next_seq;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::CreateTable {
                name: name.clone(),
                schema: encoded,
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.insert(name, schema);
        self.next_seq = seq + 1;
        Ok(())
    }

    pub fn drop_table(&mut self, name: &str) -> Result<(), Err> {
        if !self.catalog.tables.contains_key(name) {
            return Err(not_found(format!("table '{name}' not found")));
        }
        let seq = self.next_seq;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::DropTable {
                name: name.to_string(),
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.remove(name);
        self.memtables.retain(|(t, _), _| t != name);
        self.changes.retain(|c| c.table != name);
        let keys: Vec<(String, u32)> = self
            .ssts
            .keys()
            .filter(|(t, _)| t == name)
            .cloned()
            .collect();
        for k in keys {
            self.ssts.remove(&k);
        }
        let mut old_files = Vec::new();
        self.manifest.ssts.retain(|s| {
            if s.table == name {
                old_files.push(s.file_id);
                false
            } else {
                true
            }
        });
        self.manifest.catalog = self.catalog.clone();
        let mpath = manifest_path(&self.path);
        save_manifest(&*self.fs, &mpath, &mut self.manifest)?;
        for fid in old_files {
            let _ = self.fs.remove_file(&sst_path(&self.path, fid));
        }
        self.next_seq = seq + 1;
        Ok(())
    }

    pub fn create_family(&mut self, table: &str, family: &str) -> Result<u32, Err> {
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?
            .clone();
        if let Some(id) = schema.family_id(family) {
            return Ok(id);
        }
        let mut updated = schema;
        let id = updated.ensure_family(family);
        let encoded = updated.encode()?;
        let seq = self.next_seq;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::CreateTable {
                name: table.to_string(),
                schema: encoded,
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.insert(table.to_string(), updated);
        self.next_seq = seq + 1;
        Ok(id)
    }

    fn lookup_family(&self, table: &str, family: &str) -> Result<u32, Err> {
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?;
        schema.family_id(family).ok_or_else(|| {
            not_found(format!(
                "column family '{family}' not found in table '{table}'"
            ))
        })
    }

    pub fn write_batch(&mut self, ops: Vec<WriteOp>) -> Result<Vec<(u64, u64)>, Err> {
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        let seq_first = self.next_seq;
        let mut log_ops = Vec::with_capacity(ops.len());
        let mut prepared = Vec::with_capacity(ops.len());
        for (i, op) in ops.into_iter().enumerate() {
            let seq = seq_first + i as u64;
            match op {
                WriteOp::Put {
                    table,
                    row_key,
                    family,
                    qualifier,
                    ts,
                    value,
                } => {
                    let cf_id = self.lookup_family(&table, &family)?;
                    let ts = ts.unwrap_or_else(|| self.clock.now_micros());
                    log_ops.push(LogOp::Put {
                        table: table.clone(),
                        cf_id,
                        ts,
                        row_key: row_key.clone(),
                        qualifier: qualifier.clone(),
                        value: value.clone(),
                    });
                    prepared.push((seq, table, cf_id, ts, row_key, qualifier, Some(value)));
                }
                WriteOp::Delete {
                    table,
                    row_key,
                    family,
                    qualifier,
                    ts,
                } => {
                    let cf_id = self.lookup_family(&table, &family)?;
                    let ts = match ts {
                        Some(v) => v,
                        None => {
                            let now = self.clock.now_micros();
                            let max_ts =
                                self.max_ts_for_cell(&table, &row_key, cf_id, &qualifier)?;
                            now.max(max_ts)
                        }
                    };
                    log_ops.push(LogOp::Delete {
                        table: table.clone(),
                        cf_id,
                        ts,
                        row_key: row_key.clone(),
                        qualifier: qualifier.clone(),
                    });
                    prepared.push((seq, table, cf_id, ts, row_key, qualifier, None));
                }
            }
        }
        let batch = LogBatch {
            seq_first,
            ops: log_ops,
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        let mut out = Vec::with_capacity(prepared.len());
        for (seq, table, cf_id, ts, row_key, qualifier, value) in prepared {
            self.apply_data(&table, cf_id, ts, seq, &row_key, &qualifier, value, true)?;
            out.push((ts, seq));
        }
        self.next_seq = seq_first + out.len() as u64;
        if self.options.auto_flush_entries > 0 {
            let total: usize = self.memtables.values().map(MemTable::len).sum();
            if total >= self.options.auto_flush_entries {
                self.flush()?;
            }
        }
        Ok(out)
    }

    pub fn put(
        &mut self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        value: &[u8],
    ) -> Result<(u64, u64), Err> {
        let out = self.write_batch(vec![WriteOp::Put {
            table: table.to_string(),
            row_key: row_key.to_vec(),
            family: family.to_string(),
            qualifier: qualifier.to_vec(),
            ts: None,
            value: value.to_vec(),
        }])?;
        Ok(out[0])
    }

    pub fn put_versioned(
        &mut self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        ts: u64,
        value: &[u8],
    ) -> Result<u64, Err> {
        let out = self.write_batch(vec![WriteOp::Put {
            table: table.to_string(),
            row_key: row_key.to_vec(),
            family: family.to_string(),
            qualifier: qualifier.to_vec(),
            ts: Some(ts),
            value: value.to_vec(),
        }])?;
        Ok(out[0].1)
    }

    pub fn delete(
        &mut self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
    ) -> Result<u64, Err> {
        let out = self.write_batch(vec![WriteOp::Delete {
            table: table.to_string(),
            row_key: row_key.to_vec(),
            family: family.to_string(),
            qualifier: qualifier.to_vec(),
            ts: None,
        }])?;
        Ok(out[0].1)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_data(
        &mut self,
        table: &str,
        cf_id: u32,
        ts: u64,
        seq: u64,
        row_key: &[u8],
        qualifier: &[u8],
        value: Option<Vec<u8>>,
        log_change: bool,
    ) -> Result<(), Err> {
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| corrupt(format!("table '{table}' missing during apply")))?;
        if !schema.families.values().any(|&id| id == cf_id) {
            return Err(corrupt(format!(
                "cf_id {cf_id} not in table '{table}' during apply"
            )));
        }
        let key = encode_key(&InternalKey {
            row_key: row_key.to_vec(),
            cf_id,
            qualifier: qualifier.to_vec(),
            ts,
            seq,
        });
        self.memtables
            .entry((table.to_string(), cf_id))
            .or_default()
            .insert(
                key,
                MemEntry {
                    ts,
                    seq,
                    value: value.clone(),
                },
            );
        if log_change {
            self.changes.push(Change {
                seq,
                table: table.to_string(),
                cf_id,
                ts,
                row_key: row_key.to_vec(),
                qualifier: qualifier.to_vec(),
                value,
            });
        }
        Ok(())
    }

    fn replay_op(&mut self, op: &LogOp, seq: u64) -> Result<(), Err> {
        match op {
            LogOp::CreateTable { name, schema } => {
                let schema = TableSchema::decode(schema)?;
                if schema.name != *name {
                    return Err(corrupt("log table name does not match schema name"));
                }
                self.catalog.tables.insert(name.clone(), schema);
            }
            LogOp::DropTable { name } => {
                self.catalog.tables.remove(name);
                self.memtables.retain(|(t, _), _| t != name);
                self.changes.retain(|c| c.table != *name);
            }
            LogOp::Put {
                table,
                cf_id,
                ts,
                row_key,
                qualifier,
                value,
            } => {
                if !self.catalog.tables.contains_key(table) {
                    return Err(corrupt(format!(
                        "log put references unknown table '{table}'"
                    )));
                }
                self.apply_data(
                    table,
                    *cf_id,
                    *ts,
                    seq,
                    row_key,
                    qualifier,
                    Some(value.clone()),
                    true,
                )?;
            }
            LogOp::Delete {
                table,
                cf_id,
                ts,
                row_key,
                qualifier,
            } => {
                if !self.catalog.tables.contains_key(table) {
                    return Err(corrupt(format!(
                        "log delete references unknown table '{table}'"
                    )));
                }
                self.apply_data(table, *cf_id, *ts, seq, row_key, qualifier, None, true)?;
            }
        }
        Ok(())
    }

    fn max_ts_for_cell(
        &mut self,
        table: &str,
        row_key: &[u8],
        cf_id: u32,
        qualifier: &[u8],
    ) -> Result<u64, Err> {
        let start = cell_start(row_key, cf_id, qualifier, None);
        let end = cell_end(row_key, cf_id, qualifier);
        let entries = self.collect_range(table, cf_id, &start, &end)?;
        Ok(entries.values().map(|e| e.ts).max().unwrap_or(0))
    }

    fn collect_range(
        &self,
        table: &str,
        cf_id: u32,
        start: &[u8],
        end: &[u8],
    ) -> Result<BTreeMap<Vec<u8>, MemEntry>, Err> {
        let mut out = BTreeMap::new();
        if let Some(mt) = self.memtables.get(&(table.to_string(), cf_id)) {
            for (k, v) in mt.range_entries(start, end) {
                out.insert(k, v);
            }
        }
        if let Some(list) = self.ssts.get(&(table.to_string(), cf_id)) {
            for sst in list {
                for (k, v) in sst.scan(start, end)? {
                    out.insert(k, v);
                }
            }
        }
        Ok(out)
    }

    fn resolve_cell(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        valid_ts: Option<u64>,
        known_seq: Option<u64>,
    ) -> Result<Option<Version>, Err> {
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?
            .clone();
        let cf_id = schema.family_id(family).ok_or_else(|| {
            not_found(format!(
                "column family '{family}' not found in table '{table}'"
            ))
        })?;
        let start = cell_start(row_key, cf_id, qualifier, valid_ts);
        let end = cell_end(row_key, cf_id, qualifier);
        let mut entries: Vec<(Vec<u8>, MemEntry)> = Vec::new();
        if let Some(mt) = self.memtables.get(&(table.to_string(), cf_id)) {
            for node in mt.chain(row_key, qualifier) {
                if let Some(as_of) = valid_ts
                    && node.ts > as_of
                {
                    continue;
                }
                let key = encode_key(&InternalKey {
                    row_key: row_key.to_vec(),
                    cf_id,
                    qualifier: qualifier.to_vec(),
                    ts: node.ts,
                    seq: node.seq,
                });
                entries.push((
                    key,
                    MemEntry {
                        ts: node.ts,
                        seq: node.seq,
                        value: node.value.clone(),
                    },
                ));
            }
        }
        if let Some(list) = self.ssts.get(&(table.to_string(), cf_id)) {
            for sst in list {
                entries.extend(sst.scan(&start, &end)?);
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let now_query = valid_ts.unwrap_or_else(|| self.clock.now_micros());
        for (_k, entry) in entries {
            if let Some(known) = known_seq
                && entry.seq > known
            {
                continue;
            }
            match &entry.value {
                None => return Ok(None),
                Some(value) => {
                    if let Some(ttl_secs) = schema.ttl {
                        let expire = entry.ts.saturating_add(ttl_secs.saturating_mul(1_000_000));
                        if now_query >= expire {
                            return Ok(None);
                        }
                    }
                    return Ok(Some(Version {
                        ts: entry.ts,
                        seq: entry.seq,
                        value: Some(value.clone()),
                    }));
                }
            }
        }
        Ok(None)
    }

    pub fn get(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
    ) -> Result<Option<Vec<u8>>, Err> {
        Ok(self
            .resolve_cell(table, row_key, family, qualifier, None, None)?
            .and_then(|v| v.value))
    }

    pub fn get_at(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        valid_ts: u64,
    ) -> Result<Option<Vec<u8>>, Err> {
        Ok(self
            .resolve_cell(table, row_key, family, qualifier, Some(valid_ts), None)?
            .and_then(|v| v.value))
    }

    pub fn get_as_known(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        valid_ts: Option<u64>,
        known_seq: u64,
    ) -> Result<Option<Vec<u8>>, Err> {
        Ok(self
            .resolve_cell(table, row_key, family, qualifier, valid_ts, Some(known_seq))?
            .and_then(|v| v.value))
    }

    pub fn history(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        known_seq: Option<u64>,
    ) -> Result<Vec<Version>, Err> {
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?
            .clone();
        let cf_id = schema.family_id(family).ok_or_else(|| {
            not_found(format!(
                "column family '{family}' not found in table '{table}'"
            ))
        })?;
        let start = cell_start(row_key, cf_id, qualifier, None);
        let end = cell_end(row_key, cf_id, qualifier);
        let entries = self.collect_range(table, cf_id, &start, &end)?;
        let mut out = Vec::new();
        for (_k, entry) in entries {
            if let Some(known) = known_seq
                && entry.seq > known
            {
                continue;
            }
            out.push(Version {
                ts: entry.ts,
                seq: entry.seq,
                value: entry.value.clone(),
            });
        }
        Ok(out)
    }

    pub fn scan(
        &self,
        table: &str,
        row_prefix: &[u8],
        family: Option<&str>,
        valid_ts: Option<u64>,
        known_seq: Option<u64>,
    ) -> Result<Vec<ScanEntry>, Err> {
        let (start, end) = crate::core::keys::row_prefix_range(row_prefix);
        self.scan_bounded(table, &start, end.as_deref(), family, valid_ts, known_seq)
    }

    pub fn scan_bounded(
        &self,
        table: &str,
        start_key: &[u8],
        end_key: Option<&[u8]>,
        family: Option<&str>,
        valid_ts: Option<u64>,
        known_seq: Option<u64>,
    ) -> Result<Vec<ScanEntry>, Err> {
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?
            .clone();
        let mut family_filter = None;
        if let Some(f) = family {
            family_filter = Some(schema.family_id(f).ok_or_else(|| {
                not_found(format!("column family '{f}' not found in table '{table}'"))
            })?);
        }
        let mut cells: BTreeSet<(Vec<u8>, u32, Vec<u8>)> = BTreeSet::new();
        for ((t, cf_id), mt) in &self.memtables {
            if t != table {
                continue;
            }
            if let Some(want) = family_filter
                && *cf_id != want
            {
                continue;
            }
            for encoded in mt.ordered_keys() {
                let in_range = encoded.as_slice() >= start_key
                    && end_key.is_none_or(|e| encoded.as_slice() < e);
                if in_range && let Ok(k) = decode_key(encoded) {
                    cells.insert((k.row_key, k.cf_id, k.qualifier));
                }
            }
        }
        let mut sst_keys: Vec<Vec<u8>> = Vec::new();
        for ((t, cf_id), list) in self.ssts.iter() {
            if t != table {
                continue;
            }
            if let Some(want) = family_filter
                && *cf_id != want
            {
                continue;
            }
            for sst in list {
                for (k, _) in sst.scan_from(start_key, end_key)? {
                    sst_keys.push(k);
                }
            }
        }
        for encoded in sst_keys {
            if let Ok(k) = decode_key(&encoded) {
                cells.insert((k.row_key, k.cf_id, k.qualifier));
            }
        }
        let mut out = Vec::new();
        for (row_key, cf_id, qualifier) in cells {
            let Some((family_name, _)) = schema.families.iter().find(|(_, id)| **id == cf_id)
            else {
                continue;
            };
            if let Some(v) = self.resolve_cell(
                table,
                &row_key,
                family_name,
                &qualifier,
                valid_ts,
                known_seq,
            )? && let Some(value) = v.value
            {
                out.push(ScanEntry {
                    table: table.to_string(),
                    cf_id,
                    family: family_name.clone(),
                    row_key,
                    qualifier,
                    ts: v.ts,
                    seq: v.seq,
                    value,
                });
            }
        }
        Ok(out)
    }

    pub fn changes_since(&self, since_seq: u64) -> Vec<Change> {
        self.changes
            .iter()
            .filter(|c| c.seq > since_seq)
            .cloned()
            .collect()
    }

    pub fn put_if(
        &mut self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        expected: Option<&[u8]>,
        value: &[u8],
    ) -> Result<bool, Err> {
        let current = self.get(table, row_key, family, qualifier)?;
        if current.as_deref() != expected {
            return Ok(false);
        }
        self.put(table, row_key, family, qualifier, value)?;
        Ok(true)
    }

    pub fn delete_if(
        &mut self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        expected: &[u8],
    ) -> Result<bool, Err> {
        let current = self.get(table, row_key, family, qualifier)?;
        if current.as_deref() != Some(expected) {
            return Ok(false);
        }
        self.delete(table, row_key, family, qualifier)?;
        Ok(true)
    }

    pub fn create_snapshot(&mut self, name: &str) -> Result<u64, Err> {
        if self.manifest.snapshots.contains_key(name) {
            return Err(Err::new(
                ErrCode::Exists,
                format!("snapshot '{name}' already exists"),
            ));
        }
        let seq = self.next_seq.saturating_sub(1);
        self.manifest.snapshots.insert(name.to_string(), seq);
        self.manifest.catalog = self.catalog.clone();
        let mpath = manifest_path(&self.path);
        save_manifest(&*self.fs, &mpath, &mut self.manifest)?;
        Ok(seq)
    }

    pub fn drop_snapshot(&mut self, name: &str) -> Result<(), Err> {
        if self.manifest.snapshots.remove(name).is_none() {
            return Err(not_found(format!("snapshot '{name}' not found")));
        }
        let mpath = manifest_path(&self.path);
        save_manifest(&*self.fs, &mpath, &mut self.manifest)?;
        Ok(())
    }

    pub fn snapshots(&self) -> &BTreeMap<String, u64> {
        &self.manifest.snapshots
    }

    pub fn snapshot_seq(&self, name: &str) -> Option<u64> {
        self.manifest.snapshots.get(name).copied()
    }

    pub fn ensure_table(&mut self, name: &str) -> Result<(), Err> {
        if !self.catalog.tables.contains_key(name) {
            self.create_table(TableSchema::simple(name))?;
        }
        Ok(())
    }

    pub fn put_kv(&mut self, table: &str, key: &[u8], value: &[u8]) -> Result<(u64, u64), Err> {
        self.ensure_table(table)?;
        self.put(table, key, "cf_default", b"v", value)
    }

    pub fn get_kv(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, Err> {
        if !self.catalog.tables.contains_key(table) {
            return Ok(None);
        }
        self.get(table, key, "cf_default", b"v")
    }

    pub fn delete_kv(&mut self, table: &str, key: &[u8]) -> Result<u64, Err> {
        if !self.catalog.tables.contains_key(table) {
            return Ok(0);
        }
        self.delete(table, key, "cf_default", b"v")
    }

    pub fn scan_kv(&self, table: &str, prefix: &[u8]) -> Result<Vec<KvPair>, Err> {
        if !self.catalog.tables.contains_key(table) {
            return Ok(Vec::new());
        }
        let (start, end) = crate::core::keys::row_prefix_range(prefix);
        let entries = self.scan_bounded(
            table,
            &start,
            end.as_deref(),
            Some("cf_default"),
            None,
            None,
        )?;
        let mut out = Vec::new();
        for e in entries {
            if e.qualifier == b"v" {
                out.push((e.row_key, e.value));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    pub fn sst_count(&self) -> usize {
        self.ssts.values().map(|v| v.len()).sum()
    }

    pub fn fs(&self) -> &dyn FileSystem {
        &*self.fs
    }
}

mod flush;
mod replication;

#[cfg(test)]
mod tests;
