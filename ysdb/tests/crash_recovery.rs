use std::process::Command;
use ysdb::core::db::Database;
use ysdb::core::fs::temp_test_dir;

const CHILD: &str = env!("CARGO_BIN_EXE_ysdb_crash_child");

fn crash_run(dir: &std::path::Path, scenario: &str) -> std::path::PathBuf {
    let path = dir.join(format!("{scenario}.yb"));
    let status = Command::new(CHILD)
        .arg(&path)
        .arg(scenario)
        .status()
        .expect("spawn crash child");
    assert!(
        !status.success(),
        "child scenario {scenario} must abort, got {status:?}"
    );
    path
}

fn assert_seed_rows(db: &Database, rows: usize) {
    for i in 0..rows {
        let key = format!("r{i:02}");
        let got = db
            .get("t", key.as_bytes(), "cf_default", b"c")
            .unwrap_or_else(|e| panic!("get r{i:02} failed: {e}"));
        assert_eq!(got, Some(b"value".to_vec()), "row r{i:02}");
    }
}

#[test]
fn child_abort_after_wal_commit_recovers_all_rows() {
    let dir = temp_test_dir("crash_wal");
    let path = crash_run(&dir, "wal_only");
    let db = Database::open(&path).unwrap();
    assert_seed_rows(&db, 20);
    let rep = db.verify_integrity().unwrap();
    assert_eq!(rep.tables, 1);
    assert!(rep.log_batches >= 2);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn child_abort_mid_wal_append_truncates_only_tail() {
    let dir = temp_test_dir("crash_wal_tail");
    let path = crash_run(&dir, "mid_wal_append");
    {
        let mut db = Database::open(&path).unwrap();
        assert_eq!(
            db.get("t", b"r00", "cf_default", b"c").unwrap(),
            Some(b"seed".to_vec())
        );
        assert_eq!(db.get("t", b"r01", "cf_default", b"c").unwrap(), None);
        db.verify_integrity().unwrap();
        let active = db.log_path();
        assert_eq!(std::fs::metadata(&active).unwrap().len(), 0);
        db.put("t", b"r02", "cf_default", b"c", b"after").unwrap();
        db.flush().unwrap();
    }
    let db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"r00", "cf_default", b"c").unwrap(),
        Some(b"seed".to_vec())
    );
    assert_eq!(
        db.get("t", b"r02", "cf_default", b"c").unwrap(),
        Some(b"after".to_vec())
    );
    db.verify_integrity().unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn child_abort_after_flush_and_unflushed_write_recovers_both() {
    let dir = temp_test_dir("crash_after_flush");
    let path = crash_run(&dir, "flush_complete_then_abort");
    let db = Database::open(&path).unwrap();
    for i in 0..10 {
        let key = format!("r{i:02}");
        assert_eq!(
            db.get("t", key.as_bytes(), "cf_default", b"c").unwrap(),
            Some(b"value".to_vec())
        );
    }
    assert_eq!(
        db.get("t", b"after", "cf_default", b"c").unwrap(),
        Some(b"value".to_vec())
    );
    let rep = db.verify_integrity().unwrap();
    assert!(rep.sst_files >= 1);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn child_abort_at_every_flush_stage_recovers_committed_wal() {
    let dir = temp_test_dir("crash_flush_stages");
    for scenario in [
        "flush_sst_write",
        "flush_sst_sync",
        "flush_sst_rename_before",
        "flush_sst_rename_after",
        "flush_manifest_write",
        "flush_manifest_sync",
        "flush_log_rotate",
    ] {
        let path = crash_run(&dir, scenario);
        {
            let mut db =
                Database::open(&path).unwrap_or_else(|e| panic!("{scenario}: reopen failed: {e}"));
            assert_seed_rows(&db, 20);
            db.verify_integrity()
                .unwrap_or_else(|e| panic!("{scenario}: integrity failed: {e}"));
            db.put("t", b"newrow", "cf_default", b"c", b"value")
                .unwrap_or_else(|e| panic!("{scenario}: put after crash failed: {e}"));
            db.flush()
                .unwrap_or_else(|e| panic!("{scenario}: flush after crash failed: {e}"));
            db.verify_integrity()
                .unwrap_or_else(|e| panic!("{scenario}: integrity after flush failed: {e}"));
        }
        let db = Database::open(&path)
            .unwrap_or_else(|e| panic!("{scenario}: second reopen failed: {e}"));
        assert_seed_rows(&db, 20);
        assert_eq!(
            db.get("t", b"newrow", "cf_default", b"c").unwrap(),
            Some(b"value".to_vec()),
            "{scenario}"
        );
        db.verify_integrity().unwrap();
        drop(db);
        remove_db_prefix(&path);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn child_abort_during_compaction_preserves_versions_and_snapshot() {
    let dir = temp_test_dir("crash_compact");
    for scenario in ["compact_sst_write", "compact_manifest_write"] {
        let path = crash_run(&dir, scenario);
        {
            let mut db =
                Database::open(&path).unwrap_or_else(|e| panic!("{scenario}: reopen failed: {e}"));
            db.verify_integrity().unwrap();
            assert_eq!(
                db.get("t", b"r", "cf_default", b"c").unwrap(),
                Some(b"v3".to_vec())
            );
            let hist = db.history("t", b"r", "cf_default", b"c", None).unwrap();
            assert_eq!(hist.len(), 3, "{scenario}");
            let snap = db.snapshot_seq("s1").expect("snapshot survives");
            assert_eq!(
                db.get_as_known("t", b"r", "cf_default", b"c", None, snap)
                    .unwrap(),
                Some(b"v1".to_vec())
            );
            db.compact().unwrap();
            db.verify_integrity().unwrap();
            assert_eq!(
                db.get("t", b"r", "cf_default", b"c").unwrap(),
                Some(b"v3".to_vec())
            );
        }
        let db = Database::open(&path).unwrap();
        assert_eq!(
            db.get("t", b"r", "cf_default", b"c").unwrap(),
            Some(b"v3".to_vec())
        );
        db.verify_integrity().unwrap();
        drop(db);
        remove_db_prefix(&path);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn child_abort_during_snapshot_manifest_write_keeps_database_usable() {
    let dir = temp_test_dir("crash_snapshot");
    let path = crash_run(&dir, "snapshot_manifest_write");
    let mut db = Database::open(&path).unwrap();
    for i in 0..5 {
        let key = format!("r{i:02}");
        assert_eq!(
            db.get("t", key.as_bytes(), "cf_default", b"c").unwrap(),
            Some(b"value".to_vec())
        );
    }
    if let Some(seq) = db.snapshot_seq("s1") {
        assert!(seq > 0);
    }
    db.verify_integrity().unwrap();
    db.create_snapshot("s2").unwrap();
    db.flush().unwrap();
    drop(db);
    let db = Database::open(&path).unwrap();
    assert!(db.snapshot_seq("s2").is_some());
    db.verify_integrity().unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

fn remove_db_prefix(path: &std::path::Path) {
    let Some(name) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
        return;
    };
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    if let Ok(entries) = std::fs::read_dir(parent) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n == name || n.starts_with(&format!("{name}.")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn run_child_on(path: &std::path::Path, scenario: &str) {
    let status = Command::new(CHILD)
        .arg(path)
        .arg(scenario)
        .status()
        .expect("spawn crash child");
    assert!(
        !status.success(),
        "child scenario {scenario} must abort, got {status:?}"
    );
}

fn corrupt_newest_manifest_slot(path: &std::path::Path) {
    let mut mpath = path.as_os_str().to_os_string();
    mpath.push(".manifest");
    let mut bytes = std::fs::read(&mpath).unwrap();
    let g0 = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
    let g1 = u64::from_le_bytes(bytes[64 * 1024 + 4..64 * 1024 + 12].try_into().unwrap());
    let newest = if g0 >= g1 { 0 } else { 1 };
    bytes[newest * 64 * 1024 + 20] ^= 0xFF;
    std::fs::write(&mpath, bytes).unwrap();
}

#[test]
fn child_abort_during_background_compaction_recovers_and_cleans_bg() {
    let dir = temp_test_dir("crash_bg_compact");
    let path = crash_run(&dir, "bg_compaction_write");
    let db = Database::open(&path).unwrap();
    let bgs: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".bg"))
        .collect();
    assert!(bgs.is_empty(), "stale bg files: {bgs:?}");
    for i in 0..20 {
        let key = format!("r{i:02}");
        assert_eq!(
            db.get("t", key.as_bytes(), "cf_default", b"c").unwrap(),
            Some(b"first".to_vec())
        );
    }
    for i in 20..40 {
        let key = format!("r{i:02}");
        assert_eq!(
            db.get("t", key.as_bytes(), "cf_default", b"c").unwrap(),
            Some(b"second".to_vec())
        );
    }
    db.verify_integrity().unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn child_abort_mid_transaction_commit_records_are_discarded() {
    let dir = temp_test_dir("crash_tx_commit");
    let path = crash_run(&dir, "tx_commit_partial");
    let db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"base", "cf_default", b"c").unwrap(),
        Some(b"committed".to_vec())
    );
    assert_eq!(db.get("t", b"tx", "cf_default", b"c").unwrap(), None);
    db.verify_integrity().unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn child_abort_during_manifest_heal_keeps_fallback_and_repairs_on_reopen() {
    let dir = temp_test_dir("crash_manifest_heal");
    let path = dir.join("manifest_heal_write.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(ysdb::core::catalog::TableSchema::simple("t"))
            .unwrap();
        db.put("t", b"k", "cf_default", b"c", b"base").unwrap();
        db.flush().unwrap();
        db.create_snapshot("s").unwrap();
    }
    corrupt_newest_manifest_slot(&path);
    run_child_on(&path, "manifest_heal_write");
    let db = Database::open(&path).unwrap();
    assert!(db.recovery_info().manifest_fallback);
    assert!(db.recovery_info().manifest_repaired);
    assert_eq!(
        db.get("t", b"k", "cf_default", b"c").unwrap(),
        Some(b"base".to_vec())
    );
    db.verify_integrity().unwrap();
    drop(db);
    let again = Database::open(&path).unwrap();
    assert!(!again.recovery_info().manifest_fallback);
    again.verify_integrity().unwrap();
    drop(again);
    let _ = std::fs::remove_dir_all(&dir);
}
