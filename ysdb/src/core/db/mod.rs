use crate::core::catalog::{Catalog, ColumnDef, TableSchema};
use crate::core::clock::{Clock, SystemClock};
use crate::core::error::{Err, ErrCode};
use crate::core::fs::{FileOps, FileSystem, StdFs};
use crate::core::keys::{InternalKey, cell_end, cell_start, decode_key, encode_key};
use crate::core::log::{
    LogBatch, LogOp, MAX_RECORD_BYTES, ReplayMode, SyncMode, append_batch, decode_log_meta,
    encode_log_meta, encode_record, replay_file, replay_file_readonly,
};
use crate::core::manifest::{
    ManifestData, SstRef, load_manifest_generations, load_manifest_generations_status,
    save_manifest,
};
use crate::core::memtable::MemTable;
use crate::core::sstable::SsTable;
use crate::core::topology::{PartitionSpec, Topology};
use crate::core::types::{Change, MemEntry, ScanEntry, Version, WriteOp};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type CellKey = (Vec<u8>, u32, Vec<u8>);
type SecondaryIndexMap = BTreeMap<Vec<u8>, BTreeSet<Vec<u8>>>;
type RowValueMap = BTreeMap<Vec<u8>, Vec<u8>>;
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
    /// Maximum entries kept in the in-session `changes_since` buffer.
    /// Oldest entries are dropped when the limit is exceeded. `0` disables
    /// the cap. Durable history is always available via `log_changes_since`.
    pub max_changes: usize,
    /// Maximum row-key length in bytes accepted by write APIs.
    pub max_key_bytes: usize,
    /// Maximum qualifier length in bytes accepted by write APIs.
    pub max_qualifier_bytes: usize,
    /// Maximum value length in bytes accepted by write APIs.
    pub max_value_bytes: usize,
    /// Maximum operations in one atomic write batch.
    pub max_batch_ops: usize,
    /// Maximum byte length of table, family, column, index and snapshot names.
    pub max_name_bytes: usize,
    /// Soft byte budget for retained WAL segments. After each flush, covered
    /// inactive segments are pruned oldest-first until the log directory fits
    /// the budget. `0` disables automatic size-based retention. Segments still
    /// referenced by either durable manifest generation are never pruned.
    pub log_retention_bytes: u64,
    /// Number of SSTables at one level that triggers tiered compaction into
    /// the next level. Default 4; 0 disables automatic compaction. Values
    /// below 2 (except 0) are invalid.
    pub compaction_fanout: usize,
    /// Open without write access. Data/manifest/WAL are never modified, WAL
    /// torn tails are not truncated, startup cleanup/GC is skipped, and the
    /// lock file is acquired in shared mode. Mutating operations return
    /// `ErrCode::ReadOnly`.
    pub read_only: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            sync_mode: SyncMode::Full,
            replay_mode: ReplayMode::Lenient,
            create_if_missing: true,
            verify_on_open: true,
            auto_flush_entries: 10_000,
            max_changes: 100_000,
            max_key_bytes: 64 * 1024,
            max_qualifier_bytes: 64 * 1024,
            max_value_bytes: 16 * 1024 * 1024,
            max_batch_ops: 100_000,
            max_name_bytes: 255,
            log_retention_bytes: 256 * 1024 * 1024,
            compaction_fanout: 4,
            read_only: false,
        }
    }
}

fn check_limit(what: &str, len: usize, max: usize) -> Result<(), Err> {
    if len > max {
        return Err(Err::new(
            ErrCode::InvalidArg,
            format!("{what} length {len} exceeds limit {max}"),
        ));
    }
    Ok(())
}

fn check_name(what: &str, name: &str, max: usize) -> Result<(), Err> {
    if name.is_empty() {
        return Err(Err::new(ErrCode::InvalidArg, format!("{what} is empty")));
    }
    check_limit(what, name.len(), max)
}

