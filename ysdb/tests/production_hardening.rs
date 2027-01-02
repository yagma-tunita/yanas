use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use ysdb::core::catalog::{KeyEncoding, TableSchema};
use ysdb::core::clock::LogicalClock;
use ysdb::core::db::{Database, Options};
use ysdb::core::error::ErrCode;
use ysdb::core::fs::{FaultFs, FaultPlan, StdFs, temp_test_dir};
use ysdb::core::topology::{PartitionSpec, Topology};
use ysdb::core::types::WriteOp;
use ysdb::sql::{ExecResult, SqlValue, bind_params, execute, execute_params};

fn int_pk(v: i64) -> Vec<u8> {
    ((v as u64) ^ (1u64 << 63)).to_be_bytes().to_vec()
}

fn sst_files(dir: &Path, base: &str) -> Vec<PathBuf> {
    let prefix = format!("{base}.sst.");
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with(&prefix))
                .unwrap_or(false)
        })
        .collect();
    out.sort();
    out
}

fn manifest_slots(path: &Path) -> Vec<u8> {
    let mut m = path.as_os_str().to_os_string();
    m.push(".manifest");
    fs::read(PathBuf::from(m)).unwrap()
}

fn slot_generation(bytes: &[u8], slot: usize) -> u64 {
    let off = slot * 64 * 1024;
    u64::from_le_bytes(bytes[off + 4..off + 12].try_into().unwrap())
}

fn corrupt_newest_slot(path: &Path) {
    let mut bytes = manifest_slots(path);
    let g0 = slot_generation(&bytes, 0);
    let g1 = slot_generation(&bytes, 1);
    let newest = if g0 >= g1 { 0 } else { 1 };
    let off = newest * 64 * 1024 + 20;
    bytes[off] ^= 0xff;
    let mut m = path.as_os_str().to_os_string();
    m.push(".manifest");
    fs::write(PathBuf::from(m), bytes).unwrap();
}

fn sql_rows(db: &mut Database, q: &str) -> Vec<Vec<SqlValue>> {
    match execute(db, q).unwrap_or_else(|e| panic!("{q}: {e}")) {
        ExecResult::Rows(r) => r.rows,
        ExecResult::Affected { .. } => panic!("expected rows: {q}"),
    }
}

fn affected(db: &mut Database, q: &str) -> u64 {
    match execute(db, q).unwrap_or_else(|e| panic!("{q}: {e}")) {
        ExecResult::Affected { rows } => rows,
        ExecResult::Rows(_) => panic!("expected affected: {q}"),
    }
}

