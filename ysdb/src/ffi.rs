#![allow(non_camel_case_types)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
use crate::core::clock::SystemClock;
use crate::core::db::{Database, Options};
use crate::core::error::{Err, ErrCode};
use crate::core::fs::StdFs;
use crate::core::log::{ReplayMode, SyncMode};
use crate::core::topology::Topology;
use crate::sql::{ExecResult, SqlValue, execute, split_statements};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

pub struct YsdbDb {
    db: Database,
    last_error: CString,
}

fn set_error(handle: *mut YsdbDb, err: &Err) -> c_int {
    let code = err.read_code() as c_int;
    if !handle.is_null()
        && let Ok(msg) = CString::new(err.to_string())
    {
        unsafe {
            (*handle).last_error = msg;
        }
    }
    code
}

fn invalid_msg(handle: *mut YsdbDb, msg: &str) -> c_int {
    if !handle.is_null()
        && let Ok(m) = CString::new(format!("INVALID_ARG: {msg}"))
    {
        unsafe {
            (*handle).last_error = m;
        }
    }
    ErrCode::InvalidArg as c_int
}

fn c_str<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ysdb_config {
    pub size: u64,
    pub sync_mode: c_int,
    pub replay_mode: c_int,
    pub create_if_missing: c_int,
    pub verify_on_open: c_int,
    pub auto_flush_entries: u64,
    pub max_changes: u64,
    pub max_key_bytes: u64,
    pub max_qualifier_bytes: u64,
    pub max_value_bytes: u64,
    pub max_batch_ops: u64,
    pub max_name_bytes: u64,
    pub log_retention_bytes: u64,
    pub compaction_fanout: u64,
    pub read_only: c_int,
}

fn config_from_options(o: &Options) -> ysdb_config {
    ysdb_config {
        size: std::mem::size_of::<ysdb_config>() as u64,
        sync_mode: match o.sync_mode {
            SyncMode::Full => 0,
            SyncMode::Normal => 1,
        },
        replay_mode: match o.replay_mode {
            ReplayMode::Lenient => 0,
            ReplayMode::Strict => 1,
        },
        create_if_missing: i32::from(o.create_if_missing),
        verify_on_open: i32::from(o.verify_on_open),
        auto_flush_entries: o.auto_flush_entries as u64,
        max_changes: o.max_changes as u64,
        max_key_bytes: o.max_key_bytes as u64,
        max_qualifier_bytes: o.max_qualifier_bytes as u64,
        max_value_bytes: o.max_value_bytes as u64,
        max_batch_ops: o.max_batch_ops as u64,
        max_name_bytes: o.max_name_bytes as u64,
        log_retention_bytes: o.log_retention_bytes,
        compaction_fanout: o.compaction_fanout as u64,
        read_only: i32::from(o.read_only),
    }
}