fn validate_options(o: &Options) -> Result<(), Err> {
    if o.max_key_bytes == 0
        || o.max_qualifier_bytes == 0
        || o.max_value_bytes == 0
        || o.max_batch_ops == 0
        || o.max_name_bytes == 0
        || o.compaction_fanout == 1
    {
        return Err(Err::new(
            ErrCode::InvalidArg,
            "resource limits must be greater than zero",
        ));
    }
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn read_log_meta(fs: &dyn FileSystem, seg: &Path) -> Option<crate::core::log::LogMeta> {
    let meta = with_suffix(seg, ".meta");
    if !fs.exists(&meta) {
        return None;
    }
    let data = fs.read_all(&meta).ok()?;
    decode_log_meta(&data)
}

fn write_log_meta(fs: &dyn FileSystem, seg: &Path, max_seq: u64) -> Result<(), Err> {
    let meta = with_suffix(seg, ".meta");
    let seg_len = fs.open_read(seg)?.len()?;
    let bytes = encode_log_meta(max_seq, seg_len);
    let mut f = fs.open_rw(&meta)?;
    f.truncate(bytes.len() as u64)?;
    f.write_at(0, &bytes)?;
    f.sync()?;
    let _ = sync_parent_dir(fs, &meta);
    Ok(())
}
fn sync_parent_dir(fs: &dyn FileSystem, path: &Path) -> Result<(), Err> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs.sync_dir(parent)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionExport {
    pub partition: String,
    pub ops: usize,
    pub applied_ops: u64,
    pub applied_seq: u64,
    pub tables: usize,
    pub sst_files: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryInfo {
    pub log_segments: usize,
    pub replayed_segments: usize,
    pub skipped_meta_segments: usize,
    pub replayed_batches: usize,
    pub truncated_tail_bytes: u64,
    pub max_replayed_seq: Option<u64>,
    pub manifest_fallback: bool,
    pub manifest_repaired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityReport {
    pub tables: usize,
    pub sst_files: usize,
    pub log_segments: usize,
    pub log_batches: usize,
    pub applied_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseStats {
    pub tables: usize,
    pub sst_files: usize,
    pub memtable_entries: usize,
    pub memtable_versions: usize,
    pub sst_bytes: u64,
    pub log_bytes: u64,
    pub changes: usize,
    pub snapshots: usize,
    pub applied_seq: u64,
}

pub struct Database {
    path: PathBuf,
    fs: Arc<dyn FileSystem>,
    clock: Box<dyn Clock>,
    options: Options,
    catalog: Catalog,
    manifest: ManifestData,
    ssts: BTreeMap<(String, u32), Vec<Arc<SsTable>>>,
    memtables: BTreeMap<(String, u32), MemTable>,
    secondary_indexes: BTreeMap<(String, String), SecondaryIndexMap>,
    changes: Vec<Change>,
    next_seq: u64,
    log: Box<dyn FileOps>,
    log_active_path: PathBuf,
    manifest_dirty: bool,
    active_tx: Option<TxState>,
    background: Option<flush::BackgroundCompaction>,
    recovery: RecoveryInfo,
    topology: Option<Topology>,
    _lock: Option<Box<dyn FileOps>>,
}

struct TxState {
    start_seq: u64,
    log_ops: Vec<LogOp>,
    op_bytes: usize,
    saved_memtables: BTreeMap<(String, u32), MemTable>,
    saved_secondary_indexes: BTreeMap<(String, String), SecondaryIndexMap>,
    saved_changes: Vec<Change>,
    saved_next_seq: u64,
    savepoints: Vec<(String, TxSavepoint)>,
}

#[derive(Clone)]
struct TxSavepoint {
    log_len: usize,
    op_bytes: usize,
    memtables: BTreeMap<(String, u32), MemTable>,
    secondary_indexes: BTreeMap<(String, String), SecondaryIndexMap>,
    changes: Vec<Change>,
    next_seq: u64,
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

fn table_component(table: &str) -> String {
    let mut s = String::with_capacity(table.len() * 2);
    for b in table.as_bytes() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn sst_path(base: &Path, table: &str, cf_id: u32, file_id: u64) -> PathBuf {
    with_suffix(
        base,
        &format!(".sst.{}.{}.{}", table_component(table), cf_id, file_id),
    )
}

fn sst_tmp_path(base: &Path, table: &str, cf_id: u32, file_id: u64) -> PathBuf {
    with_suffix(
        base,
        &format!(".sst.{}.{}.{}.tmp", table_component(table), cf_id, file_id),
    )
}

fn manifest_path(base: &Path) -> PathBuf {
    with_suffix(base, ".manifest")
}

fn backup_marker_path(base: &Path) -> PathBuf {
    with_suffix(base, ".backup.incomplete")
}

fn topology_path(base: &Path) -> PathBuf {
    with_suffix(base, ".topology")
}

fn topology_tmp_path(base: &Path) -> PathBuf {
    with_suffix(base, ".topology.tmp")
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
        Self::open_shared(path, Arc::from(fs), clock, options)
    }

    pub(super) fn open_shared(
        path: impl AsRef<Path>,
        fs: Arc<dyn FileSystem>,
        clock: Box<dyn Clock>,
        options: Options,
    ) -> Result<Self, Err> {
        validate_options(&options)?;
        let path = path.as_ref().to_path_buf();
        let main_path = &path;
        let lock_path = with_suffix(&path, ".lock");

        let read_only = options.read_only;
        let mut lock = if read_only {
            if fs.exists(&lock_path) {
                Some(fs.open_read(&lock_path)?)
            } else {
                None
            }
        } else {
            Some(fs.open_rw(&lock_path)?)
        };
        if let Some(file) = lock.as_mut() {
            let locked = if read_only {
                file.try_lock_shared()?
            } else {
                file.try_lock()?
            };
            if !locked {
                return Err(Err::new(
                    ErrCode::Busy,
                    format!("database '{}' is locked", path.display()),
                ));
            }
        }

        let mpath = manifest_path(&path);
        if !read_only {
            let _ = flush::cleanup_stale_background_files(&*fs, &path);
        }
        if fs.exists(&backup_marker_path(&path)) {
            return Err(corrupt(format!(
                "database '{}' has an incomplete backup marker",
                path.display()
            )));
        }
        if fs.exists(main_path) {
            let bytes = fs.read_all(main_path)?;
            validate_header(&bytes)?;
            if !fs.exists(&mpath) {
                return Err(corrupt(format!(
                    "database '{}' is missing its manifest",
                    path.display()
                )));
            }
        } else if fs.exists(&mpath) {
            return Err(corrupt(format!(
                "database '{}' is missing its main file but has a manifest",
                path.display()
            )));
        } else if options.create_if_missing && !options.read_only {
            let header = encode_header();
            let mut main = fs.create_new(main_path)?;
            main.write_at(0, &header)?;
            main.sync()?;
            let mut initial_manifest = ManifestData {
                next_file_id: 1,
                ..Default::default()
            };
            save_manifest(&*fs, &mpath, &mut initial_manifest)?;
            let _ = sync_parent_dir(&*fs, &path);
        } else {
            return Err(not_found(format!(
                "database '{}' does not exist",
                path.display()
            )));
        }

        let (older_generation, newer_generation, manifest_fallback) =
            load_manifest_generations_status(&*fs, &mpath)?;
        let mut manifest = newer_generation
            .clone()
            .ok_or_else(|| corrupt(format!("database '{}' has no manifest", path.display())))?;
        let durable_floor = match (&older_generation, &newer_generation) {
            (Some(a), Some(b)) => a.last_seq.min(b.last_seq),
            _ => manifest.last_seq,
        };
        let mut recovery = RecoveryInfo {
            manifest_fallback,
            ..RecoveryInfo::default()
        };
        if manifest_fallback && !read_only && save_manifest(&*fs, &mpath, &mut manifest).is_ok() {
            recovery.manifest_repaired = true;
            let _ = sync_parent_dir(&*fs, &path);
        }
        if manifest.next_file_id == 0 {
            manifest.next_file_id = 1;
        }
        let loaded_catalog = manifest.catalog.clone();
        let topo_path = topology_path(&path);
        let topo_tmp = topology_tmp_path(&path);
        if !read_only && fs.exists(&topo_tmp) {
            let _ = fs.remove_file(&topo_tmp);
        }
        let topology = if fs.exists(&topo_path) {
            let bytes = fs.read_all(&topo_path)?;
            Some(Topology::decode(&bytes)?)
        } else {
            None
        };

        let segments = log_segment_files(&*fs, &path)?;
        let mut batches = Vec::new();
        let mut max_seq = 0u64;
        recovery.log_segments = segments.len();
        for (idx, seg) in segments.iter().enumerate() {
            let is_active = idx + 1 == segments.len();
            if !is_active && let Some(meta) = read_log_meta(&*fs, seg) {
                let len_matches = meta
                    .seg_len
                    .is_none_or(|len| fs.open_read(seg).is_ok_and(|f| f.len().ok() == Some(len)));
                if len_matches && meta.max_seq <= durable_floor {
                    // Fully covered by both durable manifest generations (or
                    // the only valid one): its ops are already in SSTs/manifest,
                    // so skip decoding during open. Integrity checks still read it.
                    recovery.skipped_meta_segments += 1;
                    continue;
                }
            }
            recovery.replayed_segments += 1;
            let (b, report) = if read_only {
                let mut f = fs.open_read(seg)?;
                replay_file_readonly(&mut *f, options.replay_mode)?
            } else {
                let mut f = fs.open_rw(seg)?;
                replay_file(&mut *f, options.replay_mode)?
            };
            batches.extend(b);
            recovery.replayed_batches += report.records_replayed as usize;
            recovery.truncated_tail_bytes = recovery
                .truncated_tail_bytes
                .saturating_add(report.truncated_tail_bytes);
            if let Some(m) = report.max_seq {
                max_seq = max_seq.max(m);
                recovery.max_replayed_seq =
                    Some(recovery.max_replayed_seq.map_or(m, |old| old.max(m)));
            }
        }
        let log_active_path = segments
            .last()
            .cloned()
            .unwrap_or_else(|| with_suffix(&path, ".log"));
        let log = if read_only {
            if fs.exists(&log_active_path) {
                fs.open_read(&log_active_path)?
            } else {
                fs.open_read(&path)?
            }
        } else {
            fs.open_rw(&log_active_path)?
        };
        let next_seq = manifest
            .last_seq
            .max(max_seq)
            .checked_add(1)
            .ok_or_else(|| corrupt("write sequence space exhausted"))?;
        let mut db = Self {
            path: path.clone(),
            fs,
            clock,
            options,
            catalog: loaded_catalog,
            manifest,
            ssts: BTreeMap::new(),
            memtables: BTreeMap::new(),
            secondary_indexes: BTreeMap::new(),
            changes: Vec::new(),
            next_seq,
            log,
            log_active_path,
            manifest_dirty: false,
            active_tx: None,
            background: None,
            recovery,
            topology,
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
        db.rebuild_all_indexes()?;
        if !read_only {
            let _ = db.collect_garbage();
        }
        Ok(db)
    }

    fn open_manifest_ssts(&mut self) -> Result<(), Err> {
        let refs: Vec<SstRef> = self.manifest.ssts.clone();
        let mut opened: BTreeMap<(String, u32), Vec<Arc<SsTable>>> = BTreeMap::new();
        let mut keep_refs = Vec::new();
        for r in refs {
            let family_valid = self
                .catalog
                .get(&r.table)
                .map(|s| s.families.values().any(|&id| id == r.cf_id))
                .unwrap_or(false);
            if !family_valid {
                return Err(corrupt(format!(
                    "manifest references sstable for unknown table/family '{}'/{}",
                    r.table, r.cf_id
                )));
            }
            let path = sst_path(&self.path, &r.table, r.cf_id, r.file_id);
            if !self.fs.exists(&path) {
                return Err(corrupt(format!(
                    "manifest references missing sstable {}",
                    path.display()
                )));
            }
            let sst = SsTable::open(&*self.fs, &path, self.options.verify_on_open)?;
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
                    "sstable {} metadata does not match manifest",
                    path.display()
                )));
            }
            opened
                .entry((r.table.clone(), r.cf_id))
                .or_default()
                .push(Arc::new(sst));
            if r.file_id >= self.manifest.next_file_id {
                self.manifest.next_file_id = r.file_id + 1;
            }
            keep_refs.push(r);
        }
        self.manifest.ssts = keep_refs;
        self.ssts = opened;
        Ok(())
    }

    /// Force an fsync of the active WAL segment. Useful with
    /// `SyncMode::Normal` to establish an explicit durability point before
    /// acknowledging a batch; with `SyncMode::Full` every append already
    /// synced. Not allowed on a read-only database.
    pub fn sync(&mut self) -> Result<(), Err> {
        self.ensure_writable("sync")?;
        self.log.sync()
    }
    pub fn topology(&self) -> Option<&Topology> {
        self.topology.as_ref()
    }

    pub fn set_topology(&mut self, topology: Topology) -> Result<(), Err> {
        self.ensure_writable("set_topology")?;
        self.ensure_no_tx("set_topology")?;
        let bytes = topology.encode()?;
        let finalp = topology_path(&self.path);
        let tmp = topology_tmp_path(&self.path);
        if self.fs.exists(&tmp) {
            let _ = self.fs.remove_file(&tmp);
        }
        let mut f = self.fs.create_new(&tmp)?;
        if let Err(e) = f.write_at(0, &bytes).and_then(|_| f.sync()) {
            let _ = self.fs.remove_file(&tmp);
            return Err(e);
        }
        drop(f);
        if let Err(e) = self.fs.rename_replace(&tmp, &finalp) {
            let _ = self.fs.remove_file(&tmp);
            return Err(e);
        }
        let _ = sync_parent_dir(&*self.fs, &self.path);
        self.topology = Some(topology);
        Ok(())
    }

    pub fn partition_for_key(&self, key: &[u8]) -> Result<(&PartitionSpec, u32), Err> {
        let topology = self
            .topology
            .as_ref()
            .ok_or_else(|| Err::new(ErrCode::NotFound, "topology is not configured"))?;
        let (idx, part) = topology.partition_for_key(key)?;
        let effective = topology.effective_replicas(idx)?;
        Ok((part, effective))
    }

    pub fn replicas_for_key(&self, key: &[u8], nodes: &[String]) -> Result<Vec<String>, Err> {
        let topology = self
            .topology
            .as_ref()
            .ok_or_else(|| Err::new(ErrCode::NotFound, "topology is not configured"))?;
        topology.assign_replicas(key, nodes)
    }
    pub fn recovery_info(&self) -> &RecoveryInfo {
        &self.recovery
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

    fn validate_schema(&self, schema: &TableSchema) -> Result<(), Err> {
        check_name("table name", &schema.name, self.options.max_name_bytes)?;
        if schema.columns.len() > 10_000 || schema.families.len() > 10_000 {
            return Err(Err::new(
                ErrCode::InvalidArg,
                "schema exceeds column/family limit",
            ));
        }
        for c in &schema.columns {
            check_name("column name", &c.name, self.options.max_name_bytes)?;
            check_name("family name", &c.family, self.options.max_name_bytes)?;
        }
        for f in schema.families.keys() {
            check_name("family name", f, self.options.max_name_bytes)?;
        }
        for (name, col) in &schema.indexes {
            check_name("index name", name, self.options.max_name_bytes)?;
            check_name("index column", col, self.options.max_name_bytes)?;
        }
        Ok(())
    }

    fn checked_next_seq(&self, count: usize) -> Result<u64, Err> {
        let n = u64::try_from(count)
            .map_err(|_| Err::new(ErrCode::InvalidArg, "sequence count overflow"))?;
        self.next_seq
            .checked_add(n)
            .ok_or_else(|| Err::new(ErrCode::InvalidArg, "sequence space exhausted"))
    }

    pub fn create_table(&mut self, schema: TableSchema) -> Result<(), Err> {
        self.ensure_writable("CREATE TABLE")?;
        self.ensure_no_tx("CREATE TABLE")?;
        self.validate_schema(&schema)?;
        if self.catalog.tables.contains_key(&schema.name) {
            return Err(Err::new(
                ErrCode::Exists,
                format!("table '{}' already exists", schema.name),
            ));
        }
        let encoded = schema.encode()?;
        let name = schema.name.clone();
        let seq = self.next_seq;
        let next_seq = self.checked_next_seq(1)?;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::CreateTable {
                name: name.clone(),
                schema: encoded,
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.insert(name, schema);
        self.next_seq = next_seq;
        self.manifest_dirty = true;
        Ok(())
    }

    pub fn drop_table(&mut self, name: &str) -> Result<(), Err> {
        self.ensure_writable("DROP TABLE")?;
        self.ensure_no_tx("DROP TABLE")?;
        if !self.catalog.tables.contains_key(name) {
            return Err(not_found(format!("table '{name}' not found")));
        }
        let seq = self.next_seq;
        let next_seq = self.checked_next_seq(1)?;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::DropTable {
                name: name.to_string(),
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.remove(name);
        self.memtables.retain(|(t, _), _| t != name);
        self.secondary_indexes.retain(|(t, _), _| t != name);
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
        self.manifest.ssts.retain(|s| s.table != name);
        // Do not persist the manifest here: the catalog change must only be
        // written together with an advanced last_seq (see flush), otherwise
        // log replay could encounter writes for a table missing from the
        // persisted catalog.
        self.manifest_dirty = true;
        // Old SST files are reclaimed only by the two-generation garbage
        // collector after a newer manifest has been durably written.
        self.next_seq = next_seq;
        Ok(())
    }

    pub fn create_family(&mut self, table: &str, family: &str) -> Result<u32, Err> {
        self.ensure_writable("CREATE FAMILY")?;
        self.ensure_no_tx("CREATE FAMILY")?;
        check_name("family name", family, self.options.max_name_bytes)?;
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
        let next_seq = self.checked_next_seq(1)?;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::CreateTable {
                name: table.to_string(),
                schema: encoded,
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.insert(table.to_string(), updated);
        self.next_seq = next_seq;
        self.manifest_dirty = true;
        Ok(id)
    }

    pub fn alter_add_column(&mut self, table: &str, column: ColumnDef) -> Result<(), Err> {
        self.ensure_writable("ALTER TABLE")?;
        self.ensure_no_tx("ALTER TABLE")?;
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?
            .clone();
        if schema.columns.iter().any(|c| c.name == column.name) {
            return Err(Err::new(
                ErrCode::Exists,
                format!("column '{}' already exists", column.name),
            ));
        }
        let mut updated = schema;
        updated.ensure_family(&column.family);
        updated.columns.push(column);
        self.validate_schema(&updated)?;
        let encoded = updated.encode()?;
        let seq = self.next_seq;
        let next_seq = self.checked_next_seq(1)?;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::CreateTable {
                name: table.to_string(),
                schema: encoded,
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.insert(table.to_string(), updated);
        self.next_seq = next_seq;
        self.manifest_dirty = true;
        Ok(())
    }

    pub fn alter_drop_column(&mut self, table: &str, column: &str) -> Result<(), Err> {
        self.ensure_writable("ALTER TABLE")?;
        self.ensure_no_tx("ALTER TABLE")?;
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?
            .clone();
        if schema.primary_key.as_deref() == Some(column) {
            return Err(Err::new(
                ErrCode::InvalidArg,
                "cannot drop primary key column",
            ));
        }
        if schema.indexes.values().any(|c| c == column) {
            return Err(Err::new(
                ErrCode::InvalidArg,
                format!("cannot drop indexed column '{column}'"),
            ));
        }
        let mut updated = schema;
        let before = updated.columns.len();
        updated.columns.retain(|c| c.name != column);
        if updated.columns.len() == before {
            return Err(not_found(format!("column '{column}' not found")));
        }
        let encoded = updated.encode()?;
        let seq = self.next_seq;
        let next_seq = self.checked_next_seq(1)?;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::CreateTable {
                name: table.to_string(),
                schema: encoded,
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.insert(table.to_string(), updated);
        self.next_seq = next_seq;
        self.manifest_dirty = true;
        Ok(())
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
        self.ensure_writable("write")?;
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        self.poll_background_compaction()?;
        check_limit("batch ops", ops.len(), self.options.max_batch_ops)?;
        let next_seq_end = self.checked_next_seq(ops.len())?;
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
                    check_limit("row key", row_key.len(), self.options.max_key_bytes)?;
                    check_limit(
                        "qualifier",
                        qualifier.len(),
                        self.options.max_qualifier_bytes,
                    )?;
                    check_limit("value", value.len(), self.options.max_value_bytes)?;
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
                    check_limit("row key", row_key.len(), self.options.max_key_bytes)?;
                    check_limit(
                        "qualifier",
                        qualifier.len(),
                        self.options.max_qualifier_bytes,
                    )?;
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
        let mut affected: BTreeSet<(String, Vec<u8>)> = BTreeSet::new();
        for p in &prepared {
            affected.insert((p.1.clone(), p.4.clone()));
        }
        let mut old_rows: BTreeMap<(String, Vec<u8>), RowValueMap> = BTreeMap::new();
        let mut new_rows: BTreeMap<(String, Vec<u8>), RowValueMap> = BTreeMap::new();
        for (t, rk) in &affected {
            let old = self.current_row_values(t, rk)?;
            let mut new = old.clone();
            for p in &prepared {
                if &p.1 == t && &p.4 == rk {
                    match &p.6 {
                        Some(v) => {
                            new.insert(p.5.clone(), v.clone());
                        }
                        None => {
                            new.remove(&p.5);
                        }
                    }
                }
            }
            old_rows.insert((t.clone(), rk.clone()), old);
            new_rows.insert((t.clone(), rk.clone()), new);
        }
        let index_defs: Vec<(String, String, String)> = self
            .catalog
            .tables
            .iter()
            .flat_map(|(t, s)| {
                s.indexes
                    .iter()
                    .map(move |(n, c)| (t.clone(), n.clone(), c.clone()))
            })
            .collect();
        if let Some(tx) = self.active_tx.as_mut() {
            let rec = encode_record(&LogBatch {
                seq_first,
                ops: log_ops.clone(),
            })?;
            let add_bytes = rec.len().saturating_sub(21);
            if tx.log_ops.len().saturating_add(log_ops.len()) > self.options.max_batch_ops {
                return Err(Err::new(
                    ErrCode::InvalidArg,
                    "transaction exceeds max_batch_ops",
                ));
            }
            if 21usize
                .saturating_add(tx.op_bytes)
                .saturating_add(add_bytes)
                > MAX_RECORD_BYTES
            {
                return Err(Err::new(
                    ErrCode::InvalidArg,
                    "transaction exceeds 64 MiB WAL record limit",
                ));
            }
            tx.log_ops.extend(log_ops);
            tx.op_bytes = tx.op_bytes.saturating_add(add_bytes);
        } else {
            let batch = LogBatch {
                seq_first,
                ops: log_ops,
            };
            append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        }
        let mut out = Vec::with_capacity(prepared.len());
        for (seq, table, cf_id, ts, row_key, qualifier, value) in prepared {
            self.apply_data(&table, cf_id, ts, seq, &row_key, &qualifier, value, true)?;
            out.push((ts, seq));
        }
        self.next_seq = next_seq_end;
        for ((t, rk), old) in &old_rows {
            let Some(new) = new_rows.get(&(t.clone(), rk.clone())) else {
                continue;
            };
            for (_, iname, col) in index_defs.iter().filter(|(it, _, _)| it == t) {
                let oldv = old.get(col.as_bytes());
                let newv = new.get(col.as_bytes());
                if oldv == newv {
                    continue;
                }
                let map = self
                    .secondary_indexes
                    .entry((t.clone(), iname.clone()))
                    .or_default();
                if let Some(v) = oldv
                    && let Some(set) = map.get_mut(v)
                {
                    set.remove(rk);
                    if set.is_empty() {
                        map.remove(v);
                    }
                }
                if let Some(v) = newv {
                    map.entry(v.clone()).or_default().insert(rk.clone());
                }
            }
        }
        if self.active_tx.is_none() && self.options.auto_flush_entries > 0 {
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
            let cap = self.options.max_changes;
            if cap > 0 && self.changes.len() > cap {
                let excess = self.changes.len() - cap;
                self.changes.drain(..excess);
            }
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
                self.secondary_indexes.retain(|(t, _), _| t != name);
                self.changes.retain(|c| c.table != *name);
                let dropped: Vec<SstRef> = self
                    .manifest
                    .ssts
                    .iter()
                    .filter(|r| r.table == *name)
                    .cloned()
                    .collect();
                if !dropped.is_empty() {
                    self.manifest.ssts.retain(|r| r.table != *name);
                    self.manifest_dirty = true;
                    let _ = dropped;
                }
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
        &self,
        table: &str,
        row_key: &[u8],
        cf_id: u32,
        qualifier: &[u8],
    ) -> Result<u64, Err> {
        self.view()
            .max_ts_for_cell(table, row_key, cf_id, qualifier)
    }

    fn view(&self) -> ReadView<'_> {
        ReadView {
            catalog: &self.catalog,
            memtables: &self.memtables,
            ssts: &self.ssts,
            now: ReadNow::Dynamic(&*self.clock),
        }
    }

    pub fn read_snapshot(&self) -> ReadSnapshot {
        ReadSnapshot {
            catalog: self.catalog.clone(),
            memtables: self.memtables.clone(),
            ssts: self.ssts.clone(),
            secondary_indexes: self.secondary_indexes.clone(),
            seq: self.next_seq.saturating_sub(1),
            now_micros: self.clock.now_micros(),
        }
    }

    pub fn get(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
    ) -> Result<Option<Vec<u8>>, Err> {
        self.view().get(table, row_key, family, qualifier, None)
    }

    pub fn get_at(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        valid_ts: u64,
    ) -> Result<Option<Vec<u8>>, Err> {
        self.view()
            .get_at(table, row_key, family, qualifier, valid_ts, None)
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
        self.view()
            .get_as_known(table, row_key, family, qualifier, valid_ts, Some(known_seq))
    }

    pub fn history(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        known_seq: Option<u64>,
    ) -> Result<Vec<Version>, Err> {
        self.view()
            .history(table, row_key, family, qualifier, known_seq)
    }

    pub fn scan(
        &self,
        table: &str,
        row_prefix: &[u8],
        family: Option<&str>,
        valid_ts: Option<u64>,
        known_seq: Option<u64>,
    ) -> Result<Vec<ScanEntry>, Err> {
        self.view()
            .scan(table, row_prefix, family, valid_ts, known_seq)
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
        self.view()
            .scan_bounded(table, start_key, end_key, family, valid_ts, known_seq)
    }
    pub fn changes_since(&self, since_seq: u64) -> Vec<Change> {
        self.changes
            .iter()
            .filter(|c| c.seq > since_seq)
            .cloned()
            .collect()
    }

    pub fn in_transaction(&self) -> bool {
        self.active_tx.is_some()
    }

    fn ensure_writable(&self, what: &str) -> Result<(), Err> {
        if self.options.read_only {
            return Err(Err::new(
                ErrCode::ReadOnly,
                format!("{what} is not allowed on a read-only database"),
            ));
        }
        Ok(())
    }
    fn ensure_no_tx(&self, what: &str) -> Result<(), Err> {
        if self.active_tx.is_some() {
            return Err(Err::new(
                ErrCode::Busy,
                format!("{what} is not allowed while a transaction is active"),
            ));
        }
        Ok(())
    }

    /// Begin an explicit DML transaction. Writes executed until commit are
    /// visible to reads on this database handle, are applied to the in-memory
    /// MemTables/indexes, but are not appended to the WAL until
    /// `commit_transaction()` writes them as one atomic WAL record. Schema,
    /// snapshot, flush, compaction and replication maintenance operations are
    /// rejected while a transaction is active. Hold exclusive access to the
    /// `Database` for the whole transaction (as SQL sessions on a single
    /// handle do); other threads must not read through the handle between
    /// statements of an open transaction.
    pub fn begin_transaction(&mut self) -> Result<(), Err> {
        if self.active_tx.is_some() {
            return Err(Err::new(
                ErrCode::SqlSemantic,
                "a transaction is already active",
            ));
        }
        self.active_tx = Some(TxState {
            start_seq: self.next_seq,
            log_ops: Vec::new(),
            op_bytes: 0,
            saved_memtables: self.memtables.clone(),
            saved_secondary_indexes: self.secondary_indexes.clone(),
            saved_changes: self.changes.clone(),
            saved_next_seq: self.next_seq,
            savepoints: Vec::new(),
        });
        Ok(())
    }

    pub fn commit_transaction(&mut self) -> Result<(), Err> {
        let Some(tx) = self.active_tx.take() else {
            return Err(Err::new(
                ErrCode::SqlSemantic,
                "no active transaction to commit",
            ));
        };
        let TxState {
            start_seq,
            log_ops,
            op_bytes: _,
            saved_memtables,
            saved_secondary_indexes,
            saved_changes,
            saved_next_seq,
            savepoints: _,
        } = tx;
        if log_ops.is_empty() {
            return Ok(());
        }
        if start_seq.checked_add(log_ops.len() as u64) != Some(self.next_seq) {
            self.memtables = saved_memtables;
            self.secondary_indexes = saved_secondary_indexes;
            self.changes = saved_changes;
            self.next_seq = saved_next_seq;
            return Err(Err::new(
                ErrCode::Internal,
                "transaction sequence range is not contiguous",
            ));
        }
        let batch = LogBatch {
            seq_first: start_seq,
            ops: log_ops,
        };
        if let Err(e) = append_batch(&mut *self.log, &batch, self.options.sync_mode) {
            self.memtables = saved_memtables;
            self.secondary_indexes = saved_secondary_indexes;
            self.changes = saved_changes;
            self.next_seq = saved_next_seq;
            return Err(e);
        }
        Ok(())
    }

    pub fn savepoint(&mut self, name: &str) -> Result<(), Err> {
        check_name("savepoint name", name, self.options.max_name_bytes)?;
        let next_seq = self.next_seq;
        let memtables = self.memtables.clone();
        let secondary_indexes = self.secondary_indexes.clone();
        let changes = self.changes.clone();
        let Some(tx) = self.active_tx.as_mut() else {
            return Err(Err::new(
                ErrCode::SqlSemantic,
                "SAVEPOINT requires an active transaction",
            ));
        };
        if tx.savepoints.iter().any(|(n, _)| n == name) {
            return Err(Err::new(
                ErrCode::Exists,
                format!("savepoint '{name}' already exists"),
            ));
        }
        let sp = TxSavepoint {
            log_len: tx.log_ops.len(),
            op_bytes: tx.op_bytes,
            memtables,
            secondary_indexes,
            changes,
            next_seq,
        };
        tx.savepoints.push((name.to_string(), sp));
        Ok(())
    }

    pub fn rollback_to_savepoint(&mut self, name: &str) -> Result<(), Err> {
        let Some(tx) = self.active_tx.as_mut() else {
            return Err(Err::new(
                ErrCode::SqlSemantic,
                "ROLLBACK TO SAVEPOINT requires an active transaction",
            ));
        };
        let Some(pos) = tx.savepoints.iter().position(|(n, _)| n == name) else {
            return Err(not_found(format!("savepoint '{name}' not found")));
        };
        let sp = tx.savepoints[pos].1.clone();
        tx.log_ops.truncate(sp.log_len);
        tx.op_bytes = sp.op_bytes;
        tx.savepoints.truncate(pos + 1);
        self.memtables = sp.memtables;
        self.secondary_indexes = sp.secondary_indexes;
        self.changes = sp.changes;
        self.next_seq = sp.next_seq;
        Ok(())
    }

    pub fn release_savepoint(&mut self, name: &str) -> Result<(), Err> {
        let Some(tx) = self.active_tx.as_mut() else {
            return Err(Err::new(
                ErrCode::SqlSemantic,
                "RELEASE SAVEPOINT requires an active transaction",
            ));
        };
        let Some(pos) = tx.savepoints.iter().position(|(n, _)| n == name) else {
            return Err(not_found(format!("savepoint '{name}' not found")));
        };
        tx.savepoints.truncate(pos);
        Ok(())
    }
    /// Begin a transaction guarded by a RAII `Transaction` handle. Dropping
    /// the guard without calling `commit()` rolls the transaction back.
    pub fn transaction(&mut self) -> Result<Transaction<'_>, Err> {
        self.begin_transaction()?;
        Ok(Transaction {
            db: self,
            finished: false,
        })
    }
    pub fn rollback_transaction(&mut self) -> Result<(), Err> {
        let Some(tx) = self.active_tx.take() else {
            return Err(Err::new(
                ErrCode::SqlSemantic,
                "no active transaction to roll back",
            ));
        };
        self.memtables = tx.saved_memtables;
        self.secondary_indexes = tx.saved_secondary_indexes;
        self.changes = tx.saved_changes;
        self.next_seq = tx.saved_next_seq;
        Ok(())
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
        self.ensure_writable("CREATE SNAPSHOT")?;
        self.ensure_no_tx("CREATE SNAPSHOT")?;
        check_name("snapshot name", name, self.options.max_name_bytes)?;
        if self.manifest.snapshots.contains_key(name) {
            return Err(Err::new(
                ErrCode::Exists,
                format!("snapshot '{name}' already exists"),
            ));
        }
        let seq = self.next_seq.saturating_sub(1);
        self.manifest.snapshots.insert(name.to_string(), seq);
        let mpath = manifest_path(&self.path);
        if let Err(e) = save_manifest(&*self.fs, &mpath, &mut self.manifest) {
            self.manifest.snapshots.remove(name);
            return Err(e);
        }
        let _ = self.collect_garbage();
        Ok(seq)
    }

    pub fn drop_snapshot(&mut self, name: &str) -> Result<(), Err> {
        self.ensure_writable("DROP SNAPSHOT")?;
        self.ensure_no_tx("DROP SNAPSHOT")?;
        let Some(seq) = self.manifest.snapshots.remove(name) else {
            return Err(not_found(format!("snapshot '{name}' not found")));
        };
        let mpath = manifest_path(&self.path);
        if let Err(e) = save_manifest(&*self.fs, &mpath, &mut self.manifest) {
            self.manifest.snapshots.insert(name.to_string(), seq);
            return Err(e);
        }
        let _ = self.collect_garbage();
        Ok(())
    }

    pub fn snapshots(&self) -> &BTreeMap<String, u64> {
        &self.manifest.snapshots
    }

    pub fn snapshot_seq(&self, name: &str) -> Option<u64> {
        self.manifest.snapshots.get(name).copied()
    }

    pub fn create_index(&mut self, table: &str, name: &str, column: &str) -> Result<(), Err> {
        self.ensure_writable("CREATE INDEX")?;
        self.ensure_no_tx("CREATE INDEX")?;
        check_name("index name", name, self.options.max_name_bytes)?;
        check_name("index column", column, self.options.max_name_bytes)?;
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?
            .clone();
        if !schema.columns.iter().any(|c| c.name == column) {
            return Err(not_found(format!("column '{column}' not found")));
        }
        if schema.indexes.contains_key(name) {
            return Err(Err::new(
                ErrCode::Exists,
                format!("index '{name}' already exists"),
            ));
        }
        let mut updated = schema;
        updated.indexes.insert(name.to_string(), column.to_string());
        let encoded = updated.encode()?;
        let seq = self.next_seq;
        let next_seq = self.checked_next_seq(1)?;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::CreateTable {
                name: table.to_string(),
                schema: encoded,
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.insert(table.to_string(), updated);
        self.next_seq = next_seq;
        self.manifest_dirty = true;
        self.rebuild_index(table, name, column)?;
        Ok(())
    }

    pub fn drop_index(&mut self, table: &str, name: &str) -> Result<(), Err> {
        self.ensure_writable("DROP INDEX")?;
        self.ensure_no_tx("DROP INDEX")?;
        let schema = self
            .catalog
            .get(table)
            .ok_or_else(|| not_found(format!("table '{table}' not found")))?
            .clone();
        if !schema.indexes.contains_key(name) {
            return Err(not_found(format!("index '{name}' not found")));
        }
        let mut updated = schema;
        updated.indexes.remove(name);
        let encoded = updated.encode()?;
        let seq = self.next_seq;
        let next_seq = self.checked_next_seq(1)?;
        let batch = LogBatch {
            seq_first: seq,
            ops: vec![LogOp::CreateTable {
                name: table.to_string(),
                schema: encoded,
            }],
        };
        append_batch(&mut *self.log, &batch, self.options.sync_mode)?;
        self.catalog.tables.insert(table.to_string(), updated);
        self.next_seq = next_seq;
        self.manifest_dirty = true;
        self.secondary_indexes
            .remove(&(table.to_string(), name.to_string()));
        Ok(())
    }

    fn rebuild_index(&mut self, table: &str, name: &str, column: &str) -> Result<(), Err> {
        let (start, end) = crate::core::keys::row_prefix_range(b"");
        let cells = self.scan_bounded(table, &start, end.as_deref(), None, None, None)?;
        let mut map: BTreeMap<Vec<u8>, BTreeSet<Vec<u8>>> = BTreeMap::new();
        for c in cells {
            if c.qualifier == column.as_bytes() {
                map.entry(c.value).or_default().insert(c.row_key);
            }
        }
        self.secondary_indexes
            .insert((table.to_string(), name.to_string()), map);
        Ok(())
    }

    fn rebuild_all_indexes(&mut self) -> Result<(), Err> {
        let defs: Vec<(String, String, String)> = self
            .catalog
            .tables
            .iter()
            .flat_map(|(t, s)| {
                s.indexes
                    .iter()
                    .map(move |(n, c)| (t.clone(), n.clone(), c.clone()))
            })
            .collect();
        self.secondary_indexes.clear();
        for (t, n, c) in defs {
            self.rebuild_index(&t, &n, &c)?;
        }
        Ok(())
    }

    pub fn lookup_index(&self, table: &str, name: &str, value: &[u8]) -> Vec<Vec<u8>> {
        lookup_index_in(&self.secondary_indexes, table, name, value)
    }

    fn current_row_values(&mut self, table: &str, row_key: &[u8]) -> Result<RowValueMap, Err> {
        let (start, end) = crate::core::keys::row_range(row_key);
        let cells = self.scan_bounded(table, &start, Some(&end), None, None, None)?;
        let mut out = BTreeMap::new();
        for c in cells {
            if c.row_key == row_key {
                out.insert(c.qualifier, c.value);
            }
        }
        Ok(out)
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
        self.view().scan_kv(table, prefix, None)
    }
    pub fn put_vector(
        &mut self,
        table: &str,
        key: &[u8],
        vector: &[f32],
    ) -> Result<(u64, u64), Err> {
        self.ensure_table(table)?;
        let mut bytes = Vec::with_capacity(vector.len() * 4);
        for v in vector {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.put(table, key, "cf_default", b"__vector", &bytes)
    }

    pub fn search_vectors(
        &self,
        table: &str,
        query: &[f32],
        k: usize,
    ) -> Result<Vec<(Vec<u8>, f64)>, Err> {
        self.view().search_vectors(table, query, k, None)
    }
    fn verify_sst_refs(&self, catalog: &Catalog, refs: &[SstRef]) -> Result<usize, Err> {
        let mut seen: BTreeSet<(String, u32, u64)> = BTreeSet::new();
        let mut count = 0usize;
        for r in refs {
            if !seen.insert((r.table.clone(), r.cf_id, r.file_id)) {
                return Err(corrupt(format!(
                    "duplicate sstable reference {}/{}/{}",
                    r.table, r.cf_id, r.file_id
                )));
            }
            let family_valid = catalog
                .get(&r.table)
                .is_some_and(|s| s.families.values().any(|&id| id == r.cf_id));
            if !family_valid {
                return Err(corrupt(format!(
                    "manifest references sstable for unknown table/family '{}'/{}",
                    r.table, r.cf_id
                )));
            }
            let path = sst_path(&self.path, &r.table, r.cf_id, r.file_id);
            if !self.fs.exists(&path) {
                return Err(corrupt(format!(
                    "manifest references missing sstable {}",
                    path.display()
                )));
            }
            let sst = SsTable::open(&*self.fs, &path, true)?;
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
                    "sstable {} metadata does not match manifest",
                    path.display()
                )));
            }
            count += 1;
        }
        Ok(count)
    }

    pub fn verify_integrity(&self) -> Result<IntegrityReport, Err> {
        let mut log_records = 0usize;
        let mut segments = 0usize;
        let mut prev_log_seq: Option<u64> = None;
        for seg in self.log_segments()? {
            segments += 1;
            let seg_len = self.fs.open_read(&seg)?.len()?;
            let mut f = self.fs.open_read(&seg)?;
            let (batches, report) = replay_file_readonly(&mut *f, ReplayMode::Strict)?;
            let actual_max = report.max_seq.unwrap_or(0);
            let meta_path = with_suffix(&seg, ".meta");
            if self.fs.exists(&meta_path) {
                let data = self.fs.read_all(&meta_path)?;
                let meta = decode_log_meta(&data)
                    .ok_or_else(|| corrupt(format!("invalid log meta {}", meta_path.display())))?;
                if meta.seg_len.is_some_and(|len| len != seg_len) {
                    return Err(corrupt(format!(
                        "log meta length mismatch for {}",
                        meta_path.display()
                    )));
                }
                if meta.max_seq != actual_max {
                    return Err(corrupt(format!(
                        "log meta max_seq mismatch for {}",
                        meta_path.display()
                    )));
                }
            }
            for batch in &batches {
                if let Some(prev) = prev_log_seq
                    && batch.seq_first <= prev
                {
                    return Err(corrupt(format!(
                        "log sequence is not strictly increasing at seq {}",
                        batch.seq_first
                    )));
                }
                if let Some(last) = batch.last_seq() {
                    prev_log_seq = Some(last);
                }
                log_records += 1;
            }
        }
        let sst_files = self.verify_sst_refs(&self.catalog, &self.manifest.ssts)?;
        let applied = self.applied_seq();
        for (name, seq) in &self.manifest.snapshots {
            if *seq > applied {
                return Err(corrupt(format!(
                    "snapshot '{name}' seq {seq} is ahead of applied_seq {applied}"
                )));
            }
        }
        // Both durable manifest generations must remain usable for fallback.
        let mpath = manifest_path(&self.path);
        if let Ok((_, _, corrupt_slot)) = load_manifest_generations_status(&*self.fs, &mpath)
            && corrupt_slot
        {
            return Err(corrupt("manifest has an invalid durable slot"));
        }
        if let Ok((older, newer)) = load_manifest_generations(&*self.fs, &mpath) {
            if let Some(old) = older {
                self.verify_sst_refs(&old.catalog, &old.ssts)?;
            }
            if let Some(new) = newer {
                // Current manifest is the latest loaded on open; verify the
                // on-disk slot too when it differs (e.g. after failed writes).
                self.verify_sst_refs(&new.catalog, &new.ssts)?;
            }
        }
        Ok(IntegrityReport {
            tables: self.catalog.tables.len(),
            sst_files,
            log_segments: segments,
            log_batches: log_records,
            applied_seq: applied,
        })
    }
    pub fn sst_count(&self) -> usize {
        self.ssts.values().map(|v| v.len()).sum()
    }

    pub fn stats(&self) -> Result<DatabaseStats, Err> {
        let mut sst_bytes = 0u64;
        for r in &self.manifest.ssts {
            let p = sst_path(&self.path, &r.table, r.cf_id, r.file_id);
            if self.fs.exists(&p) {
                sst_bytes += self.fs.open_read(&p)?.len()?;
            }
        }
        let mut log_bytes = 0u64;
        for seg in self.log_segments()? {
            if self.fs.exists(&seg) {
                log_bytes += self.fs.open_read(&seg)?.len()?;
            }
        }
        Ok(DatabaseStats {
            tables: self.catalog.tables.len(),
            sst_files: self.sst_count(),
            memtable_entries: self.memtables.values().map(MemTable::len).sum(),
            memtable_versions: self.memtables.values().map(MemTable::node_count).sum(),
            sst_bytes,
            log_bytes,
            changes: self.changes.len(),
            snapshots: self.manifest.snapshots.len(),
            applied_seq: self.applied_seq(),
        })
    }

    /// Remove stale SST temp files and SST files that are not referenced by
    /// either of the two durable manifest generations. The newest and the
    /// previous generation are both retained so a fallback after corruption of
    /// the newest manifest slot still has every SST it references.
    pub fn garbage_collect(&self) -> Result<usize, Err> {
        self.ensure_writable("garbage_collect")?;
        self.collect_garbage()
    }

    fn collect_garbage(&self) -> Result<usize, Err> {
        let parent = match self.path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let fname = self
            .path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let prefix = format!("{fname}.sst.");
        let mut keep: BTreeSet<(String, u32, u64)> = BTreeSet::new();
        let mut add_refs = |refs: &[SstRef]| {
            for r in refs {
                keep.insert((table_component(&r.table), r.cf_id, r.file_id));
            }
        };
        add_refs(&self.manifest.ssts);
        let mpath = manifest_path(&self.path);
        if let Ok((older, newer)) = load_manifest_generations(&*self.fs, &mpath) {
            if let Some(m) = older {
                add_refs(&m.ssts);
            }
            if let Some(m) = newer {
                add_refs(&m.ssts);
            }
        }
        let mut removed = 0usize;
        for name in self.fs.list_dir(&parent)? {
            let Some(rest) = name.strip_prefix(&prefix) else {
                continue;
            };
            let parts: Vec<&str> = rest.split('.').collect();
            let is_tmp = parts.len() == 4 && parts[3] == "tmp";
            let parsed = if parts.len() == 3 || is_tmp {
                let cf = parts[1].parse::<u32>().ok();
                let fid = parts[2].parse::<u64>().ok();
                cf.zip(fid)
            } else {
                None
            };
            let drop_it = if is_tmp {
                true
            } else if let Some((cf, fid)) = parsed {
                !keep.contains(&(parts[0].to_string(), cf, fid))
            } else {
                false
            };
            if drop_it {
                let path = parent.join(&name);
                if self.fs.remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        if removed > 0 {
            let _ = self.fs.sync_dir(&parent);
        }
        Ok(removed)
    }

    pub fn fs(&self) -> &dyn FileSystem {
        &*self.fs
    }
}

/// RAII transaction handle. Dereferences to the underlying `Database`; call
/// `commit()` explicitly, otherwise `Drop` rolls back.
pub struct Transaction<'a> {
    db: &'a mut Database,
    finished: bool,
}

impl Transaction<'_> {
    pub fn commit(mut self) -> Result<(), Err> {
        self.db.commit_transaction()?;
        self.finished = true;
        Ok(())
    }

    pub fn rollback(mut self) -> Result<(), Err> {
        self.db.rollback_transaction()?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.db.rollback_transaction();
        }
    }
}

impl Deref for Transaction<'_> {
    type Target = Database;

    fn deref(&self) -> &Database {
        self.db
    }
}

impl DerefMut for Transaction<'_> {
    fn deref_mut(&mut self) -> &mut Database {
        self.db
    }
}
enum ReadNow<'a> {
    Dynamic(&'a dyn Clock),
    Fixed(u64),
}

impl ReadNow<'_> {
    fn now_micros(&self) -> u64 {
        match self {
            ReadNow::Dynamic(clock) => clock.now_micros(),
            ReadNow::Fixed(value) => *value,
        }
    }
}

struct ReadView<'a> {
    catalog: &'a Catalog,
    memtables: &'a BTreeMap<(String, u32), MemTable>,
    ssts: &'a BTreeMap<(String, u32), Vec<Arc<SsTable>>>,
    now: ReadNow<'a>,
}