#[test]
fn startup_gc_removes_only_unreferenced_and_temp_sst_files() {
    let dir = temp_test_dir("hardening_gc");
    let path = dir.join("db.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
        db.flush().unwrap();
    }
    let base = "db.yb";
    let live = sst_files(&dir, base);
    assert!(!live.is_empty());
    let orphan = dir.join(format!("{base}.sst.deadbeef.1.999999"));
    let tmp = dir.join(format!("{base}.sst.deadbeef.1.999998.tmp"));
    fs::write(&orphan, b"orphan").unwrap();
    fs::write(&tmp, b"tmp").unwrap();
    {
        let db = Database::open(&path).unwrap();
        assert!(!orphan.exists());
        assert!(!tmp.exists());
        for p in &live {
            assert!(p.exists(), "live SST deleted: {}", p.display());
        }
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v1".to_vec())
        );
        let injected = dir.join(format!("{base}.sst.cafebabe.2.123456"));
        fs::write(&injected, b"orphan").unwrap();
        assert_eq!(db.garbage_collect().unwrap(), 1);
        assert!(!injected.exists());
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn two_generation_manifest_retains_old_ssts_for_fallback_then_collects() {
    let dir = temp_test_dir("hardening_two_gen");
    let path = dir.join("db.yb");
    let base = "db.yb";
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        for i in 0..10 {
            db.put("t", format!("a{i}").as_bytes(), "cf_default", b"c", b"1")
                .unwrap();
        }
        db.flush().unwrap();
        for i in 0..10 {
            db.put("t", format!("b{i}").as_bytes(), "cf_default", b"c", b"2")
                .unwrap();
        }
        db.flush().unwrap();
        db.compact().unwrap();
        // The previous manifest generation still references the compacted
        // input SSTs, so they must remain on disk right after compaction.
        assert!(sst_files(&dir, base).len() >= 3);
        db.create_snapshot("s1").unwrap();
        // The next manifest save overwrote the generation that referenced the
        // old SSTs, so the collector may now reclaim them.
        assert_eq!(sst_files(&dir, base).len(), 1);
    }
    // Make a fresh compacted state with two valid manifest generations, then
    // corrupting the newest slot must fall back to the previous generation and
    // still open with every row.
    let path2 = dir.join("db2.yb");
    {
        let mut db = Database::open(&path2).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        for i in 0..10 {
            db.put("t", format!("a{i}").as_bytes(), "cf_default", b"c", b"1")
                .unwrap();
        }
        db.flush().unwrap();
        for i in 0..10 {
            db.put("t", format!("b{i}").as_bytes(), "cf_default", b"c", b"2")
                .unwrap();
        }
        db.flush().unwrap();
        db.compact().unwrap();
    }
    corrupt_newest_slot(&path2);
    {
        let db = Database::open(&path2).unwrap();
        for i in 0..10 {
            assert_eq!(
                db.get("t", format!("a{i}").as_bytes(), "cf_default", b"c")
                    .unwrap(),
                Some(b"1".to_vec())
            );
            assert_eq!(
                db.get("t", format!("b{i}").as_bytes(), "cf_default", b"c")
                    .unwrap(),
                Some(b"2".to_vec())
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn log_pruning_keeps_segments_needed_by_older_manifest_generation() {
    let dir = temp_test_dir("hardening_prune");
    let path = dir.join("db.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        for i in 0..10 {
            db.put("t", format!("a{i}").as_bytes(), "cf_default", b"c", b"1")
                .unwrap();
        }
        db.flush().unwrap();
        for i in 0..5 {
            db.put("t", format!("b{i}").as_bytes(), "cf_default", b"c", b"2")
                .unwrap();
        }
        db.flush().unwrap();
        // Both manifest slots differ in last_seq here (older=11, newer=16).
        // Pruning with a huge threshold must retain the segment holding the
        // newer writes because the older slot may need to replay it.
        let removed = db.prune_logs_before(1_000_000).unwrap();
        assert!(removed >= 1);
        let segs = db.log_segments().unwrap();
        let active = db.log_path();
        assert!(
            segs.iter()
                .any(|s| s != &active && s.to_string_lossy().ends_with(".log.12")),
            "newer segment was pruned: {segs:?}"
        );
    }
    corrupt_newest_slot(&path);
    {
        let mut db = Database::open(&path).unwrap();
        for i in 0..10 {
            assert_eq!(
                db.get("t", format!("a{i}").as_bytes(), "cf_default", b"c")
                    .unwrap(),
                Some(b"1".to_vec())
            );
        }
        for i in 0..5 {
            assert_eq!(
                db.get("t", format!("b{i}").as_bytes(), "cf_default", b"c")
                    .unwrap(),
                Some(b"2".to_vec())
            );
        }
        // Flush advances last_seq and a following manifest save rotates both
        // slots onto the same last_seq, so the next prune can reclaim every
        // covered inactive segment.
        db.flush().unwrap();
        db.create_snapshot("s").unwrap();
        let active = db.log_path();
        let before = db.log_segments().unwrap();
        let _ = db.prune_logs_before(1_000_000).unwrap();
        let after = db.log_segments().unwrap();
        assert!(after.len() < before.len());
        assert!(after.contains(&active));
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resource_limits_reject_writes_without_mutating_state() {
    let dir = temp_test_dir("hardening_limits");
    let path = dir.join("db.yb");
    let opts = Options {
        max_key_bytes: 4,
        max_qualifier_bytes: 3,
        max_value_bytes: 4,
        max_batch_ops: 2,
        max_name_bytes: 12,
        ..Options::default()
    };
    let mut db = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        opts,
    )
    .unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    db.put("t", b"key1", "cf_default", b"abc", b"val1").unwrap();
    let seq = db.applied_seq();
    let entries = db.stats().unwrap().memtable_entries;

    assert_eq!(
        db.put("t", b"toolong", "cf_default", b"abc", b"v")
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    assert_eq!(
        db.put("t", b"k", "cf_default", b"abcd", b"v")
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    assert_eq!(
        db.put("t", b"k", "cf_default", b"q", b"value")
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    let ops = vec![
        WriteOp::Put {
            table: "t".into(),
            row_key: b"a".to_vec(),
            family: "cf_default".into(),
            qualifier: b"q".to_vec(),
            ts: None,
            value: b"v".to_vec(),
        };
        3
    ];
    assert_eq!(
        db.write_batch(ops).unwrap_err().read_code(),
        ErrCode::InvalidArg
    );
    assert_eq!(
        db.create_family("t", "toolongfamily")
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    assert_eq!(
        db.create_snapshot("toolongsnapshot")
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    let mut bad = TableSchema::simple("toolongtablename");
    bad.name = "toolongtablename".into();
    assert_eq!(
        db.create_table(bad).unwrap_err().read_code(),
        ErrCode::InvalidArg
    );
    assert_eq!(db.applied_seq(), seq);
    assert_eq!(db.stats().unwrap().memtable_entries, entries);
    assert_eq!(
        db.get("t", b"key1", "cf_default", b"abc").unwrap(),
        Some(b"val1".to_vec())
    );

    let zero = dir.join("zero.yb");
    let bad_opts = Options {
        max_key_bytes: 0,
        ..Options::default()
    };
    assert_eq!(
        Database::open_with(
            &zero,
            Box::new(StdFs::new()),
            Box::new(LogicalClock::new(1)),
            bad_opts,
        )
        .err()
        .unwrap()
        .read_code(),
        ErrCode::InvalidArg
    );
    let bad_fanout = Options {
        compaction_fanout: 1,
        ..Options::default()
    };
    assert_eq!(
        Database::open_with(
            &zero,
            Box::new(StdFs::new()),
            Box::new(LogicalClock::new(1)),
            bad_fanout,
        )
        .err()
        .unwrap()
        .read_code(),
        ErrCode::InvalidArg
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sql_signed_int_primary_keys_order_and_range_correctly() {
    let dir = temp_test_dir("hardening_signed_pk");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    affected(&mut db, "CREATE TABLE neg (id INT PRIMARY KEY, v TEXT)");
    affected(
        &mut db,
        "INSERT INTO neg (id, v) VALUES (-10, 'a'), (-2, 'b'), (0, 'c'), (5, 'd')",
    );
    let ids = sql_rows(&mut db, "SELECT id FROM neg ORDER BY id");
    let got: Vec<i64> = ids
        .iter()
        .map(|r| match r[0] {
            SqlValue::Int(v) => v,
            _ => panic!("not int"),
        })
        .collect();
    assert_eq!(got, vec![-10, -2, 0, 5]);

    let range = sql_rows(
        &mut db,
        "SELECT id FROM neg WHERE id >= -5 AND id < 5 ORDER BY id",
    );
    let got: Vec<i64> = range
        .iter()
        .map(|r| match r[0] {
            SqlValue::Int(v) => v,
            _ => panic!("not int"),
        })
        .collect();
    assert_eq!(got, vec![-2, 0]);

    let range2 = sql_rows(
        &mut db,
        "SELECT id FROM neg WHERE id > -10 AND id <= 0 ORDER BY id",
    );
    let got: Vec<i64> = range2
        .iter()
        .map(|r| match r[0] {
            SqlValue::Int(v) => v,
            _ => panic!("not int"),
        })
        .collect();
    assert_eq!(got, vec![-2, 0]);

    let between = sql_rows(
        &mut db,
        "SELECT id FROM neg WHERE id BETWEEN -5 AND 0 ORDER BY id",
    );
    assert_eq!(between.len(), 2);

    assert_eq!(affected(&mut db, "UPDATE neg SET v = 'z' WHERE id < -5"), 1);
    let r = sql_rows(&mut db, "SELECT v FROM neg WHERE id = -10");
    assert_eq!(r, vec![vec![SqlValue::Text("z".into())]]);
    assert_eq!(affected(&mut db, "DELETE FROM neg WHERE id <= -2"), 2);
    let left = sql_rows(&mut db, "SELECT id FROM neg ORDER BY id");
    assert_eq!(left.len(), 2);

    db.flush().unwrap();
    drop(db);
    let mut db = Database::open(&path).unwrap();
    let left = sql_rows(&mut db, "SELECT id FROM neg ORDER BY id");
    assert_eq!(left.len(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn legacy_schema_decodes_as_legacy_key_encoding() {
    let s = TableSchema::simple("legacy");
    let mut enc = s.encode().unwrap();
    assert_eq!(enc[0], 3);
    enc[0] = 2;
    enc.pop();
    let decoded = TableSchema::decode(&enc).unwrap();
    assert_eq!(decoded.key_encoding, KeyEncoding::LegacyBigEndian);
    assert_eq!(decoded.name, "legacy");
}

#[test]
fn like_handles_large_inputs_and_edge_patterns() {
    let dir = temp_test_dir("hardening_like");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    affected(&mut db, "CREATE TABLE l (id INT PRIMARY KEY, s TEXT)");
    let long = "a".repeat(4000);
    let ins = format!("INSERT INTO l (id, s) VALUES (1, '{long}')");
    affected(&mut db, &ins);
    let long_pattern = format!("{}b", "a%".repeat(200));
    let q = format!("SELECT COUNT(*) FROM l WHERE s LIKE '{long_pattern}'");
    let r = sql_rows(&mut db, &q);
    assert_eq!(r, vec![vec![SqlValue::Int(0)]]);
    let q = format!("SELECT COUNT(*) FROM l WHERE s LIKE '{}'", "a%".repeat(200));
    let r = sql_rows(&mut db, &q);
    assert_eq!(r, vec![vec![SqlValue::Int(1)]]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn automatic_log_retention_stays_bounded_without_losing_data() {
    let dir = temp_test_dir("hardening_log_retention");
    let path = dir.join("db.yb");
    let opts = Options {
        auto_flush_entries: 0,
        log_retention_bytes: 1,
        ..Options::default()
    };
    {
        let mut db = Database::open_with(
            &path,
            Box::new(StdFs::new()),
            Box::new(LogicalClock::new(10_000)),
            opts,
        )
        .unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        for round in 0..4 {
            for i in 0..5 {
                let k = format!("r{round}-{i}");
                db.put("t", k.as_bytes(), "cf_default", b"c", b"v").unwrap();
            }
            db.flush().unwrap();
            assert!(db.log_segments().unwrap().len() <= 2);
        }
    }
    let db = Database::open(&path).unwrap();
    for round in 0..4 {
        for i in 0..5 {
            let k = format!("r{round}-{i}");
            assert_eq!(
                db.get("t", k.as_bytes(), "cf_default", b"c").unwrap(),
                Some(b"v".to_vec())
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tiered_auto_compaction_preserves_current_snapshot_and_reopen_state() {
    let dir = temp_test_dir("hardening_tiered");
    let path = dir.join("db.yb");
    let opts = Options {
        auto_flush_entries: 4,
        compaction_fanout: 3,
        ..Options::default()
    };
    let mut snap_seq = None;
    let mut snap_expected: BTreeMap<Vec<u8>, Option<Vec<u8>>> = BTreeMap::new();
    {
        let mut db = Database::open_with(
            &path,
            Box::new(StdFs::new()),
            Box::new(LogicalClock::new(5_000)),
            opts,
        )
        .unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        let mut expected: BTreeMap<Vec<u8>, Option<Vec<u8>>> = BTreeMap::new();
        for round in 0..12usize {
            db.put(
                "t",
                b"hot",
                "cf_default",
                b"c",
                format!("v{round}").as_bytes(),
            )
            .unwrap();
            expected.insert(b"hot".to_vec(), Some(format!("v{round}").into_bytes()));
            db.put(
                "t",
                format!("k{round}").as_bytes(),
                "cf_default",
                b"c",
                b"x",
            )
            .unwrap();
            expected.insert(format!("k{round}").into_bytes(), Some(b"x".to_vec()));
            if round % 2 == 0 {
                db.put("t", b"del", "cf_default", b"c", b"yes").unwrap();
                expected.insert(b"del".to_vec(), Some(b"yes".to_vec()));
            } else {
                db.delete("t", b"del", "cf_default", b"c").unwrap();
                expected.insert(b"del".to_vec(), None);
            }
            db.put(
                "t",
                b"hot",
                "cf_default",
                b"c",
                format!("w{round}").as_bytes(),
            )
            .unwrap();
            expected.insert(b"hot".to_vec(), Some(format!("w{round}").into_bytes()));
            if round == 2 {
                let seq = db.create_snapshot("snap").unwrap();
                snap_seq = Some(seq);
                snap_expected = expected.clone();
            }
            for (k, v) in &expected {
                assert_eq!(
                    db.get("t", k, "cf_default", b"c").unwrap(),
                    *v,
                    "round={round} key={:?}",
                    String::from_utf8_lossy(k)
                );
            }
        }
        assert!(db.stats().unwrap().sst_files <= 8);
        let seq = snap_seq.unwrap();
        for (k, v) in &snap_expected {
            assert_eq!(
                db.get_as_known("t", k, "cf_default", b"c", None, seq)
                    .unwrap(),
                *v,
                "snapshot key={:?}",
                String::from_utf8_lossy(k)
            );
        }
        // Explicit full compaction folds all levels and still pins the snapshot
        // version and the top-N current versions.
        db.compact().unwrap();
        assert_eq!(db.stats().unwrap().sst_files, 1);
        for (k, v) in &snap_expected {
            assert_eq!(
                db.get_as_known("t", k, "cf_default", b"c", None, seq)
                    .unwrap(),
                *v
            );
        }
        assert_eq!(
            db.get("t", b"hot", "cf_default", b"c").unwrap(),
            Some(b"w11".to_vec())
        );
        // Top `versions` (3) plus the pinned snapshot version (w2).
        let hist = db.history("t", b"hot", "cf_default", b"c", None).unwrap();
        assert!(hist.len() <= 4, "history={hist:?}");
        assert!(
            hist.iter()
                .any(|v| v.value.as_deref() == Some(b"w2".as_slice()))
        );
        db.verify_integrity().unwrap();
    }
    let db = Database::open(&path).unwrap();
    let seq = db.snapshot_seq("snap").unwrap();
    assert_eq!(seq, snap_seq.unwrap());
    for (k, v) in &snap_expected {
        assert_eq!(
            db.get_as_known("t", k, "cf_default", b"c", None, seq)
                .unwrap(),
            *v
        );
    }
    assert_eq!(
        db.get("t", b"hot", "cf_default", b"c").unwrap(),
        Some(b"w11".to_vec())
    );
    assert_eq!(db.get("t", b"del", "cf_default", b"c").unwrap(), None);
    assert_eq!(
        db.get("t", b"k7", "cf_default", b"c").unwrap(),
        Some(b"x".to_vec())
    );
    db.verify_integrity().unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_snapshot_stays_consistent_across_concurrent_writes_compaction_and_gc() {
    use std::sync::{Arc, RwLock};
    use ysdb::core::db::ReadSnapshot;

    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ReadSnapshot>();

    let dir = temp_test_dir("hardening_read_snapshot");
    let path = dir.join("db.yb");
    let db = Arc::new(RwLock::new(Database::open(&path).unwrap()));
    let snap = {
        let mut guard = db.write().unwrap();
        guard.create_table(TableSchema::simple("t")).unwrap();
        guard.put("t", b"hot", "cf_default", b"v", b"v0").unwrap();
        guard
            .put("t", b"stable", "cf_default", b"v", b"old")
            .unwrap();
        guard
            .put("t", b"unflushed", "cf_default", b"v", b"u1")
            .unwrap();
        guard.flush().unwrap();
        // This write stays in the MemTable when the snapshot is taken.
        guard
            .put("t", b"hot", "cf_default", b"v", b"v1-mem")
            .unwrap();
        let snap = guard.read_snapshot();
        assert_eq!(snap.seq(), guard.applied_seq());
        snap
    };
    assert_eq!(
        snap.get("t", b"hot", "cf_default", b"v").unwrap(),
        Some(b"v1-mem".to_vec())
    );
    assert_eq!(
        snap.get("t", b"stable", "cf_default", b"v").unwrap(),
        Some(b"old".to_vec())
    );
    assert_eq!(
        snap.get("t", b"unflushed", "cf_default", b"v").unwrap(),
        Some(b"u1".to_vec())
    );
    assert_eq!(snap.get_kv("t", b"stable").unwrap(), Some(b"old".to_vec()));
    assert_eq!(snap.scan_kv("t", b"").unwrap().len(), 3);
    assert_eq!(
        snap.scan("t", b"", Some("cf_default"), None).unwrap().len(),
        3
    );
    assert_eq!(
        snap.history("t", b"hot", "cf_default", b"v").unwrap().len(),
        2
    );
    assert_eq!(
        snap.get_at("t", b"hot", "cf_default", b"v", snap.now_micros())
            .unwrap(),
        Some(b"v1-mem".to_vec())
    );
    assert!(snap.search_vectors("t", &[1.0], 1).unwrap().is_empty());

    let writer_db = db.clone();
    let writer = std::thread::spawn(move || {
        for round in 0..18usize {
            {
                let mut guard = writer_db.write().unwrap();
                guard
                    .put(
                        "t",
                        b"hot",
                        "cf_default",
                        b"v",
                        format!("r{round}").as_bytes(),
                    )
                    .unwrap();
                if round % 3 == 0 {
                    guard
                        .put(
                            "t",
                            format!("extra{round}").as_bytes(),
                            "cf_default",
                            b"v",
                            b"x",
                        )
                        .unwrap();
                    guard.delete("t", b"stable", "cf_default", b"v").unwrap();
                }
                if round % 2 == 0 {
                    guard.flush().unwrap();
                }
                if round % 5 == 0 {
                    guard.compact().unwrap();
                }
                guard.garbage_collect().unwrap();
                if round % 4 == 0 {
                    let _ = guard.prune_logs_before(u64::MAX);
                }
            }
            std::thread::yield_now();
        }
    });
    let mut observed = 0usize;
    while !writer.is_finished() {
        assert_eq!(
            snap.get("t", b"hot", "cf_default", b"v").unwrap(),
            Some(b"v1-mem".to_vec())
        );
        assert_eq!(
            snap.get("t", b"stable", "cf_default", b"v").unwrap(),
            Some(b"old".to_vec())
        );
        assert_eq!(
            snap.get("t", b"unflushed", "cf_default", b"v").unwrap(),
            Some(b"u1".to_vec())
        );
        assert_eq!(snap.scan_kv("t", b"").unwrap().len(), 3);
        observed += 1;
    }
    writer.join().unwrap();
    // Force additional manifest generations so two-generation GC can reclaim
    // SST files that the snapshot still holds open.
    {
        let mut guard = db.write().unwrap();
        for _ in 0..3 {
            guard.flush().unwrap();
            guard.compact().unwrap();
            guard.garbage_collect().unwrap();
        }
        assert_eq!(
            guard.get("t", b"hot", "cf_default", b"v").unwrap(),
            Some(b"r17".to_vec())
        );
        assert_eq!(guard.get("t", b"stable", "cf_default", b"v").unwrap(), None);
    }
    for (k, v) in [
        (&b"hot"[..], &b"v1-mem"[..]),
        (&b"stable"[..], &b"old"[..]),
        (&b"unflushed"[..], &b"u1"[..]),
    ] {
        assert_eq!(
            snap.get("t", k, "cf_default", b"v").unwrap(),
            Some(v.to_vec())
        );
    }
    assert_eq!(snap.scan_kv("t", b"").unwrap().len(), 3);
    assert_eq!(
        snap.history("t", b"hot", "cf_default", b"v").unwrap().len(),
        2
    );
    assert!(observed > 0);
    drop(snap);
    let guard = db.read().unwrap();
    guard.verify_integrity().unwrap();
    drop(guard);
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sql_transaction_commit_rollback_indexes_and_ddl_guards() {
    let dir = temp_test_dir("hardening_tx");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    affected(&mut db, "CREATE TABLE t (id INT PRIMARY KEY, v TEXT)");
    affected(&mut db, "INSERT INTO t VALUES (1, 'base')");
    affected(&mut db, "CREATE INDEX idx ON t(v)");
    let base_seq = db.applied_seq();
    let base_log_len = fs::metadata(db.log_path()).unwrap().len();

    affected(&mut db, "BEGIN");
    assert!(db.in_transaction());
    affected(&mut db, "INSERT INTO t VALUES (2, 'two')");
    affected(&mut db, "UPDATE t SET v = 'updated' WHERE id = 1");
    affected(&mut db, "DELETE FROM t WHERE id = 2");
    affected(&mut db, "INSERT INTO t VALUES (3, 'three')");
    // Reads inside the transaction see staged writes and index changes.
    let r = sql_rows(&mut db, "SELECT id, v FROM t ORDER BY id");
    assert_eq!(r.len(), 2);
    assert_eq!(r[0][1], SqlValue::Text("updated".into()));
    // The WAL has not advanced while the transaction is open.
    assert_eq!(fs::metadata(db.log_path()).unwrap().len(), base_log_len);
    // DDL and maintenance operations are rejected without ending the tx.
    let err = execute(&mut db, "CREATE TABLE nope (id INT PRIMARY KEY)").unwrap_err();
    assert_eq!(err.read_code(), ErrCode::SqlSemantic);
    assert_eq!(db.flush().unwrap_err().read_code(), ErrCode::Busy);
    assert_eq!(db.compact().unwrap_err().read_code(), ErrCode::Busy);
    assert!(db.in_transaction());
    affected(&mut db, "ROLLBACK");
    assert!(!db.in_transaction());
    assert_eq!(db.applied_seq(), base_seq);
    assert_eq!(fs::metadata(db.log_path()).unwrap().len(), base_log_len);
    let rows = sql_rows(&mut db, "SELECT id, v FROM t ORDER BY id");
    assert_eq!(
        rows,
        vec![vec![SqlValue::Int(1), SqlValue::Text("base".into())]]
    );
    assert_eq!(db.lookup_index("t", "idx", b"base"), vec![int_pk(1)]);
    assert!(db.lookup_index("t", "idx", b"two").is_empty());
    assert!(db.lookup_index("t", "idx", b"updated").is_empty());

    // Commit stages all DML as one WAL batch and survives reopen.
    affected(&mut db, "BEGIN TRANSACTION");
    affected(&mut db, "INSERT INTO t VALUES (4, 'four')");
    affected(&mut db, "UPDATE t SET v = 'final' WHERE id = 1");
    affected(&mut db, "DELETE FROM t WHERE id = 4");
    affected(&mut db, "INSERT INTO t VALUES (5, 'five')");
    affected(&mut db, "COMMIT TRANSACTION");
    assert!(!db.in_transaction());
    assert!(fs::metadata(db.log_path()).unwrap().len() > base_log_len);
    let changes = db.log_changes_since(base_seq).unwrap();
    let seqs: Vec<u64> = changes.iter().map(|c| c.seq).collect();
    // 2 columns inserted + 1 update + 2 deleted columns + 2 columns inserted.
    assert_eq!(seqs, (base_seq + 1..=base_seq + 7).collect::<Vec<u64>>());
    let rows = sql_rows(&mut db, "SELECT id, v FROM t ORDER BY id");
    assert_eq!(
        rows,
        vec![
            vec![SqlValue::Int(1), SqlValue::Text("final".into())],
            vec![SqlValue::Int(5), SqlValue::Text("five".into())]
        ]
    );
    assert!(db.lookup_index("t", "idx", b"base").is_empty());
    assert_eq!(db.lookup_index("t", "idx", b"final"), vec![int_pk(1)]);
    assert_eq!(db.lookup_index("t", "idx", b"five"), vec![int_pk(5)]);

    assert_eq!(
        execute(&mut db, "COMMIT").unwrap_err().read_code(),
        ErrCode::SqlSemantic
    );
    assert_eq!(
        execute(&mut db, "ROLLBACK").unwrap_err().read_code(),
        ErrCode::SqlSemantic
    );
    affected(&mut db, "BEGIN");
    assert_eq!(
        execute(&mut db, "BEGIN").unwrap_err().read_code(),
        ErrCode::SqlSemantic
    );
    affected(&mut db, "ROLLBACK");
    drop(db);

    let mut db = Database::open(&path).unwrap();
    let rows = sql_rows(&mut db, "SELECT id, v FROM t ORDER BY id");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][1], SqlValue::Text("final".into()));
    assert_eq!(rows[1][1], SqlValue::Text("five".into()));
    db.verify_integrity().unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn transaction_drop_before_commit_leaves_no_wal_trace() {
    let dir = temp_test_dir("hardening_tx_crash");
    let path = dir.join("db.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"committed", "cf_default", b"v", b"yes")
            .unwrap();
        db.flush().unwrap();
        let log_before = db.log_path();
        let before = fs::read(&log_before).unwrap();
        db.begin_transaction().unwrap();
        db.put("t", b"uncommitted1", "cf_default", b"v", b"no")
            .unwrap();
        db.put("t", b"committed", "cf_default", b"v", b"changed")
            .unwrap();
        assert_eq!(
            db.get("t", b"committed", "cf_default", b"v").unwrap(),
            Some(b"changed".to_vec())
        );
        assert_eq!(fs::read(&log_before).unwrap(), before);
        // Dropping the Database without commit simulates a crash before the
        // commit record is written: only the in-memory copy had staged data.
    }
    let mut db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"committed", "cf_default", b"v").unwrap(),
        Some(b"yes".to_vec())
    );
    assert_eq!(
        db.get("t", b"uncommitted1", "cf_default", b"v").unwrap(),
        None
    );
    // A new transaction after reopening commits normally.
    db.begin_transaction().unwrap();
    db.put("t", b"after", "cf_default", b"v", b"ok").unwrap();
    db.commit_transaction().unwrap();
    drop(db);
    let db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"after", "cf_default", b"v").unwrap(),
        Some(b"ok".to_vec())
    );
    assert_eq!(
        db.get("t", b"committed", "cf_default", b"v").unwrap(),
        Some(b"yes".to_vec())
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_transaction_commit_restores_memory_and_wal_length() {
    let dir = temp_test_dir("hardening_tx_fault");
    let path = dir.join("db.yb");
    // FaultFs write count: main header=1, initial manifest=2, create_table=3,
    // initial put=4, failed transaction commit=5, later commit=6.
    let plan = FaultPlan {
        fail_write_at: Some(5),
        ..FaultPlan::default()
    };
    let mut db = Database::open_with(
        &path,
        Box::new(FaultFs::new(plan)),
        Box::new(LogicalClock::new(1_000)),
        Options::default(),
    )
    .unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    db.put("t", b"k", "cf_default", b"v", b"old").unwrap();
    let seq = db.applied_seq();
    let log_len = fs::metadata(db.log_path()).unwrap().len();
    db.begin_transaction().unwrap();
    db.put("t", b"k", "cf_default", b"v", b"tx").unwrap();
    db.put("t", b"new", "cf_default", b"v", b"tx").unwrap();
    let err = db.commit_transaction().unwrap_err();
    assert_eq!(err.read_code(), ErrCode::Io);
    assert!(!db.in_transaction());
    assert_eq!(db.applied_seq(), seq);
    assert_eq!(
        db.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"old".to_vec())
    );
    assert_eq!(db.get("t", b"new", "cf_default", b"v").unwrap(), None);
    assert_eq!(fs::metadata(db.log_path()).unwrap().len(), log_len);
    // The fault was consumed; a fresh transaction commits cleanly at the same
    // sequence range.
    db.begin_transaction().unwrap();
    db.put("t", b"k", "cf_default", b"v", b"ok").unwrap();
    db.commit_transaction().unwrap();
    assert_eq!(db.applied_seq(), seq + 1);
    assert_eq!(
        db.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"ok".to_vec())
    );
    drop(db);
    let db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"ok".to_vec())
    );
    assert_eq!(db.get("t", b"new", "cf_default", b"v").unwrap(), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn raii_transaction_guard_rolls_back_on_drop_and_commits_explicitly() {
    let dir = temp_test_dir("hardening_tx_guard");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    {
        let mut tx = db.transaction().unwrap();
        tx.put("t", b"k", "cf_default", b"v", b"dropped").unwrap();
        assert_eq!(
            tx.get("t", b"k", "cf_default", b"v").unwrap(),
            Some(b"dropped".to_vec())
        );
    }
    assert!(!db.in_transaction());
    assert_eq!(db.get("t", b"k", "cf_default", b"v").unwrap(), None);
    {
        let mut tx = db.transaction().unwrap();
        tx.put("t", b"k", "cf_default", b"v", b"committed").unwrap();
        tx.commit().unwrap();
    }
    assert!(!db.in_transaction());
    assert_eq!(
        db.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"committed".to_vec())
    );
    drop(db);
    let db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"committed".to_vec())
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn open_rejects_missing_manifest_and_incomplete_backup_markers_without_gc() {
    let dir = temp_test_dir("hardening_backup");
    let path = dir.join("db.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        for i in 0..5 {
            db.put("t", format!("k{i}").as_bytes(), "cf_default", b"v", b"data")
                .unwrap();
        }
        db.flush().unwrap();
    }
    let manifest = dir.join("db.yb.manifest");
    assert!(manifest.exists());
    let ssts_before = sst_files(&dir, "db.yb");
    assert!(!ssts_before.is_empty());
    fs::remove_file(&manifest).unwrap();
    let err = Database::open(&path).err().unwrap();
    assert_eq!(err.read_code(), ErrCode::Corrupt);
    assert!(
        sst_files(&dir, "db.yb")
            .iter()
            .all(|p| p.exists() && ssts_before.contains(p)),
        "open failure must not run GC and delete SSTs"
    );
    // Restore a valid database for backup tests.
    let path2 = dir.join("src.yb");
    {
        let mut db = Database::open(&path2).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        for i in 0..5 {
            db.put("t", format!("k{i}").as_bytes(), "cf_default", b"v", b"data")
                .unwrap();
        }
        db.flush().unwrap();
    }
    // Missing main file with a manifest must be Corrupt, not create an empty DB.
    let bad_main = dir.join("badmain.yb");
    fs::copy(&path2, &bad_main).unwrap();
    let main_dup = dir.join("src.yb.manifest");
    fs::copy(&main_dup, dir.join("badmain.yb.manifest")).unwrap();
    fs::remove_file(&bad_main).unwrap();
    assert_eq!(
        Database::open(&bad_main).err().unwrap().read_code(),
        ErrCode::Corrupt
    );

    // Successful backup: marker is removed, manifest is last, and the copy
    // opens with all data and passes integrity verification.
    let backup = dir.join("copy.yb");
    {
        let db = Database::open(&path2).unwrap();
        db.backup_to(&backup).unwrap();
    }
    let marker = dir.join("copy.yb.backup.incomplete");
    assert!(!marker.exists());
    assert!(backup.exists());
    assert!(dir.join("copy.yb.manifest").exists());
    {
        let db = Database::open(&backup).unwrap();
        for i in 0..5 {
            assert_eq!(
                db.get("t", format!("k{i}").as_bytes(), "cf_default", b"v")
                    .unwrap(),
                Some(b"data".to_vec())
            );
        }
        db.verify_integrity().unwrap();
    }
    // A leftover backup marker makes open fail as Corrupt rather than exposing
    // a partial backup.
    fs::write(&marker, b"partial").unwrap();
    assert_eq!(
        Database::open(&backup).err().unwrap().read_code(),
        ErrCode::Corrupt
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sql_alter_table_add_drop_columns_evolves_schema_and_persists() {
    let dir = temp_test_dir("hardening_alter");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    affected(&mut db, "CREATE TABLE t (id INT PRIMARY KEY, v TEXT)");
    affected(&mut db, "INSERT INTO t VALUES (1, 'a')");
    affected(&mut db, "ALTER TABLE t ADD COLUMN score FLOAT FAMILY cf_m");
    affected(&mut db, "ALTER TABLE t ADD COLUMN note TEXT");
    let rows = sql_rows(&mut db, "SELECT id, v, score, note FROM t ORDER BY id");
    assert_eq!(
        rows,
        vec![vec![
            SqlValue::Int(1),
            SqlValue::Text("a".into()),
            SqlValue::Null,
            SqlValue::Null
        ]]
    );
    affected(
        &mut db,
        "INSERT INTO t (id, v, score, note) VALUES (2, 'b', 1.5, 'hi')",
    );
    affected(&mut db, "UPDATE t SET score = 2.5 WHERE id = 1");
    let rows = sql_rows(&mut db, "SELECT id, score, note FROM t ORDER BY id");
    assert_eq!(
        rows,
        vec![
            vec![SqlValue::Int(1), SqlValue::Float(2.5), SqlValue::Null],
            vec![
                SqlValue::Int(2),
                SqlValue::Float(1.5),
                SqlValue::Text("hi".into())
            ]
        ]
    );
    assert_eq!(
        execute(&mut db, "ALTER TABLE t ADD COLUMN score TEXT")
            .unwrap_err()
            .read_code(),
        ErrCode::Exists
    );
    assert_eq!(
        execute(&mut db, "ALTER TABLE t DROP COLUMN id")
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    affected(&mut db, "CREATE INDEX idx_score ON t(score)");
    assert_eq!(
        execute(&mut db, "ALTER TABLE t DROP COLUMN score")
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    affected(&mut db, "DROP INDEX idx_score ON t");
    affected(&mut db, "ALTER TABLE t DROP COLUMN note");
    assert_eq!(
        execute(&mut db, "ALTER TABLE t DROP COLUMN missing")
            .unwrap_err()
            .read_code(),
        ErrCode::NotFound
    );
    let rows = sql_rows(&mut db, "SELECT id, v, score FROM t ORDER BY id");
    assert_eq!(rows.len(), 2);
    assert!(
        sql_rows(&mut db, "SELECT * FROM t")
            .iter()
            .all(|r| r.len() == 3)
    );
    affected(&mut db, "INSERT INTO t (id, v) VALUES (3, 'c')");
    db.flush().unwrap();
    drop(db);

    let mut db = Database::open(&path).unwrap();
    let rows = sql_rows(&mut db, "SELECT id, v, score FROM t ORDER BY id");
    assert_eq!(rows.len(), 3);
    assert_eq!(
        execute(&mut db, "SELECT note FROM t")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic,
        "dropped column should no longer be queryable"
    );
    db.verify_integrity().unwrap();
    // ALTER TABLE is DDL and is rejected inside a transaction.
    affected(&mut db, "BEGIN");
    assert_eq!(
        execute(&mut db, "ALTER TABLE t ADD COLUMN nope INT")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic
    );
    affected(&mut db, "ROLLBACK");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn background_compaction_installs_with_concurrent_flushes_and_drop_cleanup() {
    let dir = temp_test_dir("hardening_bg_compact");
    let path = dir.join("db.yb");
    let opts = Options {
        auto_flush_entries: 0,
        compaction_fanout: 2,
        ..Options::default()
    };
    {
        let mut db = Database::open_with(
            &path,
            Box::new(StdFs::new()),
            Box::new(LogicalClock::new(10_000)),
            opts.clone(),
        )
        .unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        for round in 0..8usize {
            for i in 0..60 {
                let k = format!("k{i:03}");
                db.put(
                    "t",
                    k.as_bytes(),
                    "cf_default",
                    b"v",
                    format!("r{round}").as_bytes(),
                )
                .unwrap();
            }
            db.put(
                "t",
                format!("round{round}").as_bytes(),
                "cf_default",
                b"v",
                b"x",
            )
            .unwrap();
            db.flush().unwrap();
            if round == 1 {
                assert!(db.background_compaction_active());
                // A flush while the worker may still be preparing must not
                // corrupt handle/manifest bookkeeping.
                db.put("t", b"during-bg", "cf_default", b"v", b"yes")
                    .unwrap();
                db.flush().unwrap();
            }
        }
        db.wait_background_compaction().unwrap();
        assert!(!db.background_compaction_active());
        for i in 0..60 {
            assert_eq!(
                db.get("t", format!("k{i:03}").as_bytes(), "cf_default", b"v")
                    .unwrap(),
                Some(b"r7".to_vec())
            );
        }
        assert_eq!(
            db.get("t", b"during-bg", "cf_default", b"v").unwrap(),
            Some(b"yes".to_vec())
        );
        db.verify_integrity().unwrap();
        // Trigger another background job and drop immediately: Drop joins the
        // worker and removes its temporary output.
        for i in 0..60 {
            db.put("t", format!("z{i:03}").as_bytes(), "cf_default", b"v", b"z")
                .unwrap();
        }
        db.flush().unwrap();
        db.wait_background_compaction().unwrap();
        for i in 0..60 {
            db.put("t", format!("y{i:03}").as_bytes(), "cf_default", b"v", b"y")
                .unwrap();
        }
        db.flush().unwrap();
        db.put("t", b"last", "cf_default", b"v", b"ok").unwrap();
        db.flush().unwrap();
        // Deliberately leave any pending background job to Drop.
    }
    let bg_files: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".bg"))
        .collect();
    assert!(bg_files.is_empty(), "stale bg files: {bg_files:?}");
    let db = Database::open(&path).unwrap();
    for i in 0..60 {
        assert_eq!(
            db.get("t", format!("k{i:03}").as_bytes(), "cf_default", b"v")
                .unwrap(),
            Some(b"r7".to_vec())
        );
        assert_eq!(
            db.get("t", format!("y{i:03}").as_bytes(), "cf_default", b"v")
                .unwrap(),
            Some(b"y".to_vec())
        );
    }
    assert_eq!(
        db.get("t", b"last", "cf_default", b"v").unwrap(),
        Some(b"ok".to_vec())
    );
    db.verify_integrity().unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_only_open_shares_lock_allows_reads_and_rejects_mutations() {
    let dir = temp_test_dir("hardening_read_only");
    let path = dir.join("db.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"k", "cf_default", b"v", b"value").unwrap();
        db.flush().unwrap();
        db.create_snapshot("s").unwrap();
    }
    let ro_opts = || Options {
        read_only: true,
        create_if_missing: false,
        ..Options::default()
    };
    let mut ro1 = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        ro_opts(),
    )
    .unwrap();
    let ro2 = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        ro_opts(),
    )
    .unwrap();
    assert_eq!(
        ro1.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"value".to_vec())
    );
    assert_eq!(ro2.scan_kv("t", b"").unwrap().len(), 1);
    // Writer is excluded while shared read-only handles are open.
    assert_eq!(
        Database::open(&path).err().unwrap().read_code(),
        ErrCode::Busy
    );
    // Mutations are rejected with ReadOnly.
    assert_eq!(
        ro1.put("t", b"x", "cf_default", b"v", b"y")
            .unwrap_err()
            .read_code(),
        ErrCode::ReadOnly
    );
    assert_eq!(ro1.flush().unwrap_err().read_code(), ErrCode::ReadOnly);
    assert_eq!(ro1.compact().unwrap_err().read_code(), ErrCode::ReadOnly);
    assert_eq!(
        ro1.create_snapshot("s2").unwrap_err().read_code(),
        ErrCode::ReadOnly
    );
    assert_eq!(
        ro1.create_table(TableSchema::simple("u"))
            .unwrap_err()
            .read_code(),
        ErrCode::ReadOnly
    );
    assert_eq!(
        ro1.garbage_collect().unwrap_err().read_code(),
        ErrCode::ReadOnly
    );
    assert_eq!(
        ro1.alter_add_column(
            "t",
            ysdb::core::catalog::ColumnDef {
                name: "c".into(),
                col_type: ysdb::core::catalog::ColumnType::Int,
                family: "cf_default".into(),
            },
        )
        .unwrap_err()
        .read_code(),
        ErrCode::ReadOnly
    );
    ro1.begin_transaction().unwrap();
    assert_eq!(
        ro1.put("t", b"tx", "cf_default", b"v", b"no")
            .unwrap_err()
            .read_code(),
        ErrCode::ReadOnly
    );
    ro1.rollback_transaction().unwrap();
    let backup = dir.join("copy.yb");
    ro1.backup_to(&backup).unwrap();
    drop(ro1);
    drop(ro2);
    {
        let db = Database::open(&backup).unwrap();
        assert_eq!(
            db.get("t", b"k", "cf_default", b"v").unwrap(),
            Some(b"value".to_vec())
        );
        db.verify_integrity().unwrap();
    }
    // Read-only open of a lock-file-less backup works without creating a lock.
    let backup_lock = dir.join("copy.yb.lock");
    assert!(backup_lock.exists());
    fs::remove_file(&backup_lock).unwrap();
    {
        let db = Database::open_with(
            &backup,
            Box::new(StdFs::new()),
            Box::new(LogicalClock::new(1_000)),
            ro_opts(),
        )
        .unwrap();
        assert_eq!(
            db.get("t", b"k", "cf_default", b"v").unwrap(),
            Some(b"value".to_vec())
        );
    }
    assert!(!backup_lock.exists());
    // Reopen writable after read-only handles are gone.
    let mut db = Database::open(&path).unwrap();
    db.put("t", b"after", "cf_default", b"v", b"ok").unwrap();
    drop(db);
    // Read-only open of a missing path does not create it.
    let missing = dir.join("missing.yb");
    let err = Database::open_with(
        &missing,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        Options {
            read_only: true,
            create_if_missing: true,
            ..Options::default()
        },
    )
    .err()
    .unwrap();
    assert_eq!(err.read_code(), ErrCode::NotFound);
    assert!(!missing.exists());
    assert!(!dir.join("missing.yb.lock").exists());

    // Read-only open must not truncate a torn WAL tail; read-write open does.
    let torn = dir.join("torn.yb");
    let log_path = {
        let mut db = Database::open(&torn).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"k", "cf_default", b"v", b"kept").unwrap();
        db.flush().unwrap();
        db.log_path()
    };
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&log_path)
            .unwrap();
        f.write_all(&[0, 1, 2, 3]).unwrap();
    }
    let torn_len = fs::metadata(&log_path).unwrap().len();
    let ro = Database::open_with(
        &torn,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        Options {
            read_only: true,
            create_if_missing: false,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(
        ro.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"kept".to_vec())
    );
    drop(ro);
    assert_eq!(fs::metadata(&log_path).unwrap().len(), torn_len);
    let rw = Database::open(&torn).unwrap();
    assert_eq!(
        rw.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"kept".to_vec())
    );
    drop(rw);
    assert!(fs::metadata(&log_path).unwrap().len() < torn_len);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn covered_log_segment_meta_enables_skip_with_safe_fallback() {
    let dir = temp_test_dir("hardening_log_meta");
    let path = dir.join("db.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"a", "cf_default", b"v", b"1").unwrap();
        db.flush().unwrap();
        db.put("t", b"b", "cf_default", b"v", b"2").unwrap();
        db.flush().unwrap();
        assert_eq!(
            db.get("t", b"a", "cf_default", b"v").unwrap(),
            Some(b"1".to_vec())
        );
    }
    let base_log = dir.join("db.yb.log");
    let meta = dir.join("db.yb.log.meta");
    assert!(base_log.exists());
    assert!(meta.exists());
    let original_log = fs::read(&base_log).unwrap();
    // A covered non-active segment with a valid sidecar meta is skipped on
    // open, so corrupting its bytes does not block opening or reads.
    let mut corrupt = original_log.clone();
    corrupt[0] = 0x7f;
    fs::write(&base_log, &corrupt).unwrap();
    {
        let db = Database::open(&path).unwrap();
        assert_eq!(
            db.get("t", b"a", "cf_default", b"v").unwrap(),
            Some(b"1".to_vec())
        );
        assert_eq!(
            db.get("t", b"b", "cf_default", b"v").unwrap(),
            Some(b"2".to_vec())
        );
        // verify_integrity still performs strict full log replay.
        assert_eq!(
            db.verify_integrity().err().unwrap().read_code(),
            ErrCode::Corrupt
        );
    }
    // With an invalid meta the open falls back to full replay and reports the
    // corruption instead of silently skipping.
    fs::write(&base_log, &corrupt).unwrap();
    fs::write(&meta, b"bad").unwrap();
    assert_eq!(
        Database::open(&path).err().unwrap().read_code(),
        ErrCode::Corrupt
    );
    // Valid log + missing meta also falls back to full replay and opens.
    fs::write(&base_log, &original_log).unwrap();
    fs::remove_file(&meta).unwrap();
    let mut db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"a", "cf_default", b"v").unwrap(),
        Some(b"1".to_vec())
    );
    db.verify_integrity().unwrap();
    // Flush writes a fresh sidecar for the now-inactive segment again.
    db.put("t", b"c", "cf_default", b"v", b"3").unwrap();
    db.flush().unwrap();
    drop(db);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sql_savepoints_restore_state_indexes_and_release_correctly() {
    let dir = temp_test_dir("hardening_savepoint");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    affected(&mut db, "CREATE TABLE t (id INT PRIMARY KEY, v TEXT)");
    affected(&mut db, "CREATE INDEX idx ON t(v)");
    let base_seq = db.applied_seq();
    assert_eq!(
        execute(&mut db, "SAVEPOINT nope").unwrap_err().read_code(),
        ErrCode::SqlSemantic
    );
    affected(&mut db, "BEGIN");
    affected(&mut db, "INSERT INTO t VALUES (1, 'one')");
    affected(&mut db, "SAVEPOINT s1");
    assert_eq!(
        execute(&mut db, "SAVEPOINT s1").unwrap_err().read_code(),
        ErrCode::Exists
    );
    affected(&mut db, "INSERT INTO t VALUES (2, 'two')");
    affected(&mut db, "SAVEPOINT s2");
    affected(&mut db, "INSERT INTO t VALUES (3, 'three')");
    assert_eq!(sql_rows(&mut db, "SELECT id FROM t ORDER BY id").len(), 3);
    assert_eq!(db.lookup_index("t", "idx", b"three"), vec![int_pk(3)]);
    affected(&mut db, "ROLLBACK TO SAVEPOINT s2");
    let ids = sql_rows(&mut db, "SELECT id FROM t ORDER BY id");
    assert_eq!(ids, vec![vec![SqlValue::Int(1)], vec![SqlValue::Int(2)]]);
    assert!(db.lookup_index("t", "idx", b"three").is_empty());
    assert_eq!(db.lookup_index("t", "idx", b"two"), vec![int_pk(2)]);
    // s2 survives rollback to itself; RELEASE removes it and later savepoints.
    affected(&mut db, "RELEASE SAVEPOINT s2");
    affected(&mut db, "INSERT INTO t VALUES (4, 'four')");
    affected(&mut db, "ROLLBACK TO s1");
    let ids = sql_rows(&mut db, "SELECT id FROM t ORDER BY id");
    assert_eq!(ids, vec![vec![SqlValue::Int(1)]]);
    assert_eq!(db.lookup_index("t", "idx", b"one"), vec![int_pk(1)]);
    assert!(db.lookup_index("t", "idx", b"two").is_empty());
    assert!(db.lookup_index("t", "idx", b"four").is_empty());
    assert_eq!(
        execute(&mut db, "ROLLBACK TO s2").unwrap_err().read_code(),
        ErrCode::NotFound
    );
    // ROLLBACK TO keeps the named savepoint itself; RELEASE then removes it.
    affected(&mut db, "RELEASE s1");
    assert_eq!(
        execute(&mut db, "RELEASE s1").unwrap_err().read_code(),
        ErrCode::NotFound
    );
    affected(&mut db, "INSERT INTO t VALUES (5, 'five')");
    affected(&mut db, "COMMIT");
    let rows = sql_rows(&mut db, "SELECT id, v FROM t ORDER BY id");
    assert_eq!(
        rows,
        vec![
            vec![SqlValue::Int(1), SqlValue::Text("one".into())],
            vec![SqlValue::Int(5), SqlValue::Text("five".into())]
        ]
    );
    // Only the final committed transaction writes (1 and 5 -> 4 ops).
    let changes = db.log_changes_since(base_seq).unwrap();
    let seqs: Vec<u64> = changes.iter().map(|c| c.seq).collect();
    assert_eq!(seqs, (base_seq + 1..=base_seq + 4).collect::<Vec<u64>>());
    db.flush().unwrap();
    drop(db);
    let mut db = Database::open(&path).unwrap();
    assert_eq!(sql_rows(&mut db, "SELECT id FROM t ORDER BY id").len(), 2);
    db.verify_integrity().unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sql_inner_join_qualified_columns_filters_order_and_errors() {
    let dir = temp_test_dir("hardening_join");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    affected(
        &mut db,
        "CREATE TABLE users (id INT PRIMARY KEY, name TEXT, dept_id INT)",
    );
    affected(
        &mut db,
        "CREATE TABLE depts (id INT PRIMARY KEY, dname TEXT, budget FLOAT)",
    );
    affected(
        &mut db,
        "INSERT INTO users VALUES (1, 'alice', 10), (2, 'bob', 20), (3, 'cara', 30), (4, 'dan', 10)",
    );
    affected(
        &mut db,
        "INSERT INTO depts VALUES (10, 'eng', 100.0), (20, 'ops', 50.0), (40, 'empty', 1.0)",
    );
    let rows = sql_rows(
        &mut db,
        "SELECT users.name, depts.dname FROM users JOIN depts \
         ON users.dept_id = depts.id ORDER BY users.name",
    );
    assert_eq!(
        rows,
        vec![
            vec![SqlValue::Text("alice".into()), SqlValue::Text("eng".into())],
            vec![SqlValue::Text("bob".into()), SqlValue::Text("ops".into())],
            vec![SqlValue::Text("dan".into()), SqlValue::Text("eng".into())],
        ]
    );
    let left_rows = sql_rows(
        &mut db,
        "SELECT users.name, depts.dname FROM users LEFT JOIN depts \
         ON users.dept_id = depts.id ORDER BY users.name",
    );
    assert_eq!(
        left_rows,
        vec![
            vec![SqlValue::Text("alice".into()), SqlValue::Text("eng".into())],
            vec![SqlValue::Text("bob".into()), SqlValue::Text("ops".into())],
            vec![SqlValue::Text("cara".into()), SqlValue::Null],
            vec![SqlValue::Text("dan".into()), SqlValue::Text("eng".into())],
        ]
    );
    let right_rows = sql_rows(
        &mut db,
        "SELECT users.name, depts.dname FROM users RIGHT JOIN depts \
         ON users.dept_id = depts.id ORDER BY users.name, depts.dname",
    );
    assert_eq!(
        right_rows,
        vec![
            vec![SqlValue::Null, SqlValue::Text("empty".into())],
            vec![SqlValue::Text("alice".into()), SqlValue::Text("eng".into())],
            vec![SqlValue::Text("bob".into()), SqlValue::Text("ops".into())],
            vec![SqlValue::Text("dan".into()), SqlValue::Text("eng".into())],
        ]
    );
    let full_rows = sql_rows(
        &mut db,
        "SELECT users.name, depts.dname FROM users FULL OUTER JOIN depts \
         ON users.dept_id = depts.id ORDER BY users.name, depts.dname",
    );
    assert_eq!(
        full_rows,
        vec![
            vec![SqlValue::Null, SqlValue::Text("empty".into())],
            vec![SqlValue::Text("alice".into()), SqlValue::Text("eng".into())],
            vec![SqlValue::Text("bob".into()), SqlValue::Text("ops".into())],
            vec![SqlValue::Text("cara".into()), SqlValue::Null],
            vec![SqlValue::Text("dan".into()), SqlValue::Text("eng".into())],
        ]
    );
    let left_filtered = sql_rows(
        &mut db,
        "SELECT users.name FROM users LEFT OUTER JOIN depts \
         ON users.dept_id = depts.id WHERE depts.dname = 'eng' ORDER BY users.name",
    );
    assert_eq!(
        left_filtered,
        vec![
            vec![SqlValue::Text("alice".into())],
            vec![SqlValue::Text("dan".into())],
        ]
    );
    // Unqualified columns resolve when they are unique across both tables.
    let rows = sql_rows(
        &mut db,
        "SELECT name, dname FROM users INNER JOIN depts \
         ON users.dept_id = depts.id ORDER BY name DESC",
    );
    assert_eq!(
        rows[0],
        vec![SqlValue::Text("dan".into()), SqlValue::Text("eng".into())]
    );
    assert_eq!(rows.len(), 3);
    let rows = sql_rows(
        &mut db,
        "SELECT users.name FROM users INNER JOIN depts ON users.dept_id = depts.id \
         WHERE depts.dname = 'eng' AND users.id > 1 ORDER BY users.name",
    );
    assert_eq!(rows, vec![vec![SqlValue::Text("dan".into())]]);
    let result = match execute(
        &mut db,
        "SELECT * FROM users JOIN depts ON users.dept_id = depts.id ORDER BY users.id LIMIT 1",
    )
    .unwrap()
    {
        ExecResult::Rows(q) => q,
        _ => panic!("expected rows"),
    };
    assert_eq!(
        result.columns,
        vec![
            "users.id",
            "users.name",
            "users.dept_id",
            "depts.id",
            "depts.dname",
            "depts.budget"
        ]
    );
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.rows[0][1], SqlValue::Text("alice".into()));
    assert_eq!(result.rows[0][4], SqlValue::Text("eng".into()));
    // Ambiguous unqualified columns and invalid joins are reported.
    for bad in [
        "SELECT id FROM users JOIN depts ON users.dept_id = depts.id",
        "SELECT name FROM users JOIN depts ON id = id",
        "SELECT name FROM users JOIN depts ON users.dept_id = users.id",
        "SELECT COUNT(*) FROM users JOIN depts ON users.dept_id = depts.id",
        "SELECT name FROM users JOIN missing ON users.dept_id = missing.id",
        "SELECT users.name FROM users JOIN depts ON users.dept_id = nope.id",
        "SELECT users.name FROM users JOIN users ON users.dept_id = users.id",
        "SELECT users.name FROM users JOIN depts ON users.dept_id = depts.id GROUP BY users.name",
    ] {
        let err = execute(&mut db, bad).unwrap_err();
        assert_eq!(err.read_code(), ErrCode::SqlSemantic, "query={bad}: {err}");
    }
    assert_eq!(
        execute(&mut db, "SELECT users.name FROM users")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn topology_partitions_redundancy_cap_persistence_backup_and_corruption() {
    let dir = temp_test_dir("hardening_topology");
    let path = dir.join("db.yb");
    let part = |name: &str, start: &[u8], end: Option<&[u8]>, replicas: u32| PartitionSpec {
        name: name.into(),
        start_key: start.to_vec(),
        end_key: end.map(|e| e.to_vec()),
        replicas,
    };
    let topo = Topology::new(
        2,
        vec![
            part("p0", b"", Some(b"m"), 2),
            part("p1", b"m", Some(b"t"), 1),
            part("p2", b"t", None, 2),
        ],
    )
    .unwrap();
    let nodes: Vec<String> = ["n1", "n2", "n3", "n4"]
        .into_iter()
        .map(String::from)
        .collect();
    let (i0, p0) = topo.partition_for_key(b"apple").unwrap();
    assert_eq!(p0.name, "p0");
    assert_eq!(topo.effective_replicas(i0).unwrap(), 2);
    let (i1, p1) = topo.partition_for_key(b"m").unwrap();
    assert_eq!(
        (p1.name.as_str(), topo.effective_replicas(i1).unwrap()),
        ("p1", 1)
    );
    let (_, p2) = topo.partition_for_key(&[0xFF]).unwrap();
    assert_eq!(p2.name, "p2");
    let r0 = topo.assign_replicas(b"apple", &nodes).unwrap();
    assert_eq!(r0.len(), 2);
    assert_ne!(r0[0], r0[1]);
    assert_eq!(r0, topo.assign_replicas(b"apple", &nodes).unwrap());
    assert_eq!(topo.assign_replicas(b"mid", &nodes).unwrap().len(), 1);
    assert_eq!(topo.assign_replicas(b"z", &nodes[..1]).unwrap().len(), 1);
    let plan = topo.replica_plan(&nodes).unwrap();
    assert_eq!(plan.len(), 3);
    assert_eq!(plan[0].assigned.len(), 2);
    assert!(!plan[0].under_replicated);
    assert_eq!(plan[1].assigned.len(), 1);
    assert_eq!(plan[2].assigned.len(), 2);
    assert_eq!(plan[0].assigned, r0);
    let small = topo.replica_plan(&nodes[..1]).unwrap();
    assert_eq!(small[0].assigned.len(), 1);
    assert!(small[0].under_replicated);
    assert!(!small[1].under_replicated);
    assert!(small[2].under_replicated);
    let no_nodes = topo.replica_plan(&[]).unwrap();
    assert!(
        no_nodes
            .iter()
            .all(|a| a.assigned.is_empty() && a.under_replicated)
    );
    for bad_nodes in [vec!["".to_string()], vec!["n1".into(), "n1".into()]] {
        assert_eq!(
            topo.replica_plan(&bad_nodes).unwrap_err().read_code(),
            ErrCode::InvalidArg
        );
    }
    // Validation: hard redundancy cap, coverage, ordering, uniqueness.
    assert_eq!(
        Topology::new(2, vec![part("x", b"", None, 3)])
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    for bad in [
        Topology::new(0, vec![part("x", b"", None, 1)]),
        Topology::new(1, vec![]),
        Topology::new(1, vec![part("x", b"a", None, 1)]),
        Topology::new(1, vec![part("x", b"", Some(b"m"), 1)]),
        Topology::new(
            1,
            vec![part("x", b"", Some(b"m"), 1), part("y", b"n", None, 1)],
        ),
        Topology::new(
            1,
            vec![part("x", b"", Some(b"m"), 1), part("x", b"m", None, 1)],
        ),
        Topology::new(1, vec![part("x", b"", Some(b"m"), 1)]),
    ] {
        assert_eq!(bad.unwrap_err().read_code(), ErrCode::InvalidArg);
    }

    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        assert!(db.topology().is_none());
        assert_eq!(
            db.partition_for_key(b"k").unwrap_err().read_code(),
            ErrCode::NotFound
        );
        db.set_topology(topo.clone()).unwrap();
        assert_eq!(db.topology(), Some(&topo));
        let owned_nodes = nodes.clone();
        assert_eq!(db.replicas_for_key(b"apple", &owned_nodes).unwrap(), r0);
    }
    // Stale temp topology file is cleaned on writable open; topology persists.
    let stale_tmp = dir.join("db.yb.topology.tmp");
    fs::write(&stale_tmp, b"stale").unwrap();
    let mut db = Database::open(&path).unwrap();
    assert!(!stale_tmp.exists());
    assert_eq!(db.topology(), Some(&topo));
    db.put("t", b"k", "cf_default", b"v", b"val").unwrap();
    db.flush().unwrap();
    let backup = dir.join("copy.yb");
    db.backup_to(&backup).unwrap();
    drop(db);
    let backup_db = Database::open(&backup).unwrap();
    assert_eq!(backup_db.topology(), Some(&topo));
    drop(backup_db);
    // Read-only open loads topology and refuses updates.
    let mut ro = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        Options {
            read_only: true,
            create_if_missing: false,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(ro.topology(), Some(&topo));
    assert_eq!(
        ro.set_topology(topo.clone()).unwrap_err().read_code(),
        ErrCode::ReadOnly
    );
    drop(ro);
    // Corrupt topology metadata is reported on open.
    let topo_path = dir.join("db.yb.topology");
    let mut bytes = fs::read(&topo_path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(&topo_path, bytes).unwrap();
    assert_eq!(
        Database::open(&path).err().unwrap().read_code(),
        ErrCode::Corrupt
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn recovery_info_and_deep_verify_check_log_meta_and_covered_segments() {
    let dir = temp_test_dir("hardening_recovery_info");
    let path = dir.join("db.yb");
    let active_log;
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"a", "cf_default", b"v", b"1").unwrap();
        db.flush().unwrap();
        db.put("t", b"b", "cf_default", b"v", b"2").unwrap();
        db.flush().unwrap();
        active_log = db.log_path();
    }
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&active_log)
            .unwrap();
        f.write_all(&[0xAA, 0xBB, 0xCC]).unwrap();
    }
    let db = Database::open(&path).unwrap();
    let info = db.recovery_info().clone();
    assert!(info.log_segments >= 2);
    assert!(info.skipped_meta_segments >= 1);
    assert!(info.replayed_batches >= 1);
    assert_eq!(info.truncated_tail_bytes, 3);
    assert_eq!(
        db.get("t", b"b", "cf_default", b"v").unwrap(),
        Some(b"2".to_vec())
    );
    db.verify_integrity().unwrap();
    drop(db);
    // Tamper with a valid-CRC log meta max_seq: open still skips the covered
    // segment (data is in SSTs), but deep verification detects the mismatch.
    let base_log = dir.join("db.yb.log");
    let meta_path = dir.join("db.yb.log.meta");
    let seg_len = fs::metadata(&base_log).unwrap().len();
    let tampered = ysdb::core::log::encode_log_meta(1, seg_len);
    fs::write(&meta_path, tampered).unwrap();
    let db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"a", "cf_default", b"v").unwrap(),
        Some(b"1".to_vec())
    );
    assert_eq!(
        db.verify_integrity().err().unwrap().read_code(),
        ErrCode::Corrupt
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn manifest_slot_fallback_is_reported_verified_readonly_and_repaired_writable() {
    let dir = temp_test_dir("hardening_manifest_heal");
    let path = dir.join("db.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"k", "cf_default", b"v", b"val").unwrap();
        db.flush().unwrap();
        db.create_snapshot("s").unwrap();
        db.create_snapshot("s2").unwrap();
    }
    corrupt_newest_slot(&path);
    // Read-only open falls back, reports it, does not modify slots, and deep
    // verification reports the invalid durable slot.
    let ro = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        Options {
            read_only: true,
            create_if_missing: false,
            ..Options::default()
        },
    )
    .unwrap();
    let info = ro.recovery_info().clone();
    assert!(info.manifest_fallback);
    assert!(!info.manifest_repaired);
    assert_eq!(
        ro.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"val".to_vec())
    );
    assert_eq!(
        ro.verify_integrity().err().unwrap().read_code(),
        ErrCode::Corrupt
    );
    drop(ro);
    // Writable open heals the damaged slot automatically.
    let rw = Database::open(&path).unwrap();
    let info = rw.recovery_info().clone();
    assert!(info.manifest_fallback);
    assert!(info.manifest_repaired);
    rw.verify_integrity().unwrap();
    assert_eq!(
        rw.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"val".to_vec())
    );
    drop(rw);
    // Both slots are valid again.
    let again = Database::open(&path).unwrap();
    let info = again.recovery_info().clone();
    assert!(!info.manifest_fallback);
    assert!(!info.manifest_repaired);
    again.verify_integrity().unwrap();
    assert_eq!(
        again.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"val".to_vec())
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn explicit_sync_forces_normal_mode_wal_fsync_and_rejects_read_only() {
    let dir = temp_test_dir("hardening_sync");
    let path = dir.join("db.yb");
    let plan = FaultPlan {
        fail_sync_at: Some(3),
        ..FaultPlan::default()
    };
    let mut db = Database::open_with(
        &path,
        Box::new(FaultFs::new(plan)),
        Box::new(LogicalClock::new(1_000)),
        Options {
            sync_mode: ysdb::core::log::SyncMode::Normal,
            ..Options::default()
        },
    )
    .unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    db.put("t", b"k", "cf_default", b"v", b"val").unwrap();
    assert_eq!(db.sync().unwrap_err().read_code(), ErrCode::Io);
    drop(db);
    let mut db = Database::open(&path).unwrap();
    assert_eq!(
        db.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"val".to_vec())
    );
    db.sync().unwrap();
    drop(db);
    let mut ro = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        Options {
            read_only: true,
            create_if_missing: false,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(ro.verify_integrity().unwrap().tables, 1);
    assert_eq!(ro.sync().unwrap_err().read_code(), ErrCode::ReadOnly);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rust_export_partition_api_filters_and_reports() {
    let dir = temp_test_dir("hardening_export_api");
    let src_path = dir.join("src.yb");
    {
        let mut db = Database::open(&src_path).unwrap();
        db.put_kv("kv", b"a1", b"one").unwrap();
        db.put_kv("kv", b"m1", b"two").unwrap();
        db.put_kv("kv", b"z1", b"three").unwrap();
        let topo = Topology::new(
            2,
            vec![
                PartitionSpec {
                    name: "p0".into(),
                    start_key: vec![],
                    end_key: Some(b"m".to_vec()),
                    replicas: 1,
                },
                PartitionSpec {
                    name: "p1".into(),
                    start_key: b"m".to_vec(),
                    end_key: None,
                    replicas: 2,
                },
            ],
        )
        .unwrap();
        db.set_topology(topo).unwrap();
        db.flush().unwrap();
    }
    let src = Database::open_with(
        &src_path,
        Box::new(StdFs::new()),
        Box::new(LogicalClock::new(1_000)),
        Options {
            read_only: true,
            create_if_missing: false,
            ..Options::default()
        },
    )
    .unwrap();
    let target = dir.join("p1.yb");
    let report = src.export_partition_to("p1", &target).unwrap();
    assert_eq!(report.partition, "p1");
    assert!(report.ops >= 2);
    assert_eq!(report.applied_ops, report.ops as u64);
    assert_eq!(report.tables, 1);
    assert!(report.sst_files >= 1);
    let dst = Database::open(&target).unwrap();
    assert_eq!(dst.get_kv("kv", b"a1").unwrap(), None);
    assert_eq!(dst.get_kv("kv", b"m1").unwrap(), Some(b"two".to_vec()));
    assert_eq!(dst.get_kv("kv", b"z1").unwrap(), Some(b"three".to_vec()));
    dst.verify_integrity().unwrap();
    drop(dst);
    assert_eq!(
        src.export_partition_to("p1", &target)
            .unwrap_err()
            .read_code(),
        ErrCode::Exists
    );
    let missing = dir.join("missing.yb");
    assert_eq!(
        src.export_partition_to("missing", &missing)
            .unwrap_err()
            .read_code(),
        ErrCode::NotFound
    );
    assert!(!missing.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sql_bound_parameters_are_typed_quoted_and_counted() {
    let dir = temp_test_dir("hardening_params");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    execute(
        &mut db,
        "CREATE TABLE p (id INT PRIMARY KEY, name TEXT, score FLOAT, raw BLOB)",
    )
    .unwrap();
    assert_eq!(
        bind_params(
            "INSERT INTO p VALUES (?, ?, ?, ?)",
            &[
                SqlValue::Int(1),
                SqlValue::Text("O'Reilly".into()),
                SqlValue::Float(2.0),
                SqlValue::Blob(vec![0, 0xAB, 0xFF]),
            ],
        )
        .unwrap(),
        "INSERT INTO p VALUES (1, 'O''Reilly', 2.0, X'00ABFF')"
    );
    let res = execute_params(
        &mut db,
        "INSERT INTO p VALUES (?, ?, ?, ?)",
        &[
            SqlValue::Int(1),
            SqlValue::Text("O'Reilly".into()),
            SqlValue::Float(2.0),
            SqlValue::Blob(vec![0, 0xAB, 0xFF]),
        ],
    )
    .unwrap();
    assert_eq!(res, ExecResult::Affected { rows: 1 });
    execute_params(
        &mut db,
        "INSERT INTO p VALUES (?, ?, ?, ?)",
        &[
            SqlValue::Int(2),
            SqlValue::Text("second".into()),
            SqlValue::Float(-1.25),
            SqlValue::Blob(vec![1, 2]),
        ],
    )
    .unwrap();
    let rows = match execute_params(
        &mut db,
        "SELECT id, name, raw FROM p WHERE name = ? AND id = ?",
        &[SqlValue::Text("O'Reilly".into()), SqlValue::Int(1)],
    )
    .unwrap()
    {
        ExecResult::Rows(q) => q.rows,
        _ => panic!("rows"),
    };
    assert_eq!(
        rows,
        vec![vec![
            SqlValue::Int(1),
            SqlValue::Text("O'Reilly".into()),
            SqlValue::Blob(vec![0, 0xAB, 0xFF])
        ]]
    );
    // A malicious string parameter is data, not SQL syntax.
    let rows = match execute_params(
        &mut db,
        "SELECT id FROM p WHERE name = ?",
        &[SqlValue::Text("' OR 1=1 --".into())],
    )
    .unwrap()
    {
        ExecResult::Rows(q) => q.rows,
        _ => panic!("rows"),
    };
    assert!(rows.is_empty());
    // Placeholders in string literals and comments are not bound.
    let rows = match execute_params(
        &mut db,
        "SELECT id FROM p WHERE name = '?' -- ?\n AND id = ?",
        &[SqlValue::Int(2)],
    )
    .unwrap()
    {
        ExecResult::Rows(q) => q.rows,
        _ => panic!("rows"),
    };
    assert!(rows.is_empty());
    let rows = match execute_params(
        &mut db,
        "SELECT id FROM p -- ?\n WHERE id = ?",
        &[SqlValue::Int(2)],
    )
    .unwrap()
    {
        ExecResult::Rows(q) => q.rows,
        _ => panic!("rows"),
    };
    assert_eq!(rows, vec![vec![SqlValue::Int(2)]]);
    execute_params(
        &mut db,
        "UPDATE p SET score = ? WHERE id = ?",
        &[SqlValue::Float(3.5), SqlValue::Int(1)],
    )
    .unwrap();
    assert_eq!(
        execute_params(
            &mut db,
            "SELECT COUNT(*) FROM p WHERE score = ?",
            &[SqlValue::Float(3.5)]
        )
        .unwrap(),
        ExecResult::Rows(ysdb::sql::QueryResult {
            columns: vec!["COUNT(*)".into()],
            rows: vec![vec![SqlValue::Int(1)]]
        })
    );
    assert_eq!(
        execute_params(&mut db, "SELECT id FROM p WHERE id = ?", &[])
            .unwrap_err()
            .read_code(),
        ErrCode::InvalidArg
    );
    assert_eq!(
        execute_params(
            &mut db,
            "SELECT id FROM p WHERE id = 1",
            &[SqlValue::Int(1)]
        )
        .unwrap_err()
        .read_code(),
        ErrCode::InvalidArg
    );
    assert_eq!(
        bind_params("SELECT id FROM p WHERE name = ?", &[SqlValue::Null]).unwrap(),
        "SELECT id FROM p WHERE name = NULL"
    );
    let null_rows = match execute_params(
        &mut db,
        "SELECT id FROM p WHERE name = ?",
        &[SqlValue::Null],
    )
    .unwrap()
    {
        ExecResult::Rows(q) => q.rows,
        _ => panic!("rows"),
    };
    assert!(null_rows.is_empty());
    assert_eq!(
        execute_params(
            &mut db,
            "SELECT id FROM p WHERE score = ?",
            &[SqlValue::Float(f64::NAN)]
        )
        .unwrap_err()
        .read_code(),
        ErrCode::TypeMismatch
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sql_null_literal_is_null_and_update_to_null() {
    let dir = temp_test_dir("hardening_null");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    affected(
        &mut db,
        "CREATE TABLE n (id INT PRIMARY KEY, name TEXT, val FLOAT)",
    );
    affected(&mut db, "CREATE INDEX idx_name ON n(name)");
    affected(
        &mut db,
        "INSERT INTO n VALUES (1, 'a', 1.0), (2, NULL, NULL), (3, 'c', 3.0)",
    );
    let rows = sql_rows(&mut db, "SELECT id FROM n WHERE name IS NULL ORDER BY id");
    assert_eq!(rows, vec![vec![SqlValue::Int(2)]]);
    let rows = sql_rows(
        &mut db,
        "SELECT id FROM n WHERE name IS NOT NULL ORDER BY id",
    );
    assert_eq!(rows, vec![vec![SqlValue::Int(1)], vec![SqlValue::Int(3)]]);
    assert!(sql_rows(&mut db, "SELECT id FROM n WHERE name = NULL ORDER BY id").is_empty());
    assert!(sql_rows(&mut db, "SELECT id FROM n WHERE id = NULL ORDER BY id").is_empty());
    assert!(sql_rows(&mut db, "SELECT id FROM n WHERE id IS NULL ORDER BY id").is_empty());
    let rows = sql_rows(&mut db, "SELECT id, name, val FROM n ORDER BY id");
    assert_eq!(
        rows[1],
        vec![SqlValue::Int(2), SqlValue::Null, SqlValue::Null]
    );
    assert_eq!(
        affected(&mut db, "UPDATE n SET name = NULL WHERE id = 1"),
        1
    );
    let rows = sql_rows(&mut db, "SELECT id FROM n WHERE name IS NULL ORDER BY id");
    assert_eq!(rows, vec![vec![SqlValue::Int(1)], vec![SqlValue::Int(2)]]);
    assert!(db.lookup_index("n", "idx_name", b"a").is_empty());
    assert_eq!(db.lookup_index("n", "idx_name", b"c"), vec![int_pk(3)]);
    assert_eq!(affected(&mut db, "DELETE FROM n WHERE name IS NULL"), 2);
    let rows = sql_rows(&mut db, "SELECT id FROM n ORDER BY id");
    assert_eq!(rows, vec![vec![SqlValue::Int(3)]]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sql_limit_offset_applies_after_order_group_and_aggregate() {
    let dir = temp_test_dir("hardening_offset");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    affected(&mut db, "CREATE TABLE q (id INT PRIMARY KEY, v TEXT)");
    affected(
        &mut db,
        "INSERT INTO q VALUES (1,'a'),(2,'a'),(3,'b'),(4,'b'),(5,'c')",
    );
    let rows = sql_rows(&mut db, "SELECT id FROM q ORDER BY id LIMIT 2 OFFSET 1");
    assert_eq!(rows, vec![vec![SqlValue::Int(2)], vec![SqlValue::Int(3)]]);
    let rows = sql_rows(
        &mut db,
        "SELECT id FROM q ORDER BY id DESC LIMIT 2 OFFSET 1",
    );
    assert_eq!(rows, vec![vec![SqlValue::Int(4)], vec![SqlValue::Int(3)]]);
    let rows = sql_rows(&mut db, "SELECT id FROM q ORDER BY id OFFSET 4");
    assert_eq!(rows, vec![vec![SqlValue::Int(5)]]);
    assert!(sql_rows(&mut db, "SELECT id FROM q ORDER BY id OFFSET 99").is_empty());
    assert!(sql_rows(&mut db, "SELECT id FROM q ORDER BY id LIMIT 0 OFFSET 2").is_empty());
    let rows = sql_rows(&mut db, "SELECT id FROM q ORDER BY id LIMIT 2");
    assert_eq!(rows, vec![vec![SqlValue::Int(1)], vec![SqlValue::Int(2)]]);
    let rows = sql_rows(
        &mut db,
        "SELECT v FROM q GROUP BY v ORDER BY v LIMIT 2 OFFSET 1",
    );
    assert_eq!(
        rows,
        vec![
            vec![SqlValue::Text("b".into())],
            vec![SqlValue::Text("c".into())]
        ]
    );
    let rows = sql_rows(&mut db, "SELECT COUNT(*) FROM q LIMIT 1 OFFSET 1");
    assert!(rows.is_empty());
    let rows = sql_rows(&mut db, "SELECT COUNT(*) FROM q LIMIT 1 OFFSET 0");
    assert_eq!(rows, vec![vec![SqlValue::Int(5)]]);
    assert_eq!(
        execute(&mut db, "SELECT id FROM q LIMIT -1")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic
    );
    assert_eq!(
        execute(&mut db, "SELECT id FROM q OFFSET -1")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic
    );
    assert_eq!(
        execute(&mut db, "SELECT id FROM q LIMIT 'x'")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSyntax
    );
    assert_eq!(
        execute(&mut db, "SELECT id FROM q OFFSET 'x'")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSyntax
    );
    let _ = fs::remove_dir_all(&dir);
}