fn config_to_options(cfg: &ysdb_config) -> Result<Options, Err> {
    if cfg.size != std::mem::size_of::<ysdb_config>() as u64 {
        return Err(Err::new(ErrCode::InvalidArg, "ysdb_config size mismatch"));
    }
    let sync_mode = match cfg.sync_mode {
        0 => SyncMode::Full,
        1 => SyncMode::Normal,
        _ => {
            return Err(Err::new(
                ErrCode::InvalidArg,
                "ysdb_config sync_mode must be 0 (full) or 1 (normal)",
            ));
        }
    };
    let replay_mode = match cfg.replay_mode {
        0 => ReplayMode::Lenient,
        1 => ReplayMode::Strict,
        _ => {
            return Err(Err::new(
                ErrCode::InvalidArg,
                "ysdb_config replay_mode must be 0 (lenient) or 1 (strict)",
            ));
        }
    };
    let flag = |v: c_int, name: &str| -> Result<bool, Err> {
        match v {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Err::new(
                ErrCode::InvalidArg,
                format!("ysdb_config {name} must be 0 or 1"),
            )),
        }
    };
    let ulen = |v: u64, name: &str| -> Result<usize, Err> {
        usize::try_from(v).map_err(|_| {
            Err::new(
                ErrCode::InvalidArg,
                format!("ysdb_config {name} is out of range"),
            )
        })
    };
    Ok(Options {
        sync_mode,
        replay_mode,
        create_if_missing: flag(cfg.create_if_missing, "create_if_missing")?,
        verify_on_open: flag(cfg.verify_on_open, "verify_on_open")?,
        auto_flush_entries: ulen(cfg.auto_flush_entries, "auto_flush_entries")?,
        max_changes: ulen(cfg.max_changes, "max_changes")?,
        max_key_bytes: ulen(cfg.max_key_bytes, "max_key_bytes")?,
        max_qualifier_bytes: ulen(cfg.max_qualifier_bytes, "max_qualifier_bytes")?,
        max_value_bytes: ulen(cfg.max_value_bytes, "max_value_bytes")?,
        max_batch_ops: ulen(cfg.max_batch_ops, "max_batch_ops")?,
        max_name_bytes: ulen(cfg.max_name_bytes, "max_name_bytes")?,
        log_retention_bytes: cfg.log_retention_bytes,
        compaction_fanout: ulen(cfg.compaction_fanout, "compaction_fanout")?,
        read_only: flag(cfg.read_only, "read_only")?,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_config_default(out: *mut ysdb_config) -> c_int {
    if out.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    unsafe {
        *out = config_from_options(&Options::default());
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_open_with_config(
    path: *const c_char,
    cfg: *const ysdb_config,
    out: *mut *mut YsdbDb,
) -> c_int {
    if out.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    unsafe {
        *out = ptr::null_mut();
    }
    let Some(path) = c_str(path) else {
        return ErrCode::InvalidArg as c_int;
    };
    let options = if cfg.is_null() {
        Options::default()
    } else {
        match config_to_options(unsafe { &*cfg }) {
            Ok(o) => o,
            Err(e) => return e.read_code() as c_int,
        }
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        Database::open_with(path, Box::new(StdFs::new()), Box::new(SystemClock), options)
    }));
    match result {
        Ok(Ok(db)) => {
            let handle = Box::new(YsdbDb {
                db,
                last_error: CString::new("").unwrap(),
            });
            unsafe {
                *out = Box::into_raw(handle);
            }
            0
        }
        Ok(Err(e)) => e.read_code() as c_int,
        Err(_) => ErrCode::Internal as c_int,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn ysdb_open(path: *const c_char, out: *mut *mut YsdbDb) -> c_int {
    if out.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    unsafe {
        *out = ptr::null_mut();
    }
    let Some(path) = c_str(path) else {
        return ErrCode::InvalidArg as c_int;
    };
    let result = catch_unwind(AssertUnwindSafe(|| Database::open(path)));
    match result {
        Ok(Ok(db)) => {
            let handle = Box::new(YsdbDb {
                db,
                last_error: CString::new("").unwrap(),
            });
            unsafe {
                *out = Box::into_raw(handle);
            }
            0
        }
        Ok(Err(e)) => e.read_code() as c_int,
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_close(db: *mut YsdbDb) {
    if db.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        drop(Box::from_raw(db));
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_errmsg(db: *mut YsdbDb) -> *const c_char {
    if db.is_null() {
        return c"INVALID_ARG: null db handle".as_ptr();
    }
    unsafe { (*db).last_error.as_ptr() }
}

const VERSION_CSTR: &str = concat!(env!("CARGO_PKG_VERSION"), "\0");

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_version() -> *const c_char {
    VERSION_CSTR.as_ptr() as *const c_char
}

pub fn ysdb_version_str() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_exec(db: *mut YsdbDb, sql: *const c_char) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let Some(sql) = c_str(sql) else {
        return invalid_msg(db, "sql is null or not utf-8");
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { &mut *db };
        let stmts = split_statements(sql)?;
        for stmt in stmts {
            execute(&mut handle.db, &stmt)?;
        }
        Ok::<(), Err>(())
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

pub type YsdbRowCallback = Option<
    extern "C" fn(
        user: *mut c_void,
        ncols: c_int,
        columns: *const *const c_char,
        values: *const *const c_char,
        is_null: *const c_int,
    ),
>;

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_query(
    db: *mut YsdbDb,
    sql: *const c_char,
    callback: YsdbRowCallback,
    user: *mut c_void,
) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let Some(sql) = c_str(sql) else {
        return invalid_msg(db, "sql is null or not utf-8");
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { &mut *db };
        execute(&mut handle.db, sql)
    }));
    match result {
        Ok(Ok(ExecResult::Rows(q))) => {
            let col_c: Vec<CString> = q
                .columns
                .iter()
                .map(|c| CString::new(c.as_str()).unwrap_or_else(|_| CString::new("?").unwrap()))
                .collect();
            let col_ptrs: Vec<*const c_char> = col_c.iter().map(|c| c.as_ptr()).collect();
            for row in q.rows {
                let mut val_c = Vec::with_capacity(row.len());
                let mut null_flags = Vec::with_capacity(row.len());
                for v in &row {
                    let is_null = matches!(v, SqlValue::Null);
                    null_flags.push(if is_null { 1 } else { 0 });
                    let s = if is_null { String::new() } else { v.display() };
                    val_c.push(CString::new(s).unwrap_or_else(|_| CString::new("?").unwrap()));
                }
                let val_ptrs: Vec<*const c_char> = val_c.iter().map(|c| c.as_ptr()).collect();
                if let Some(cb) = callback {
                    cb(
                        user,
                        col_ptrs.len() as c_int,
                        col_ptrs.as_ptr(),
                        val_ptrs.as_ptr(),
                        null_flags.as_ptr(),
                    );
                }
            }
            0
        }
        Ok(Ok(ExecResult::Affected { .. })) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_put(
    db: *mut YsdbDb,
    table: *const c_char,
    key: *const c_void,
    key_len: usize,
    value: *const c_void,
    value_len: usize,
) -> c_int {
    if db.is_null() || key.is_null() || value.is_null() {
        return invalid_msg(db, "null pointer in ysdb_put");
    }
    let Some(table) = c_str(table) else {
        return invalid_msg(db, "table is null or not utf-8");
    };
    let key = unsafe { std::slice::from_raw_parts(key as *const u8, key_len) };
    let value = unsafe { std::slice::from_raw_parts(value as *const u8, value_len) };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { &mut *db };
        handle.db.put_kv(table, key, value).map(|_| ())
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_get(
    db: *mut YsdbDb,
    table: *const c_char,
    key: *const c_void,
    key_len: usize,
    out: *mut c_void,
    out_len: *mut usize,
) -> c_int {
    if db.is_null() || key.is_null() || out_len.is_null() {
        return invalid_msg(db, "null pointer in ysdb_get");
    }
    let Some(table) = c_str(table) else {
        return invalid_msg(db, "table is null or not utf-8");
    };
    let key = unsafe { std::slice::from_raw_parts(key as *const u8, key_len) };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { &mut *db };
        handle.db.get_kv(table, key)
    }));
    match result {
        Ok(Ok(Some(value))) => {
            let cap = unsafe { *out_len };
            if out.is_null() || cap < value.len() {
                unsafe {
                    *out_len = value.len();
                }
                return if out.is_null() {
                    0
                } else {
                    ErrCode::Range as c_int
                };
            }
            unsafe {
                std::ptr::copy_nonoverlapping(value.as_ptr(), out as *mut u8, value.len());
                *out_len = value.len();
            }
            0
        }
        Ok(Ok(None)) => {
            unsafe {
                *out_len = 0;
            }
            ErrCode::NotFound as c_int
        }
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_delete(
    db: *mut YsdbDb,
    table: *const c_char,
    key: *const c_void,
    key_len: usize,
) -> c_int {
    if db.is_null() || key.is_null() {
        return invalid_msg(db, "null pointer in ysdb_delete");
    }
    let Some(table) = c_str(table) else {
        return invalid_msg(db, "table is null or not utf-8");
    };
    let key = unsafe { std::slice::from_raw_parts(key as *const u8, key_len) };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { &mut *db };
        handle.db.delete_kv(table, key).map(|_| ())
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_sync(db: *mut YsdbDb) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let result = catch_unwind(AssertUnwindSafe(|| unsafe { &mut *db }.db.sync()));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_flush(db: *mut YsdbDb) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { &mut *db };
        handle.db.flush()
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_begin(db: *mut YsdbDb) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        unsafe { &mut *db }.db.begin_transaction()
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_commit(db: *mut YsdbDb) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        unsafe { &mut *db }.db.commit_transaction()
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_rollback(db: *mut YsdbDb) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        unsafe { &mut *db }.db.rollback_transaction()
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_savepoint(db: *mut YsdbDb, name: *const c_char) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let Some(name) = c_str(name) else {
        return invalid_msg(db, "savepoint name is null or not utf-8");
    };
    let result = catch_unwind(AssertUnwindSafe(|| unsafe { &mut *db }.db.savepoint(name)));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_rollback_to_savepoint(db: *mut YsdbDb, name: *const c_char) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let Some(name) = c_str(name) else {
        return invalid_msg(db, "savepoint name is null or not utf-8");
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        unsafe { &mut *db }.db.rollback_to_savepoint(name)
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_release_savepoint(db: *mut YsdbDb, name: *const c_char) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let Some(name) = c_str(name) else {
        return invalid_msg(db, "savepoint name is null or not utf-8");
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        unsafe { &mut *db }.db.release_savepoint(name)
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn ysdb_in_transaction(db: *mut YsdbDb) -> c_int {
    if db.is_null() {
        return 0;
    }
    let result = catch_unwind(AssertUnwindSafe(|| unsafe { &*db }.db.in_transaction()));
    match result {
        Ok(true) => 1,
        _ => 0,
    }
}

#[repr(C)]
pub struct ysdb_stats {
    pub tables: u64,
    pub sst_files: u64,
    pub memtable_entries: u64,
    pub memtable_versions: u64,
    pub sst_bytes: u64,
    pub log_bytes: u64,
    pub changes: u64,
    pub snapshots: u64,
    pub applied_seq: u64,
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_get_stats(db: *mut YsdbDb, out: *mut ysdb_stats) -> c_int {
    if db.is_null() || out.is_null() {
        return invalid_msg(db, "null pointer in ysdb_get_stats");
    }
    let result = catch_unwind(AssertUnwindSafe(|| unsafe { &*db }.db.stats()));
    match result {
        Ok(Ok(s)) => {
            unsafe {
                *out = ysdb_stats {
                    tables: s.tables as u64,
                    sst_files: s.sst_files as u64,
                    memtable_entries: s.memtable_entries as u64,
                    memtable_versions: s.memtable_versions as u64,
                    sst_bytes: s.sst_bytes,
                    log_bytes: s.log_bytes,
                    changes: s.changes as u64,
                    snapshots: s.snapshots as u64,
                    applied_seq: s.applied_seq,
                };
            }
            0
        }
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[repr(C)]
pub struct ysdb_integrity {
    pub tables: u64,
    pub sst_files: u64,
    pub log_segments: u64,
    pub log_batches: u64,
    pub applied_seq: u64,
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_verify(db: *mut YsdbDb, out: *mut ysdb_integrity) -> c_int {
    if db.is_null() || out.is_null() {
        return invalid_msg(db, "null pointer in ysdb_verify");
    }
    let result = catch_unwind(AssertUnwindSafe(|| unsafe { &*db }.db.verify_integrity()));
    match result {
        Ok(Ok(r)) => {
            unsafe {
                *out = ysdb_integrity {
                    tables: r.tables as u64,
                    sst_files: r.sst_files as u64,
                    log_segments: r.log_segments as u64,
                    log_batches: r.log_batches as u64,
                    applied_seq: r.applied_seq,
                };
            }
            0
        }
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn ysdb_set_topology_bytes(
    db: *mut YsdbDb,
    data: *const c_void,
    len: usize,
) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    if data.is_null() || len == 0 {
        return invalid_msg(db, "topology data is null or empty");
    }
    let bytes = unsafe { std::slice::from_raw_parts(data as *const u8, len) };
    let topo = match Topology::decode(bytes) {
        Ok(t) => t,
        Err(e) => return set_error(db, &e),
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        unsafe { &mut *db }.db.set_topology(topo)
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_topology_get_bytes(
    db: *mut YsdbDb,
    out: *mut c_void,
    inout_len: *mut usize,
) -> c_int {
    if db.is_null() || inout_len.is_null() {
        return invalid_msg(db, "null pointer in ysdb_topology_get_bytes");
    }
    let handle = unsafe { &*db };
    let Some(topo) = handle.db.topology() else {
        return set_error(
            db,
            &Err::new(ErrCode::NotFound, "topology is not configured"),
        );
    };
    let bytes = match topo.encode() {
        Ok(b) => b,
        Err(e) => return set_error(db, &e),
    };
    if out.is_null() {
        unsafe {
            *inout_len = bytes.len();
        }
        return 0;
    }
    let cap = unsafe { *inout_len };
    if cap < bytes.len() {
        unsafe {
            *inout_len = bytes.len();
        }
        return ErrCode::Range as c_int;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, bytes.len());
        *inout_len = bytes.len();
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_partition_for_key(
    db: *mut YsdbDb,
    key: *const c_void,
    key_len: usize,
    out_name: *mut c_char,
    inout_len: *mut usize,
    out_replicas: *mut u32,
) -> c_int {
    if db.is_null() || inout_len.is_null() {
        return invalid_msg(db, "null pointer in ysdb_partition_for_key");
    }
    if key.is_null() && key_len > 0 {
        return invalid_msg(db, "key is null");
    }
    let key_bytes: &[u8] = if key_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(key as *const u8, key_len) }
    };
    let handle = unsafe { &*db };
    let (part, effective) = match handle.db.partition_for_key(key_bytes) {
        Ok(v) => v,
        Err(e) => return set_error(db, &e),
    };
    let name = part.name.as_bytes();
    let need = name.len() + 1;
    if out_name.is_null() {
        unsafe {
            *inout_len = need;
        }
        return 0;
    }
    let cap = unsafe { *inout_len };
    if cap < need {
        unsafe {
            *inout_len = need;
        }
        return ErrCode::Range as c_int;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(name.as_ptr(), out_name as *mut u8, name.len());
        *out_name.add(name.len()) = 0;
        *inout_len = need;
        if !out_replicas.is_null() {
            *out_replicas = effective;
        }
    }
    0
}
#[repr(C)]
pub struct ysdb_value {
    pub kind: c_int,
    pub int_val: i64,
    pub float_val: f64,
    pub text: *const c_char,
    pub blob: *const c_void,
    pub len: usize,
}

fn ffi_params_to_values(
    db: *mut YsdbDb,
    params: *const ysdb_value,
    n: usize,
) -> Result<Vec<SqlValue>, Err> {
    if n == 0 {
        return Ok(Vec::new());
    }
    if params.is_null() {
        return Err(Err::new(ErrCode::InvalidArg, "params is null"));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let p = unsafe { &*params.add(i) };
        let v = match p.kind {
            0 => SqlValue::Null,
            1 => SqlValue::Int(p.int_val),
            2 => {
                if !p.float_val.is_finite() {
                    return Err(Err::new(
                        ErrCode::TypeMismatch,
                        "non-finite FLOAT parameter",
                    ));
                }
                SqlValue::Float(p.float_val)
            }
            3 => {
                if p.text.is_null() {
                    return Err(Err::new(ErrCode::InvalidArg, "TEXT parameter is null"));
                }
                let s = unsafe { CStr::from_ptr(p.text) }
                    .to_str()
                    .map_err(|_| Err::new(ErrCode::InvalidArg, "TEXT parameter is not utf-8"))?;
                SqlValue::Text(s.to_string())
            }
            4 => {
                if p.blob.is_null() && p.len > 0 {
                    return Err(Err::new(ErrCode::InvalidArg, "BLOB parameter is null"));
                }
                let bytes = if p.len == 0 {
                    Vec::new()
                } else {
                    unsafe { std::slice::from_raw_parts(p.blob as *const u8, p.len) }.to_vec()
                };
                SqlValue::Blob(bytes)
            }
            _ => {
                let _ = db;
                return Err(Err::new(ErrCode::InvalidArg, "unknown parameter kind"));
            }
        };
        out.push(v);
    }
    Ok(out)
}

/// Execute a single SQL statement with positional `?` parameters. kind:
/// 0=NULL, 1=INT (int_val), 2=FLOAT (float_val), 3=TEXT (NUL-terminated text),
/// 4=BLOB (blob + len).
#[unsafe(no_mangle)]
pub extern "C" fn ysdb_exec_params(
    db: *mut YsdbDb,
    sql: *const c_char,
    params: *const ysdb_value,
    nparams: usize,
) -> c_int {
    if db.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let Some(sql) = c_str(sql) else {
        return invalid_msg(db, "sql is null or not utf-8");
    };
    let values = match ffi_params_to_values(db, params, nparams) {
        Ok(v) => v,
        Err(e) => return set_error(db, &e),
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { &mut *db };
        crate::sql::execute_params(&mut handle.db, sql, &values)
    }));
    match result {
        Ok(Ok(_)) => 0,
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}
pub struct ysdb_stmt {
    columns: Vec<CString>,
    rows: Vec<Vec<Option<String>>>,
    current: Vec<Option<CString>>,
    idx: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_prepare(
    db: *mut YsdbDb,
    sql: *const c_char,
    out: *mut *mut ysdb_stmt,
) -> c_int {
    if db.is_null() || out.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    unsafe {
        *out = ptr::null_mut();
    }
    let Some(sql) = c_str(sql) else {
        return invalid_msg(db, "sql is null or not utf-8");
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { &mut *db };
        execute(&mut handle.db, sql)
    }));
    match result {
        Ok(Ok(ExecResult::Rows(q))) => {
            let columns = q
                .columns
                .iter()
                .map(|c| CString::new(c.as_str()).unwrap_or_else(|_| CString::new("?").unwrap()))
                .collect();
            let rows = q
                .rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|v| {
                            if matches!(v, SqlValue::Null) {
                                None
                            } else {
                                Some(v.display())
                            }
                        })
                        .collect()
                })
                .collect();
            let stmt = Box::new(ysdb_stmt {
                columns,
                rows,
                current: Vec::new(),
                idx: usize::MAX,
            });
            unsafe {
                *out = Box::into_raw(stmt);
            }
            0
        }
        Ok(Ok(ExecResult::Affected { .. })) => {
            let stmt = Box::new(ysdb_stmt {
                columns: Vec::new(),
                rows: Vec::new(),
                current: Vec::new(),
                idx: usize::MAX,
            });
            unsafe {
                *out = Box::into_raw(stmt);
            }
            0
        }
        Ok(Err(e)) => set_error(db, &e),
        Err(_) => ErrCode::Internal as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_step(stmt: *mut ysdb_stmt) -> c_int {
    if stmt.is_null() {
        return ErrCode::InvalidArg as c_int;
    }
    let s = unsafe { &mut *stmt };
    if s.rows.is_empty() {
        return 0;
    }
    if s.idx == usize::MAX {
        s.idx = 0;
    } else {
        s.idx += 1;
        if s.idx >= s.rows.len() {
            return 0;
        }
    }
    s.current = s.rows[s.idx]
        .iter()
        .map(|v| v.as_ref().and_then(|x| CString::new(x.as_str()).ok()))
        .collect();
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_column_count(stmt: *mut ysdb_stmt) -> c_int {
    if stmt.is_null() {
        return 0;
    }
    unsafe { (*stmt).columns.len() as c_int }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_column_name(stmt: *mut ysdb_stmt, idx: c_int) -> *const c_char {
    if stmt.is_null() || idx < 0 {
        return ptr::null();
    }
    let s = unsafe { &*stmt };
    s.columns
        .get(idx as usize)
        .map_or(ptr::null(), |c| c.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_column_text(stmt: *mut ysdb_stmt, idx: c_int) -> *const c_char {
    if stmt.is_null() || idx < 0 {
        return ptr::null();
    }
    let s = unsafe { &*stmt };
    s.current
        .get(idx as usize)
        .and_then(|v| v.as_ref())
        .map_or(ptr::null(), |c| c.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_column_is_null(stmt: *mut ysdb_stmt, idx: c_int) -> c_int {
    if stmt.is_null() || idx < 0 {
        return 1;
    }
    let s = unsafe { &*stmt };
    if s.current
        .get(idx as usize)
        .and_then(|v| v.as_ref())
        .is_none()
    {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_column_int64(stmt: *mut ysdb_stmt, idx: c_int, out: *mut i64) -> c_int {
    if stmt.is_null() || out.is_null() || idx < 0 {
        return ErrCode::InvalidArg as c_int;
    }
    let p = ysdb_column_text(stmt, idx);
    if p.is_null() {
        return ErrCode::NotFound as c_int;
    }
    let text = unsafe { CStr::from_ptr(p) }.to_string_lossy();
    match text.parse::<i64>() {
        Ok(v) => {
            unsafe {
                *out = v;
            }
            0
        }
        Err(_) => ErrCode::TypeMismatch as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_column_double(stmt: *mut ysdb_stmt, idx: c_int, out: *mut f64) -> c_int {
    if stmt.is_null() || out.is_null() || idx < 0 {
        return ErrCode::InvalidArg as c_int;
    }
    let p = ysdb_column_text(stmt, idx);
    if p.is_null() {
        return ErrCode::NotFound as c_int;
    }
    let text = unsafe { CStr::from_ptr(p) }.to_string_lossy();
    match text.parse::<f64>() {
        Ok(v) => {
            unsafe {
                *out = v;
            }
            0
        }
        Err(_) => ErrCode::TypeMismatch as c_int,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_finalize(stmt: *mut ysdb_stmt) {
    if stmt.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        drop(Box::from_raw(stmt));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn collect_rows(
        user: *mut c_void,
        ncols: c_int,
        _columns: *const *const c_char,
        values: *const *const c_char,
        is_null: *const c_int,
    ) {
        unsafe {
            let out = &mut *(user as *mut Vec<Vec<String>>);
            let mut row = Vec::new();
            for i in 0..ncols as usize {
                if *is_null.add(i) != 0 {
                    row.push("NULL".to_string());
                } else {
                    let s = CStr::from_ptr(*values.add(i))
                        .to_string_lossy()
                        .into_owned();
                    row.push(s);
                }
            }
            out.push(row);
        }
    }

    #[test]
    fn ffi_open_exec_query_close() {
        let dir = crate::core::fs::temp_test_dir("ffi");
        let path = dir.join("ffi.yb");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let mut db: *mut YsdbDb = ptr::null_mut();
        assert_eq!(ysdb_open(cpath.as_ptr(), &mut db), 0);
        assert!(!db.is_null());
        let sql = CString::new(
            "CREATE TABLE t (id INT PRIMARY KEY, v TEXT); INSERT INTO t (id, v) VALUES (1, 'hello')",
        )
        .unwrap();
        assert_eq!(ysdb_exec(db, sql.as_ptr()), 0);
        let q = CString::new("SELECT id, v FROM t").unwrap();
        let mut rows_out: Vec<Vec<String>> = Vec::new();
        assert_eq!(
            ysdb_query(
                db,
                q.as_ptr(),
                Some(collect_rows),
                &mut rows_out as *mut _ as *mut c_void
            ),
            0
        );
        assert_eq!(rows_out, vec![vec!["1".to_string(), "hello".to_string()]]);
        assert_eq!(ysdb_flush(db), 0);
        ysdb_close(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn header_matches_exported_surface() {
        let header = include_str!("../include/ysdb.h");
        assert!(
            !header.starts_with('\u{feff}'),
            "header must not have a BOM"
        );
        for symbol in [
            "ysdb_version",
            "ysdb_open",
            "ysdb_close",
            "ysdb_errmsg",
            "ysdb_exec",
            "ysdb_query",
            "ysdb_put",
            "ysdb_get",
            "ysdb_delete",
            "ysdb_prepare",
            "ysdb_step",
            "ysdb_column_count",
            "ysdb_column_name",
            "ysdb_column_text",
            "ysdb_column_is_null",
            "ysdb_column_int64",
            "ysdb_column_double",
            "ysdb_finalize",
            "ysdb_flush",
        ] {
            assert!(header.contains(symbol), "header missing {symbol}");
        }
        for code in 0..=13 {
            assert!(
                header.contains(&format!(" {code}")),
                "header missing code {code}"
            );
        }
    }

    #[test]
    fn ffi_version_get_and_errors() {
        let dir = crate::core::fs::temp_test_dir("ffi_misc");
        let path = dir.join("misc.yb");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let mut db: *mut YsdbDb = ptr::null_mut();
        assert_eq!(ysdb_open(cpath.as_ptr(), &mut db), 0);
        let version = unsafe { CStr::from_ptr(ysdb_version()) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
        assert_eq!(ysdb_version_str(), env!("CARGO_PKG_VERSION"));

        let table = CString::new("kv").unwrap();
        assert_eq!(
            ysdb_put(
                db,
                table.as_ptr(),
                b"k".as_ptr() as *const c_void,
                1,
                b"value".as_ptr() as *const c_void,
                5
            ),
            0
        );
        let mut need = 0usize;
        assert_eq!(
            ysdb_get(
                db,
                table.as_ptr(),
                b"k".as_ptr() as *const c_void,
                1,
                ptr::null_mut(),
                &mut need
            ),
            0
        );
        assert_eq!(need, 5);
        let mut small = [0u8; 2];
        let mut small_len = small.len();
        assert_eq!(
            ysdb_get(
                db,
                table.as_ptr(),
                b"k".as_ptr() as *const c_void,
                1,
                small.as_mut_ptr() as *mut c_void,
                &mut small_len
            ),
            ErrCode::Range as c_int
        );
        assert_eq!(small_len, 5);
        let mut out = [0u8; 8];
        let mut out_len = out.len();
        assert_eq!(
            ysdb_get(
                db,
                table.as_ptr(),
                b"k".as_ptr() as *const c_void,
                1,
                out.as_mut_ptr() as *mut c_void,
                &mut out_len
            ),
            0
        );
        assert_eq!(&out[..out_len], b"value");
        assert_eq!(
            ysdb_get(
                db,
                table.as_ptr(),
                b"missing".as_ptr() as *const c_void,
                7,
                out.as_mut_ptr() as *mut c_void,
                &mut out_len
            ),
            ErrCode::NotFound as c_int
        );
        let bad = CString::new("SELECT nope FROM kv").unwrap();
        assert_eq!(ysdb_exec(db, bad.as_ptr()), ErrCode::SqlSemantic as c_int);
        let msg = unsafe { CStr::from_ptr(ysdb_errmsg(db)) }
            .to_string_lossy()
            .into_owned();
        assert!(msg.contains("SQL_SEMANTIC"));
        assert_eq!(
            ysdb_delete(db, table.as_ptr(), ptr::null(), 0),
            ErrCode::InvalidArg as c_int
        );
        ysdb_close(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ffi_every_function_and_error_path() {
        let dir = crate::core::fs::temp_test_dir("ffi_all");
        let path = dir.join("all.yb");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let mut out: *mut YsdbDb = ptr::null_mut();
        assert_eq!(
            ysdb_open(ptr::null(), &mut out),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_open(cpath.as_ptr(), ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(ysdb_open(cpath.as_ptr(), &mut out), 0);
        let db = out;
        ysdb_close(ptr::null_mut());
        let null_msg = unsafe { CStr::from_ptr(ysdb_errmsg(ptr::null_mut())) }
            .to_string_lossy()
            .into_owned();
        assert!(null_msg.contains("INVALID_ARG"));
        assert_eq!(
            ysdb_exec(ptr::null_mut(), c"SELECT 1".as_ptr()),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_query(ptr::null_mut(), c"SELECT 1".as_ptr(), None, ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(ysdb_flush(ptr::null_mut()), ErrCode::InvalidArg as c_int);
        assert_eq!(ysdb_column_count(ptr::null_mut()), 0);
        assert!(ysdb_column_name(ptr::null_mut(), 0).is_null());
        assert!(ysdb_column_text(ptr::null_mut(), 0).is_null());
        assert_eq!(ysdb_column_is_null(ptr::null_mut(), 0), 1);
        let mut scratch = 0i64;
        assert_eq!(
            ysdb_column_int64(ptr::null_mut(), 0, &mut scratch),
            ErrCode::InvalidArg as c_int
        );
        let mut dscratch = 0.0f64;
        assert_eq!(
            ysdb_column_double(ptr::null_mut(), 0, &mut dscratch),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(ysdb_step(ptr::null_mut()), ErrCode::InvalidArg as c_int);
        ysdb_finalize(ptr::null_mut());

        let setup = CString::new(
            "CREATE TABLE t (id INT PRIMARY KEY, name TEXT, score FLOAT); INSERT INTO t VALUES (1, 'alice', 2.5)",
        )
        .unwrap();
        assert_eq!(ysdb_exec(db, setup.as_ptr()), 0);
        assert_eq!(ysdb_exec(db, ptr::null()), ErrCode::InvalidArg as c_int);
        assert_eq!(ysdb_exec(db, c"INSERT INTO t (id) VALUES (2)".as_ptr()), 0);
        // Invalid SQL surfaces SqlSemantic and updates errmsg.
        assert_eq!(
            ysdb_exec(db, c"SELECT missing FROM t".as_ptr()),
            ErrCode::SqlSemantic as c_int
        );
        // Query with NULL callback still scans rows.
        assert_eq!(
            ysdb_query(
                db,
                c"SELECT id, name FROM t".as_ptr(),
                None,
                ptr::null_mut()
            ),
            0
        );
        let q = CString::new("SELECT id, name, score FROM t").unwrap();
        let mut stmt: *mut ysdb_stmt = ptr::null_mut();
        assert_eq!(ysdb_prepare(db, q.as_ptr(), &mut stmt), 0);
        assert_eq!(
            ysdb_prepare(ptr::null_mut(), q.as_ptr(), &mut stmt),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_prepare(db, q.as_ptr(), ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_prepare(db, ptr::null(), &mut stmt),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(ysdb_prepare(db, q.as_ptr(), &mut stmt), 0);
        assert_eq!(ysdb_column_count(stmt), 3);
        let name0 = unsafe { CStr::from_ptr(ysdb_column_name(stmt, 0)) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(name0, "id");
        assert!(ysdb_column_name(stmt, 99).is_null());
        assert!(ysdb_column_name(stmt, -1).is_null());
        assert_eq!(ysdb_step(stmt), 1);
        assert_eq!(ysdb_column_is_null(stmt, 0), 0);
        assert_eq!(ysdb_column_is_null(stmt, 99), 1);
        let mut id = 0i64;
        assert_eq!(ysdb_column_int64(stmt, 0, &mut id), 0);
        assert_eq!(id, 1);
        assert_eq!(
            ysdb_column_int64(stmt, 1, &mut id),
            ErrCode::TypeMismatch as c_int
        );
        assert_eq!(
            ysdb_column_int64(stmt, 0, ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        let mut score = 0.0f64;
        assert_eq!(ysdb_column_double(stmt, 2, &mut score), 0);
        assert!((score - 2.5).abs() < 1e-9);
        assert_eq!(
            ysdb_column_double(stmt, 1, &mut score),
            ErrCode::TypeMismatch as c_int
        );
        assert_eq!(
            ysdb_column_double(stmt, 99, &mut score),
            ErrCode::NotFound as c_int
        );
        assert_eq!(ysdb_step(stmt), 1);
        assert_eq!(ysdb_column_is_null(stmt, 1), 1);
        assert_eq!(ysdb_column_is_null(stmt, 2), 1);
        assert!(ysdb_column_text(stmt, 1).is_null());
        assert_eq!(
            ysdb_column_int64(stmt, 1, &mut id),
            ErrCode::NotFound as c_int
        );
        assert_eq!(
            ysdb_column_double(stmt, 2, &mut score),
            ErrCode::NotFound as c_int
        );
        assert_eq!(ysdb_step(stmt), 0);
        assert_eq!(ysdb_step(stmt), 0);
        ysdb_finalize(stmt);

        // Affected statements yield an empty cursor; null columns report NULL.
        let mut affected: *mut ysdb_stmt = ptr::null_mut();
        assert_eq!(
            ysdb_prepare(
                db,
                c"UPDATE t SET name = 'bob' WHERE id = 1".as_ptr(),
                &mut affected
            ),
            0
        );
        assert_eq!(ysdb_column_count(affected), 0);
        assert_eq!(ysdb_step(affected), 0);
        ysdb_finalize(affected);

        let mut null_stmt: *mut ysdb_stmt = ptr::null_mut();
        assert_eq!(
            ysdb_prepare(
                db,
                c"SELECT id, missing FROM (SELECT 1)".as_ptr(),
                &mut null_stmt
            ),
            ErrCode::SqlSyntax as c_int
        );
        let mut row_stmt: *mut ysdb_stmt = ptr::null_mut();
        let qnull = CString::new("SELECT id, name, score FROM t WHERE id = 2").unwrap();
        assert_eq!(ysdb_prepare(db, qnull.as_ptr(), &mut row_stmt), 0);
        assert_eq!(ysdb_step(row_stmt), 1);
        assert!(ysdb_column_text(row_stmt, 1).is_null());
        assert_eq!(ysdb_column_is_null(row_stmt, 1), 1);
        assert_eq!(ysdb_column_is_null(row_stmt, 2), 1);
        ysdb_finalize(row_stmt);

        let table = CString::new("kv").unwrap();
        let key = b"k";
        let value = b"v";
        assert_eq!(
            ysdb_put(
                db,
                ptr::null(),
                key.as_ptr() as *const c_void,
                1,
                value.as_ptr() as *const c_void,
                1
            ),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_put(
                db,
                table.as_ptr(),
                ptr::null(),
                1,
                value.as_ptr() as *const c_void,
                1
            ),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_put(
                db,
                table.as_ptr(),
                key.as_ptr() as *const c_void,
                1,
                value.as_ptr() as *const c_void,
                1
            ),
            0
        );
        let mut need = 0usize;
        assert_eq!(
            ysdb_get(
                db,
                table.as_ptr(),
                ptr::null(),
                1,
                ptr::null_mut(),
                &mut need
            ),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_get(
                db,
                table.as_ptr(),
                key.as_ptr() as *const c_void,
                1,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_delete(db, ptr::null(), ptr::null(), 0),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_delete(db, table.as_ptr(), key.as_ptr() as *const c_void, 1),
            0
        );
        assert_eq!(
            ysdb_get(
                db,
                table.as_ptr(),
                key.as_ptr() as *const c_void,
                1,
                ptr::null_mut(),
                &mut need
            ),
            ErrCode::NotFound as c_int
        );
        assert_eq!(ysdb_flush(db), 0);
        ysdb_close(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ffi_prepare_step_columns() {
        let dir = crate::core::fs::temp_test_dir("ffi_stmt");
        let path = dir.join("ffi_stmt.yb");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let mut db: *mut YsdbDb = ptr::null_mut();
        assert_eq!(ysdb_open(cpath.as_ptr(), &mut db), 0);
        let setup = CString::new(
            "CREATE TABLE t (id INT PRIMARY KEY, v TEXT); INSERT INTO t VALUES (1, 'hello'), (2, 'x')",
        )
        .unwrap();
        assert_eq!(ysdb_exec(db, setup.as_ptr()), 0);
        let sql = CString::new("SELECT id, v FROM t ORDER BY id").unwrap();
        let mut stmt: *mut ysdb_stmt = ptr::null_mut();
        assert_eq!(ysdb_prepare(db, sql.as_ptr(), &mut stmt), 0);
        assert_eq!(ysdb_column_count(stmt), 2);
        assert_eq!(ysdb_step(stmt), 1);
        let mut id = 0i64;
        assert_eq!(ysdb_column_int64(stmt, 0, &mut id), 0);
        assert_eq!(id, 1);
        let text = unsafe { CStr::from_ptr(ysdb_column_text(stmt, 1)) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(text, "hello");
        assert_eq!(ysdb_column_is_null(stmt, 1), 0);
        assert_eq!(ysdb_step(stmt), 1);
        assert_eq!(ysdb_step(stmt), 0);
        ysdb_finalize(stmt);
        ysdb_close(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod tx_stats_tests {
    use super::*;

    #[test]
    fn ffi_transactions_stats_verify_and_null_paths() {
        let dir = crate::core::fs::temp_test_dir("ffi_tx");
        let path = dir.join("tx.yb");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let mut db: *mut YsdbDb = ptr::null_mut();
        assert_eq!(ysdb_open(cpath.as_ptr(), &mut db), 0);
        assert_eq!(ysdb_in_transaction(ptr::null_mut()), 0);
        assert_eq!(ysdb_begin(ptr::null_mut()), ErrCode::InvalidArg as c_int);
        assert_eq!(ysdb_commit(ptr::null_mut()), ErrCode::InvalidArg as c_int);
        assert_eq!(ysdb_rollback(ptr::null_mut()), ErrCode::InvalidArg as c_int);
        assert_eq!(
            ysdb_get_stats(ptr::null_mut(), ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_verify(ptr::null_mut(), ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        let table = CString::new("t").unwrap();
        assert_eq!(
            ysdb_put(
                db,
                table.as_ptr(),
                b"k".as_ptr() as *const c_void,
                1,
                b"old".as_ptr() as *const c_void,
                3
            ),
            0
        );
        let log_len = std::fs::metadata(unsafe { &*db }.db.log_path())
            .unwrap()
            .len();
        assert_eq!(ysdb_begin(db), 0);
        assert_eq!(ysdb_in_transaction(db), 1);
        assert_eq!(ysdb_begin(db), ErrCode::SqlSemantic as c_int);
        assert_eq!(
            ysdb_put(
                db,
                table.as_ptr(),
                b"k".as_ptr() as *const c_void,
                1,
                b"tx".as_ptr() as *const c_void,
                2
            ),
            0
        );
        assert_eq!(ysdb_flush(db), ErrCode::Busy as c_int);
        assert_eq!(
            std::fs::metadata(unsafe { &*db }.db.log_path())
                .unwrap()
                .len(),
            log_len
        );
        assert_eq!(ysdb_rollback(db), 0);
        assert_eq!(ysdb_in_transaction(db), 0);
        let mut out = [0u8; 8];
        let mut out_len = out.len();
        assert_eq!(
            ysdb_get(
                db,
                table.as_ptr(),
                b"k".as_ptr() as *const c_void,
                1,
                out.as_mut_ptr() as *mut c_void,
                &mut out_len
            ),
            0
        );
        assert_eq!(&out[..out_len], b"old");
        assert_eq!(ysdb_begin(db), 0);
        assert_eq!(
            ysdb_put(
                db,
                table.as_ptr(),
                b"k".as_ptr() as *const c_void,
                1,
                b"new".as_ptr() as *const c_void,
                3
            ),
            0
        );
        assert_eq!(ysdb_commit(db), 0);
        assert_eq!(ysdb_commit(db), ErrCode::SqlSemantic as c_int);
        let mut stats = ysdb_stats {
            tables: 0,
            sst_files: 0,
            memtable_entries: 0,
            memtable_versions: 0,
            sst_bytes: 0,
            log_bytes: 0,
            changes: 0,
            snapshots: 0,
            applied_seq: 0,
        };
        assert_eq!(ysdb_get_stats(db, &mut stats), 0);
        assert_eq!(stats.tables, 1);
        assert!(stats.applied_seq >= 2);
        let mut integ = ysdb_integrity {
            tables: 0,
            sst_files: 0,
            log_segments: 0,
            log_batches: 0,
            applied_seq: 0,
        };
        assert_eq!(ysdb_verify(db, &mut integ), 0);
        assert_eq!(integ.tables, 1);
        assert_eq!(integ.applied_seq, stats.applied_seq);
        assert_eq!(
            ysdb_get_stats(db, ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_verify(db, ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        ysdb_close(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn ffi_open_with_config_roundtrip_and_validation() {
        let dir = crate::core::fs::temp_test_dir("ffi_cfg");
        let path = dir.join("cfg.yb");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let mut cfg = ysdb_config {
            size: 0,
            sync_mode: 0,
            replay_mode: 0,
            create_if_missing: 0,
            verify_on_open: 0,
            auto_flush_entries: 0,
            max_changes: 0,
            max_key_bytes: 0,
            max_qualifier_bytes: 0,
            max_value_bytes: 0,
            max_batch_ops: 0,
            max_name_bytes: 0,
            log_retention_bytes: 0,
            compaction_fanout: 0,
            read_only: 0,
        };
        assert_eq!(
            ysdb_config_default(ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(ysdb_config_default(&mut cfg), 0);
        assert_eq!(cfg.size, std::mem::size_of::<ysdb_config>() as u64);
        assert_eq!(cfg.auto_flush_entries, 10_000);
        cfg.sync_mode = 1;
        cfg.auto_flush_entries = 2;
        cfg.compaction_fanout = 2;
        let mut db: *mut YsdbDb = ptr::null_mut();
        assert_eq!(ysdb_open_with_config(cpath.as_ptr(), &cfg, &mut db), 0);
        assert!(!db.is_null());
        let table = CString::new("t").unwrap();
        for (k, v) in [(b"a", b"1"), (b"b", b"2"), (b"c", b"3")] {
            assert_eq!(
                ysdb_put(
                    db,
                    table.as_ptr(),
                    k.as_ptr() as *const c_void,
                    1,
                    v.as_ptr() as *const c_void,
                    1
                ),
                0
            );
        }
        let mut stats = ysdb_stats {
            tables: 0,
            sst_files: 0,
            memtable_entries: 0,
            memtable_versions: 0,
            sst_bytes: 0,
            log_bytes: 0,
            changes: 0,
            snapshots: 0,
            applied_seq: 0,
        };
        assert_eq!(ysdb_get_stats(db, &mut stats), 0);
        assert!(stats.tables >= 1);
        assert_eq!(
            ysdb_verify(db, ptr::null_mut()),
            ErrCode::InvalidArg as c_int
        );
        ysdb_close(db);

        let mut bad = cfg;
        bad.size = 1;
        assert_eq!(
            ysdb_open_with_config(cpath.as_ptr(), &bad, &mut db),
            ErrCode::InvalidArg as c_int
        );
        bad = cfg;
        bad.sync_mode = 9;
        assert_eq!(
            ysdb_open_with_config(cpath.as_ptr(), &bad, &mut db),
            ErrCode::InvalidArg as c_int
        );
        bad = cfg;
        bad.verify_on_open = 2;
        assert_eq!(
            ysdb_open_with_config(cpath.as_ptr(), &bad, &mut db),
            ErrCode::InvalidArg as c_int
        );
        assert_eq!(
            ysdb_open_with_config(cpath.as_ptr(), ptr::null(), &mut db),
            0
        );
        assert!(!db.is_null());
        ysdb_close(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod topology_ffi_tests {
    use super::*;
    use crate::core::topology::PartitionSpec;

    #[test]
    fn ffi_topology_bytes_and_partition_lookup() {
        let dir = crate::core::fs::temp_test_dir("ffi_topo");
        let path = dir.join("topo.yb");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let mut db: *mut YsdbDb = ptr::null_mut();
        assert_eq!(ysdb_open(cpath.as_ptr(), &mut db), 0);
        let mut need = 0usize;
        assert_eq!(
            ysdb_topology_get_bytes(db, ptr::null_mut(), &mut need),
            ErrCode::NotFound as c_int
        );
        assert_eq!(
            ysdb_set_topology_bytes(db, ptr::null(), 0),
            ErrCode::InvalidArg as c_int
        );
        let bad = b"not a topology";
        assert_eq!(
            ysdb_set_topology_bytes(db, bad.as_ptr() as *const c_void, bad.len()),
            ErrCode::Corrupt as c_int
        );
        let topo = Topology::new(
            2,
            vec![
                PartitionSpec {
                    name: "p0".into(),
                    start_key: vec![],
                    end_key: Some(b"m".to_vec()),
                    replicas: 2,
                },
                PartitionSpec {
                    name: "p1".into(),
                    start_key: b"m".to_vec(),
                    end_key: None,
                    replicas: 1,
                },
            ],
        )
        .unwrap();
        let bytes = topo.encode().unwrap();
        assert_eq!(
            ysdb_set_topology_bytes(db, bytes.as_ptr() as *const c_void, bytes.len()),
            0
        );
        let mut qlen = 0usize;
        assert_eq!(ysdb_topology_get_bytes(db, ptr::null_mut(), &mut qlen), 0);
        assert_eq!(qlen, bytes.len());
        let mut small = vec![0u8; 4];
        let mut small_len = small.len();
        assert_eq!(
            ysdb_topology_get_bytes(db, small.as_mut_ptr() as *mut c_void, &mut small_len),
            ErrCode::Range as c_int
        );
        assert_eq!(small_len, bytes.len());
        let mut out = vec![0u8; bytes.len()];
        let mut out_len = out.len();
        assert_eq!(
            ysdb_topology_get_bytes(db, out.as_mut_ptr() as *mut c_void, &mut out_len),
            0
        );
        assert_eq!(out_len, bytes.len());
        assert_eq!(out, bytes);

        let key = b"apple";
        let mut name_len = 0usize;
        assert_eq!(
            ysdb_partition_for_key(
                db,
                key.as_ptr() as *const c_void,
                key.len(),
                ptr::null_mut(),
                &mut name_len,
                ptr::null_mut()
            ),
            0
        );
        assert_eq!(name_len, 3);
        let mut name = vec![0i8; 2];
        let mut cap = name.len();
        let mut reps = 0u32;
        assert_eq!(
            ysdb_partition_for_key(
                db,
                key.as_ptr() as *const c_void,
                key.len(),
                name.as_mut_ptr() as *mut c_char,
                &mut cap,
                &mut reps
            ),
            ErrCode::Range as c_int
        );
        assert_eq!(cap, 3);
        let mut name = vec![0i8; 3];
        let mut cap = name.len();
        assert_eq!(
            ysdb_partition_for_key(
                db,
                key.as_ptr() as *const c_void,
                key.len(),
                name.as_mut_ptr() as *mut c_char,
                &mut cap,
                &mut reps
            ),
            0
        );
        assert_eq!(cap, 3);
        assert_eq!(
            unsafe { CStr::from_ptr(name.as_ptr() as *const c_char) },
            c"p0"
        );
        assert_eq!(reps, 2);
        let middle = b"m1";
        let mut name = vec![0i8; 8];
        let mut cap = name.len();
        assert_eq!(
            ysdb_partition_for_key(
                db,
                middle.as_ptr() as *const c_void,
                middle.len(),
                name.as_mut_ptr() as *mut c_char,
                &mut cap,
                &mut reps
            ),
            0
        );
        assert_eq!(
            unsafe { CStr::from_ptr(name.as_ptr() as *const c_char) },
            c"p1"
        );
        assert_eq!(reps, 1);
        assert_eq!(
            ysdb_partition_for_key(
                db,
                ptr::null(),
                1,
                ptr::null_mut(),
                &mut cap,
                ptr::null_mut()
            ),
            ErrCode::InvalidArg as c_int
        );
        ysdb_close(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