/// A consistent read-only view of the database at the sequence number when it
/// was created. It pins cloned MemTables and shared SST handles, so later
/// writes, flushes, compactions, log pruning and GC on the database do not
/// change what the snapshot sees. Reads on the snapshot use only `&self` and
/// may run concurrently with writers on another thread.
pub struct ReadSnapshot {
    catalog: Catalog,
    memtables: BTreeMap<(String, u32), MemTable>,
    ssts: BTreeMap<(String, u32), Vec<Arc<SsTable>>>,
    secondary_indexes: BTreeMap<(String, String), SecondaryIndexMap>,
    seq: u64,
    now_micros: u64,
}

fn lookup_index_in(
    indexes: &BTreeMap<(String, String), SecondaryIndexMap>,
    table: &str,
    name: &str,
    value: &[u8],
) -> Vec<Vec<u8>> {
    indexes
        .get(&(table.to_string(), name.to_string()))
        .and_then(|m| m.get(value))
        .map(|set| set.iter().cloned().collect())
        .unwrap_or_default()
}

impl ReadSnapshot {
    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn now_micros(&self) -> u64 {
        self.now_micros
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    fn view(&self) -> ReadView<'_> {
        ReadView {
            catalog: &self.catalog,
            memtables: &self.memtables,
            ssts: &self.ssts,
            now: ReadNow::Fixed(self.now_micros),
        }
    }

