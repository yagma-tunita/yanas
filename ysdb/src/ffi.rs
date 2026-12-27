#![allow(clippy::not_unsafe_ptr_arg_deref)]
use crate::core::db::Database;
use crate::core::error::{Err, ErrCode};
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

#[unsafe(no_mangle)]
pub extern "C" fn ysdb_version() -> *const c_char {
    c"0.1.0".as_ptr()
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
}