    pub fn get(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
    ) -> Result<Option<Vec<u8>>, Err> {
        self.view()
            .get(table, row_key, family, qualifier, Some(self.seq))
    }

    pub fn get_kv(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, Err> {
        if !self.catalog.tables.contains_key(table) {
            return Ok(None);
        }
        self.get(table, key, "cf_default", b"v")
    }

    pub fn get_at(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        valid_ts: u64,
    ) -> Result<Option<Vec<u8>>, Err> {
        self.view()
            .get_at(table, row_key, family, qualifier, valid_ts, Some(self.seq))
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
        self.view().get_as_known(
            table,
            row_key,
            family,
            qualifier,
            valid_ts,
            Some(known_seq.min(self.seq)),
        )
    }

    pub fn history(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
    ) -> Result<Vec<Version>, Err> {
        self.view()
            .history(table, row_key, family, qualifier, Some(self.seq))
    }

    pub fn scan(
        &self,
        table: &str,
        row_prefix: &[u8],
        family: Option<&str>,
        valid_ts: Option<u64>,
    ) -> Result<Vec<ScanEntry>, Err> {
        self.view()
            .scan(table, row_prefix, family, valid_ts, Some(self.seq))
    }

    pub fn scan_bounded(
        &self,
        table: &str,
        start_key: &[u8],
        end_key: Option<&[u8]>,
        family: Option<&str>,
        valid_ts: Option<u64>,
    ) -> Result<Vec<ScanEntry>, Err> {
        self.view()
            .scan_bounded(table, start_key, end_key, family, valid_ts, Some(self.seq))
    }

    pub fn lookup_index(&self, table: &str, name: &str, value: &[u8]) -> Vec<Vec<u8>> {
        lookup_index_in(&self.secondary_indexes, table, name, value)
    }

    pub fn scan_kv(&self, table: &str, prefix: &[u8]) -> Result<Vec<KvPair>, Err> {
        self.view().scan_kv(table, prefix, Some(self.seq))
    }

    pub fn search_vectors(
        &self,
        table: &str,
        query: &[f32],
        k: usize,
    ) -> Result<Vec<(Vec<u8>, f64)>, Err> {
        self.view().search_vectors(table, query, k, Some(self.seq))
    }
}

impl<'a> ReadView<'a> {
    fn max_ts_for_cell(
        &self,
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
        let now_query = valid_ts.unwrap_or_else(|| self.now.now_micros());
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

    fn get(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        known_seq: Option<u64>,
    ) -> Result<Option<Vec<u8>>, Err> {
        Ok(self
            .resolve_cell(table, row_key, family, qualifier, None, known_seq)?
            .and_then(|v| v.value))
    }

    fn get_at(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        valid_ts: u64,
        known_seq: Option<u64>,
    ) -> Result<Option<Vec<u8>>, Err> {
        Ok(self
            .resolve_cell(table, row_key, family, qualifier, Some(valid_ts), known_seq)?
            .and_then(|v| v.value))
    }

    fn get_as_known(
        &self,
        table: &str,
        row_key: &[u8],
        family: &str,
        qualifier: &[u8],
        valid_ts: Option<u64>,
        known_seq: Option<u64>,
    ) -> Result<Option<Vec<u8>>, Err> {
        Ok(self
            .resolve_cell(table, row_key, family, qualifier, valid_ts, known_seq)?
            .and_then(|v| v.value))
    }

    fn history(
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

    fn scan(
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

    fn scan_bounded(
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
        let family_by_id: BTreeMap<u32, String> = schema
            .families
            .iter()
            .map(|(name, id)| (*id, name.clone()))
            .collect();

        let mut entries: BTreeMap<Vec<u8>, MemEntry> = BTreeMap::new();
        for ((t, cf_id), mt) in self.memtables {
            if t != table {
                continue;
            }
            if let Some(want) = family_filter
                && *cf_id != want
            {
                continue;
            }
            for (k, v) in mt.range_entries_from(start_key, end_key) {
                entries.insert(k, v);
            }
        }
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
                for (k, v) in sst.scan_from(start_key, end_key)? {
                    entries.insert(k, v);
                }
            }
        }

        let now_query = valid_ts.unwrap_or_else(|| self.now.now_micros());
        let ttl_us = schema.ttl.map(|t| t.saturating_mul(1_000_000));
        let mut out = Vec::new();
        let mut current_cell: Option<(Vec<u8>, u32, Vec<u8>)> = None;
        let mut resolved = true;
        for (encoded, entry) in &entries {
            let ik = decode_key(encoded)?;
            let cell = (ik.row_key, ik.cf_id, ik.qualifier);
            if current_cell.as_ref() != Some(&cell) {
                current_cell = Some(cell);
                resolved = false;
            }
            if resolved {
                continue;
            }
            let Some(family_name) = family_by_id.get(&ik.cf_id) else {
                resolved = true;
                continue;
            };
            if let Some(as_of) = valid_ts
                && entry.ts > as_of
            {
                continue;
            }
            if let Some(known) = known_seq
                && entry.seq > known
            {
                continue;
            }
            match &entry.value {
                None => resolved = true,
                Some(value) => {
                    if let Some(ttl) = ttl_us
                        && now_query >= entry.ts.saturating_add(ttl)
                    {
                        resolved = true;
                        continue;
                    }
                    let Some((row_key, cf_id, qualifier)) = current_cell.as_ref() else {
                        unreachable!("current cell is always populated before resolving");
                    };
                    out.push(ScanEntry {
                        table: table.to_string(),
                        cf_id: *cf_id,
                        family: family_name.clone(),
                        row_key: row_key.clone(),
                        qualifier: qualifier.clone(),
                        ts: entry.ts,
                        seq: entry.seq,
                        value: value.clone(),
                    });
                    resolved = true;
                }
            }
        }
        Ok(out)
    }

    fn scan_kv(
        &self,
        table: &str,
        prefix: &[u8],
        known_seq: Option<u64>,
    ) -> Result<Vec<KvPair>, Err> {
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
            known_seq,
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

    fn search_vectors(
        &self,
        table: &str,
        query: &[f32],
        k: usize,
        known_seq: Option<u64>,
    ) -> Result<Vec<(Vec<u8>, f64)>, Err> {
        if k == 0 || query.is_empty() || !self.catalog.tables.contains_key(table) {
            return Ok(Vec::new());
        }
        let qnorm: f64 = query.iter().map(|x| (*x as f64) * (*x as f64)).sum();
        if qnorm == 0.0 {
            return Ok(Vec::new());
        }
        let entries = self.scan_bounded(table, b"", None, Some("cf_default"), None, known_seq)?;
        let mut scored: Vec<(Vec<u8>, f64)> = Vec::new();
        for e in entries {
            if e.qualifier != b"__vector" || e.value.len() % 4 != 0 {
                continue;
            }
            let vec: Vec<f32> = (0..e.value.len() / 4)
                .map(|i| {
                    let off = i * 4;
                    f32::from_le_bytes([
                        e.value[off],
                        e.value[off + 1],
                        e.value[off + 2],
                        e.value[off + 3],
                    ])
                })
                .collect();
            if vec.len() != query.len() {
                continue;
            }
            let mut dot = 0.0f64;
            let mut vnorm = 0.0f64;
            for (a, b) in query.iter().zip(vec.iter()) {
                let af = *a as f64;
                let bf = *b as f64;
                dot += af * bf;
                vnorm += bf * bf;
            }
            if vnorm == 0.0 {
                continue;
            }
            let cosine = dot / (qnorm.sqrt() * vnorm.sqrt());
            scored.push((e.row_key, cosine));
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(k);
        Ok(scored)
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        self.abandon_background_compaction();
    }
}

mod flush;
mod replication;
mod rollup;
pub use rollup::RollupAgg;

#[cfg(test)]
mod tests;
