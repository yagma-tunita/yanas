use super::*;
use crate::core::clock::LogicalClock;
use crate::core::fs::temp_test_dir;
use std::sync::Arc;

fn open_logical(path: &Path, clock: Arc<LogicalClock>) -> Database {
    struct SharedClock(Arc<LogicalClock>);
    impl Clock for SharedClock {
        fn now_micros(&self) -> u64 {
            self.0.now_micros()
        }
    }
    Database::open_with(
        path,
        Box::new(StdFs::new()),
        Box::new(SharedClock(clock)),
        Options::default(),
    )
    .unwrap()
}

#[test]
fn put_get_versions_and_reopen() {
    let dir = temp_test_dir("db_basic");
    let path = dir.join("test.yb");
    let clock = Arc::new(LogicalClock::new(1000));
    {
        let mut db = open_logical(&path, clock.clone());
        db.create_table(TableSchema::simple("t")).unwrap();
        let (ts1, seq1) = db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
        assert_eq!((ts1, seq1), (1000, 2));
        clock.set(2000);
        let seq2 = db
            .put_versioned("t", b"r1", "cf_default", b"c", 3000, b"v3")
            .unwrap();
        assert_eq!(seq2, 3);
        clock.set(2500);
        db.put("t", b"r1", "cf_default", b"c", b"v2").unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v3".to_vec())
        );
        assert_eq!(
            db.get_at("t", b"r1", "cf_default", b"c", 2500).unwrap(),
            Some(b"v2".to_vec())
        );
        assert_eq!(
            db.get_at("t", b"r1", "cf_default", b"c", 1500).unwrap(),
            Some(b"v1".to_vec())
        );
        assert_eq!(
            db.get_as_known("t", b"r1", "cf_default", b"c", None, seq1)
                .unwrap(),
            Some(b"v1".to_vec())
        );
        let hist = db.history("t", b"r1", "cf_default", b"c", None).unwrap();
        assert_eq!(hist.len(), 3);
        assert_eq!(hist[0].ts, 3000);
        db.flush().unwrap();
    }
    {
        let mut db = open_logical(&path, clock.clone());
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v3".to_vec())
        );
        db.delete("t", b"r1", "cf_default", b"c").unwrap();
        assert_eq!(db.get("t", b"r1", "cf_default", b"c").unwrap(), None);
        assert_eq!(
            db.get_at("t", b"r1", "cf_default", b"c", 2500).unwrap(),
            Some(b"v2".to_vec())
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn ttl_and_as_of_ttl() {
    let dir = temp_test_dir("db_ttl");
    let path = dir.join("ttl.yb");
    let clock = Arc::new(LogicalClock::new(10_000_000));
    let mut db = open_logical(&path, clock.clone());
    let mut schema = TableSchema::simple("sensor");
    schema.ttl = Some(10);
    db.create_table(schema).unwrap();
    db.put_versioned("sensor", b"d1", "cf_default", b"t", 10_000_000, b"23")
        .unwrap();
    assert_eq!(
        db.get("sensor", b"d1", "cf_default", b"t").unwrap(),
        Some(b"23".to_vec())
    );
    assert_eq!(
        db.get_at("sensor", b"d1", "cf_default", b"t", 15_000_000)
            .unwrap(),
        Some(b"23".to_vec())
    );
    clock.set(20_000_000);
    assert_eq!(db.get("sensor", b"d1", "cf_default", b"t").unwrap(), None);
    assert_eq!(
        db.get_at("sensor", b"d1", "cf_default", b"t", 20_000_000)
            .unwrap(),
        None
    );
    assert_eq!(
        db.get_at("sensor", b"d1", "cf_default", b"t", 15_000_000)
            .unwrap(),
        Some(b"23".to_vec())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn flush_sst_reopen_and_compaction() {
    let dir = temp_test_dir("db_flush");
    let path = dir.join("flush.yb");
    let clock = Arc::new(LogicalClock::new(100));
    {
        let mut db = open_logical(&path, clock.clone());
        let mut schema = TableSchema::simple("t");
        schema.versions = 2;
        db.create_table(schema).unwrap();
        db.put_versioned("t", b"r1", "cf_default", b"c", 10, b"v1")
            .unwrap();
        db.put_versioned("t", b"r1", "cf_default", b"c", 20, b"v2")
            .unwrap();
        db.put_versioned("t", b"r1", "cf_default", b"c", 30, b"v3")
            .unwrap();
        db.put_versioned("t", b"r2", "cf_default", b"c", 5, b"x")
            .unwrap();
        db.flush().unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v3".to_vec())
        );
        assert_eq!(
            db.get_at("t", b"r1", "cf_default", b"c", 20).unwrap(),
            Some(b"v2".to_vec())
        );
        let w = db.log_path();
        assert_eq!(std::fs::metadata(&w).unwrap().len(), 0);
    }
    {
        let mut db = open_logical(&path, clock.clone());
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v3".to_vec())
        );
        assert_eq!(
            db.get_at("t", b"r1", "cf_default", b"c", 15).unwrap(),
            Some(b"v1".to_vec())
        );
        let rows = db.scan("t", b"r", None, None, None).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            db.history("t", b"r1", "cf_default", b"c", None)
                .unwrap()
                .len(),
            3
        );
        db.put_versioned("t", b"r1", "cf_default", b"c", 40, b"v4")
            .unwrap();
        db.flush().unwrap();
        db.compact().unwrap();
        let hist = db.history("t", b"r1", "cf_default", b"c", None).unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].ts, 40);
        assert_eq!(hist[1].ts, 30);
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v4".to_vec())
        );
    }
    {
        let mut db = open_logical(&path, clock.clone());
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v4".to_vec())
        );
        assert_eq!(
            db.get_at("t", b"r1", "cf_default", b"c", 35).unwrap(),
            Some(b"v3".to_vec())
        );
        db.drop_table("t").unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c")
                .unwrap_err()
                .read_code(),
            ErrCode::NotFound
        );
    }
    {
        let db = open_logical(&path, clock.clone());
        assert!(db.catalog().get("t").is_none());
        assert!(db.catalog().tables.is_empty());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn unflushed_wal_survives_torn_tail_and_corrupt_sst_detected() {
    let dir = temp_test_dir("db_crash");
    let path = dir.join("crash.yb");
    let clock = Arc::new(LogicalClock::new(100));
    {
        let mut db = open_logical(&path, clock.clone());
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
        db.put("t", b"r2", "cf_default", b"c", b"v2").unwrap();
        db.flush().unwrap();
    }
    let sst = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("1"))
        .unwrap();
    assert!(sst.exists());
    let wal;
    {
        let mut db = open_logical(&path, clock.clone());
        db.put("t", b"r3", "cf_default", b"c", b"v3").unwrap();
        wal = db.log_path();
    }
    let mut w = std::fs::OpenOptions::new().append(true).open(&wal).unwrap();
    use std::io::Write;
    w.write_all(&[1, 2, 3]).unwrap();
    drop(w);
    {
        let db = open_logical(&path, clock.clone());
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v1".to_vec())
        );
        assert_eq!(
            db.get("t", b"r3", "cf_default", b"c").unwrap(),
            Some(b"v3".to_vec())
        );
    }
    let mut bad = std::fs::read(&sst).unwrap();
    bad[10] ^= 0xAA;
    std::fs::write(&sst, &bad).unwrap();
    assert_eq!(
        Database::open_with(
            &path,
            Box::new(StdFs::new()),
            Box::new(crate::core::clock::LogicalClock::new(0)),
            Options::default(),
        )
        .err()
        .unwrap()
        .read_code(),
        ErrCode::Corrupt
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn families_scan_changes_and_cas() {
    let dir = temp_test_dir("db_scan");
    let path = dir.join("scan.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let mut db = open_logical(&path, clock.clone());
    db.create_table(TableSchema::simple("t")).unwrap();
    let cf2 = db.create_family("t", "cf_meta").unwrap();
    assert_eq!(cf2, 2);
    db.put("t", b"a1", "cf_default", b"c", b"1").unwrap();
    db.put("t", b"a2", "cf_meta", b"c", b"2").unwrap();
    db.put("t", b"b1", "cf_default", b"c", b"3").unwrap();
    let rows = db.scan("t", b"a", None, None, None).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].row_key, b"a1");
    assert_eq!(rows[1].family, "cf_meta");
    let changes = db.changes_since(0);
    assert_eq!(changes.len(), 3);
    let after = changes[2].seq;
    assert!(db.changes_since(after).is_empty());
    assert!(
        !db.put_if("t", b"a1", "cf_default", b"c", Some(b"wrong"), b"9")
            .unwrap()
    );
    assert!(
        db.put_if("t", b"a1", "cf_default", b"c", Some(b"1"), b"9")
            .unwrap()
    );
    assert_eq!(
        db.get("t", b"a1", "cf_default", b"c").unwrap(),
        Some(b"9".to_vec())
    );
    assert!(db.delete_if("t", b"a1", "cf_default", b"c", b"9").unwrap());
    assert_eq!(db.get("t", b"a1", "cf_default", b"c").unwrap(), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn concurrent_readers_can_share() {
    use std::sync::{Arc, RwLock};
    let dir = temp_test_dir("db_conc");
    let path = dir.join("conc.yb");
    let clock = Arc::new(LogicalClock::new(100));
    {
        let mut db = open_logical(&path, clock.clone());
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
        db.flush().unwrap();
    }
    let db = Arc::new(RwLock::new(open_logical(&path, clock.clone())));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let shared = db.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..50 {
                let reader = shared.read().unwrap();
                assert_eq!(
                    reader.get("t", b"r1", "cf_default", b"c").unwrap(),
                    Some(b"v1".to_vec())
                );
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn replica_catches_up_from_persistent_logs() {
    let dir = temp_test_dir("db_replica");
    let src = dir.join("src.yb");
    let dst = dir.join("dst.yb");
    let clock = Arc::new(LogicalClock::new(100));
    {
        let mut db = open_logical(&src, clock.clone());
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
        db.flush().unwrap();
        assert!(!db.log_segments().unwrap().is_empty());
    }
    let mut replica = open_logical(&dst, clock.clone());
    let n = replica.catch_up_from(&src, None).unwrap();
    assert!(n >= 2);
    assert_eq!(
        replica.get("t", b"r1", "cf_default", b"c").unwrap(),
        Some(b"v1".to_vec())
    );
    let first_seq = replica.applied_seq();
    {
        let mut db = open_logical(&src, clock.clone());
        db.put("t", b"r1", "cf_default", b"c", b"v2").unwrap();
        db.flush().unwrap();
    }
    let more = replica.catch_up_from(&src, None).unwrap();
    assert_eq!(more, 1);
    assert_eq!(
        replica.get("t", b"r1", "cf_default", b"c").unwrap(),
        Some(b"v2".to_vec())
    );
    assert_eq!(
        replica
            .get_as_known("t", b"r1", "cf_default", b"c", None, first_seq)
            .unwrap(),
        Some(b"v1".to_vec())
    );
    let changes = replica.log_changes_since(0).unwrap();
    assert!(changes.len() >= 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn auto_flush_threshold_rotates_log() {
    let dir = temp_test_dir("db_autoflush");
    let path = dir.join("auto.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let mut db = {
        struct SharedClock(Arc<LogicalClock>);
        impl Clock for SharedClock {
            fn now_micros(&self) -> u64 {
                self.0.now_micros()
            }
        }
        let opts = Options {
            auto_flush_entries: 4,
            ..Options::default()
        };
        Database::open_with(
            &path,
            Box::new(StdFs::new()),
            Box::new(SharedClock(clock.clone())),
            opts,
        )
        .unwrap()
    };
    db.create_table(TableSchema::simple("t")).unwrap();
    for i in 0..6 {
        db.put("t", format!("r{i}").as_bytes(), "cf_default", b"c", b"v")
            .unwrap();
    }
    assert_eq!(
        db.get("t", b"r0", "cf_default", b"c").unwrap(),
        Some(b"v".to_vec())
    );
    assert_eq!(
        db.get("t", b"r5", "cf_default", b"c").unwrap(),
        Some(b"v".to_vec())
    );
    assert!(db.manifest.last_seq > 0);
    assert!(db.sst_count() > 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn branch_from_history_diverges_independently() {
    let dir = temp_test_dir("db_branch");
    let src = dir.join("src.yb");
    let branch = dir.join("branch.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let seq1;
    {
        let mut db = open_logical(&src, clock.clone());
        db.create_table(TableSchema::simple("t")).unwrap();
        seq1 = db.put("t", b"r", "cf_default", b"c", b"v1").unwrap().1;
        db.put("t", b"r", "cf_default", b"c", b"v2").unwrap();
        db.flush().unwrap();
    }
    let mut b = Database::fork_to(&src, &branch, Some(seq1)).unwrap();
    assert_eq!(
        b.get("t", b"r", "cf_default", b"c").unwrap(),
        Some(b"v1".to_vec())
    );
    b.put("t", b"r", "cf_default", b"c", b"branch").unwrap();
    b.flush().unwrap();
    assert_eq!(
        b.get("t", b"r", "cf_default", b"c").unwrap(),
        Some(b"branch".to_vec())
    );
    let s = open_logical(&src, clock.clone());
    assert_eq!(
        s.get("t", b"r", "cf_default", b"c").unwrap(),
        Some(b"v2".to_vec())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn vector_search_cosine_ranking() {
    let dir = temp_test_dir("db_vec");
    let path = dir.join("vec.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let mut db = open_logical(&path, clock);
    db.put_vector("v", b"a", &[1.0, 0.0, 0.0]).unwrap();
    db.put_vector("v", b"b", &[0.0, 1.0, 0.0]).unwrap();
    db.put_vector("v", b"c", &[0.9, 0.1, 0.0]).unwrap();
    let res = db.search_vectors("v", &[1.0, 0.0, 0.0], 2).unwrap();
    assert_eq!(res.len(), 2);
    assert_eq!(res[0].0, b"a".to_vec());
    assert_eq!(res[1].0, b"c".to_vec());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn secondary_index_persists_and_updates() {
    let dir = temp_test_dir("db_idx");
    let path = dir.join("idx.yb");
    let clock = Arc::new(LogicalClock::new(100));
    {
        let mut db = open_logical(&path, clock.clone());
        let mut schema = TableSchema::simple("t");
        schema.columns.push(crate::core::catalog::ColumnDef {
            name: "cat".into(),
            col_type: crate::core::catalog::ColumnType::Text,
            family: "cf_default".into(),
        });
        db.create_table(schema).unwrap();
        db.put("t", b"r1", "cf_default", b"cat", b"a").unwrap();
        db.put("t", b"r2", "cf_default", b"cat", b"a").unwrap();
        db.create_index("t", "idx_cat", "cat").unwrap();
        assert_eq!(db.lookup_index("t", "idx_cat", b"a").len(), 2);
        db.put("t", b"r1", "cf_default", b"cat", b"b").unwrap();
        assert_eq!(db.lookup_index("t", "idx_cat", b"a"), vec![b"r2".to_vec()]);
        assert_eq!(db.lookup_index("t", "idx_cat", b"b"), vec![b"r1".to_vec()]);
        db.flush().unwrap();
    }
    {
        let mut db = open_logical(&path, clock.clone());
        assert_eq!(db.lookup_index("t", "idx_cat", b"b"), vec![b"r1".to_vec()]);
        db.drop_index("t", "idx_cat").unwrap();
        assert!(db.catalog().get("t").unwrap().indexes.is_empty());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn drop_table_clears_secondary_index_entries() {
    let dir = temp_test_dir("db_drop_idx");
    let path = dir.join("dropidx.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let mut db = open_logical(&path, clock);
    let mut schema = TableSchema::simple("t");
    schema.columns.push(crate::core::catalog::ColumnDef {
        name: "cat".into(),
        col_type: crate::core::catalog::ColumnType::Text,
        family: "cf_default".into(),
    });
    db.create_table(schema).unwrap();
    db.put("t", b"r1", "cf_default", b"cat", b"a").unwrap();
    db.create_index("t", "idx_cat", "cat").unwrap();
    assert_eq!(db.lookup_index("t", "idx_cat", b"a"), vec![b"r1".to_vec()]);
    db.drop_table("t").unwrap();
    assert!(db.lookup_index("t", "idx_cat", b"a").is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn scan_resolves_as_of_and_known_across_memtable_and_sst() {
    let dir = temp_test_dir("db_scan_hist");
    let path = dir.join("scanhist.yb");
    let clock = Arc::new(LogicalClock::new(1000));
    let mut db = open_logical(&path, clock.clone());
    db.create_table(TableSchema::simple("t")).unwrap();
    let seq1 = db
        .put_versioned("t", b"r1", "cf_default", b"c", 100, b"v1")
        .unwrap();
    db.flush().unwrap();
    clock.set(2000);
    db.put_versioned("t", b"r1", "cf_default", b"c", 200, b"v2")
        .unwrap();
    let latest = db.scan("t", b"r", None, None, None).unwrap();
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].value, b"v2");
    let at_150 = db.scan("t", b"r", None, Some(150), None).unwrap();
    assert_eq!(at_150.len(), 1);
    assert_eq!(at_150[0].value, b"v1");
    let known = db.scan("t", b"r", None, None, Some(seq1)).unwrap();
    assert_eq!(known.len(), 1);
    assert_eq!(known[0].value, b"v1");
    let after_ts = db.scan("t", b"r", None, Some(50), None).unwrap();
    assert!(after_ts.is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn changes_since_is_bounded_by_max_changes() {
    let dir = temp_test_dir("db_change_cap");
    let path = dir.join("cap.yb");
    let clock = Arc::new(LogicalClock::new(100));
    struct SharedClock(Arc<LogicalClock>);
    impl Clock for SharedClock {
        fn now_micros(&self) -> u64 {
            self.0.now_micros()
        }
    }
    let opts = Options {
        max_changes: 3,
        ..Options::default()
    };
    let mut db = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(SharedClock(clock)),
        opts,
    )
    .unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    for i in 0..5 {
        db.put("t", format!("r{i}").as_bytes(), "cf_default", b"c", b"v")
            .unwrap();
    }
    let changes = db.changes_since(0);
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[0].seq, changes[2].seq - 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn second_open_reports_busy_while_locked() {
    let dir = temp_test_dir("db_lock_busy");
    let path = dir.join("locked.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let db = open_logical(&path, clock.clone());
    let err = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(crate::core::clock::LogicalClock::new(0)),
        Options::default(),
    )
    .err()
    .unwrap();
    assert_eq!(err.read_code(), ErrCode::Busy);
    drop(db);
    let reopened = open_logical(&path, clock);
    assert_eq!(reopened.applied_seq(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn drop_table_after_flush_with_unflushed_rows_reopens_cleanly() {
    let dir = temp_test_dir("db_drop_reopen");
    let path = dir.join("dropr.yb");
    let clock = Arc::new(LogicalClock::new(100));
    {
        let mut db = open_logical(&path, clock.clone());
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
        db.flush().unwrap();
        db.put("t", b"r2", "cf_default", b"c", b"v2").unwrap();
        db.drop_table("t").unwrap();
    }
    {
        let mut db = open_logical(&path, clock.clone());
        assert!(db.catalog().get("t").is_none());
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"r3", "cf_default", b"c", b"v3").unwrap();
        assert_eq!(
            db.get("t", b"r3", "cf_default", b"c").unwrap(),
            Some(b"v3".to_vec())
        );
        db.flush().unwrap();
    }
    let db = open_logical(&path, clock);
    assert_eq!(db.get("t", b"r1", "cf_default", b"c").unwrap(), None);
    assert_eq!(
        db.get("t", b"r3", "cf_default", b"c").unwrap(),
        Some(b"v3".to_vec())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn prune_logs_before_removes_only_old_segments() {
    let dir = temp_test_dir("db_prune");
    let path = dir.join("prune.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let mut db = open_logical(&path, clock);
    db.create_table(TableSchema::simple("t")).unwrap();
    db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
    db.flush().unwrap();
    db.put("t", b"r2", "cf_default", b"c", b"v2").unwrap();
    let before = db.applied_seq();
    db.flush().unwrap();
    assert!(db.log_segments().unwrap().len() >= 2);
    let removed = db.prune_logs_before(before).unwrap();
    assert!(removed >= 1);
    assert!(!db.log_segments().unwrap().is_empty());
    assert_eq!(
        db.get("t", b"r2", "cf_default", b"c").unwrap(),
        Some(b"v2".to_vec())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn compaction_pins_snapshots_and_drops_expired_ttl() {
    let dir = temp_test_dir("db_compact_snap");
    let path = dir.join("snap.yb");
    let clock = Arc::new(LogicalClock::new(10_000_000));
    let mut db = open_logical(&path, clock.clone());
    let mut schema = TableSchema::simple("t");
    schema.versions = 1;
    db.create_table(schema).unwrap();
    db.put_versioned("t", b"r", "cf_default", b"c", 10, b"v1")
        .unwrap();
    db.flush().unwrap();
    let snap = db.create_snapshot("pin").unwrap();
    db.put_versioned("t", b"r", "cf_default", b"c", 20, b"v2")
        .unwrap();
    db.flush().unwrap();
    db.compact().unwrap();
    assert_eq!(
        db.get("t", b"r", "cf_default", b"c").unwrap(),
        Some(b"v2".to_vec())
    );
    assert_eq!(
        db.get_as_known("t", b"r", "cf_default", b"c", None, snap)
            .unwrap(),
        Some(b"v1".to_vec())
    );
    assert_eq!(
        db.history("t", b"r", "cf_default", b"c", None)
            .unwrap()
            .len(),
        2
    );
    db.drop_snapshot("pin").unwrap();
    db.compact().unwrap();
    let hist = db.history("t", b"r", "cf_default", b"c", None).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].ts, 20);

    let mut exp = TableSchema::simple("e");
    exp.ttl = Some(1);
    db.create_table(exp).unwrap();
    db.put_versioned("e", b"r", "cf_default", b"c", 10_000_000, b"old")
        .unwrap();
    db.flush().unwrap();
    clock.set(20_000_000);
    db.compact().unwrap();
    assert_eq!(db.get("e", b"r", "cf_default", b"c").unwrap(), None);
    assert!(
        db.history("e", b"r", "cf_default", b"c", None)
            .unwrap()
            .is_empty()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn verify_integrity_catches_sst_block_corruption() {
    let dir = temp_test_dir("db_integrity");
    let path = dir.join("integrity.yb");
    let clock = Arc::new(LogicalClock::new(100));
    {
        let mut db = open_logical(&path, clock.clone());
        db.create_table(TableSchema::simple("t")).unwrap();
        for i in 0..40 {
            db.put(
                "t",
                format!("r{i:03}").as_bytes(),
                "cf_default",
                b"c",
                b"value",
            )
            .unwrap();
        }
        db.flush().unwrap();
        assert_eq!(db.verify_integrity().unwrap().sst_files, 1);
    }
    let sst = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| matches!(p.extension().and_then(|s| s.to_str()), Some("1")))
        .unwrap();
    let mut bytes = std::fs::read(&sst).unwrap();
    bytes[16] ^= 0x55;
    std::fs::write(&sst, &bytes).unwrap();
    let opts = Options {
        verify_on_open: false,
        ..Options::default()
    };
    struct SharedClock(Arc<LogicalClock>);
    impl Clock for SharedClock {
        fn now_micros(&self) -> u64 {
            self.0.now_micros()
        }
    }
    let db = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(SharedClock(clock)),
        opts,
    )
    .unwrap();
    assert_eq!(
        db.verify_integrity().unwrap_err().read_code(),
        ErrCode::Corrupt
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn rollup_aggregates_into_buckets() {
    let dir = temp_test_dir("db_rollup");
    let path = dir.join("roll.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let mut db = open_logical(&path, clock);
    db.create_table(TableSchema::simple("raw")).unwrap();
    for (id, t, v) in [(1i64, 10i64, 2.0f64), (2, 20, 4.0), (3, 30, 6.0)] {
        db.put(
            "raw",
            &id.to_be_bytes(),
            "cf_default",
            b"t",
            &t.to_be_bytes(),
        )
        .unwrap();
        db.put(
            "raw",
            &id.to_be_bytes(),
            "cf_default",
            b"v",
            &v.to_be_bytes(),
        )
        .unwrap();
    }
    let n = db
        .rollup("raw", "t", "v", 25, "agg", crate::core::db::RollupAgg::Sum)
        .unwrap();
    assert_eq!(n, 2);
    let got = db
        .get("agg", &0u64.to_be_bytes(), "cf_default", b"value")
        .unwrap();
    assert_eq!(got, Some(6.0f64.to_be_bytes().to_vec()));
    let got2 = db
        .get("agg", &1u64.to_be_bytes(), "cf_default", b"value")
        .unwrap();
    assert_eq!(got2, Some(6.0f64.to_be_bytes().to_vec()));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn randomized_kv_differential_against_reference() {
    let dir = temp_test_dir("db_diff");
    let path = dir.join("diff.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let mut model: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    let mut next = 0x9e3779b97f4a7c15u64;
    let mut rnd = || {
        next ^= next << 13;
        next ^= next >> 7;
        next ^= next << 17;
        next
    };
    {
        let mut db = open_logical(&path, clock.clone());
        for step in 0..400 {
            let key = format!("k{:02}", rnd() % 24).into_bytes();
            if rnd() % 4 == 0 {
                db.delete_kv("t", &key).unwrap();
                model.remove(&key);
            } else {
                let val = format!("v-{step}-{}", rnd() % 1000).into_bytes();
                db.put_kv("t", &key, &val).unwrap();
                model.insert(key.clone(), val);
            }
            assert_eq!(db.get_kv("t", &key).unwrap(), model.get(&key).cloned());
            if step % 50 == 0 {
                for (k, v) in &model {
                    assert_eq!(db.get_kv("t", k).unwrap().as_ref(), Some(v));
                }
                let scanned = db.scan_kv("t", b"").unwrap();
                assert_eq!(scanned.len(), model.len());
            }
        }
        db.flush().unwrap();
    }
    {
        let db = open_logical(&path, clock.clone());
        let scanned = db.scan_kv("t", b"").unwrap();
        let expected: Vec<(Vec<u8>, Vec<u8>)> =
            model.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        assert_eq!(scanned, expected);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn apply_log_bytes_is_incremental_and_backup_roundtrips() {
    let dir = temp_test_dir("db_logstream");
    let src_path = dir.join("src.yb");
    let dst_path = dir.join("dst.yb");
    let bak_path = dir.join("bak.yb");
    let clock = Arc::new(LogicalClock::new(100));
    {
        let mut src = open_logical(&src_path, clock.clone());
        src.create_table(TableSchema::simple("t")).unwrap();
        src.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
        src.flush().unwrap();
        let mut bytes = Vec::new();
        for seg in src.log_segments().unwrap() {
            bytes.extend(std::fs::read(&seg).unwrap());
        }
        let mut dst = open_logical(&dst_path, clock.clone());
        let n = dst.apply_log_bytes(&bytes).unwrap();
        assert!(n >= 2);
        assert_eq!(
            dst.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v1".to_vec())
        );
        src.put("t", b"r1", "cf_default", b"c", b"v2").unwrap();
        let mut delta = Vec::new();
        for seg in src.log_segments().unwrap() {
            let data = std::fs::read(&seg).unwrap();
            if !data.is_empty() {
                delta.extend(data);
            }
        }
        let n2 = dst.apply_log_bytes(&delta).unwrap();
        assert_eq!(n2, 1);
        assert_eq!(
            dst.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v2".to_vec())
        );
        src.backup_to(&bak_path).unwrap();
    }
    let bak = open_logical(&bak_path, clock);
    assert_eq!(
        bak.get("t", b"r1", "cf_default", b"c").unwrap(),
        Some(b"v2".to_vec())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

struct ModelRng(u64);
impl ModelRng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn deterministic_fuzz_index_maintenance_differential() {
    use crate::core::catalog::{ColumnDef, ColumnType};
    let dir = temp_test_dir("db_idx_fuzz");
    let path = dir.join("idx_fuzz.yb");
    let clock = Arc::new(LogicalClock::new(100));
    let mut schema = TableSchema::simple("t");
    schema.columns.push(ColumnDef {
        name: "cat".into(),
        col_type: ColumnType::Text,
        family: "cf_default".into(),
    });
    let mut db = open_logical(&path, clock.clone());
    db.create_table(schema.clone()).unwrap();
    db.create_index("t", "idx_cat", "cat").unwrap();
    let mut model: BTreeMap<Vec<u8>, BTreeSet<Vec<u8>>> = BTreeMap::new();
    let mut current: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    let mut rng = ModelRng(0x7171_8181_9191_a1a1);
    let values = [b"a".to_vec(), b"b".to_vec(), b"c".to_vec(), b"d".to_vec()];
    for step in 0..350 {
        let row = format!("r{:02}", rng.next() % 14).into_bytes();
        if rng.next().is_multiple_of(4) {
            let _ = db.delete("t", &row, "cf_default", b"cat");
            if let Some(old) = current.remove(&row)
                && let Some(set) = model.get_mut(&old)
            {
                set.remove(&row);
                if set.is_empty() {
                    model.remove(&old);
                }
            }
        } else {
            let val = values[(rng.next() as usize) % values.len()].clone();
            db.put("t", &row, "cf_default", b"cat", &val).unwrap();
            if let Some(old) = current.insert(row.clone(), val.clone())
                && let Some(set) = model.get_mut(&old)
            {
                set.remove(&row);
                if set.is_empty() {
                    model.remove(&old);
                }
            }
            model.entry(val).or_default().insert(row);
        }
        for v in &values {
            let got = db.lookup_index("t", "idx_cat", v);
            let want: Vec<Vec<u8>> = model
                .get(v)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            assert_eq!(got, want, "step {step} value {v:?}");
            let _ = step;
        }
        if step % 45 == 0 {
            db.flush().unwrap();
        }
        if step == 175 {
            db.flush().unwrap();
            drop(db);
            db = open_logical(&path, clock.clone());
            for v in &values {
                let got = db.lookup_index("t", "idx_cat", v);
                let want: Vec<Vec<u8>> = model
                    .get(v)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default();
                assert_eq!(got, want, "reopen step {step} value {v:?}");
            }
        }
    }
    db.flush().unwrap();
    drop(db);
    let db = open_logical(&path, clock);
    db.verify_integrity().unwrap();
    for v in &values {
        assert_eq!(
            db.lookup_index("t", "idx_cat", v),
            model
                .get(v)
                .map(|s| s.iter().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        );
    }
    let _ = schema;
    std::fs::remove_dir_all(&dir).unwrap();
}

type VersionMap = BTreeMap<(u64, u64), Option<Vec<u8>>>;
type CellModel = BTreeMap<(Vec<u8>, Vec<u8>), VersionMap>;

type VersionList = Vec<((u64, u64), Option<Vec<u8>>)>;

fn model_sorted(cell: &VersionMap) -> VersionList {
    let mut v: VersionList = cell.iter().map(|(k, val)| (*k, val.clone())).collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v
}

fn model_visible(
    cell: Option<&VersionMap>,
    ttl: Option<u64>,
    valid_ts: Option<u64>,
    known_seq: Option<u64>,
    now: u64,
) -> Option<Vec<u8>> {
    let cell = cell?;
    for ((ts, seq), value) in model_sorted(cell) {
        if let Some(as_of) = valid_ts
            && ts > as_of
        {
            continue;
        }
        if let Some(known) = known_seq
            && seq > known
        {
            continue;
        }
        let v = value?;
        if let Some(ttl) = ttl {
            let expire = ts.saturating_add(ttl.saturating_mul(1_000_000));
            if now >= expire {
                return None;
            }
        }
        return Some(v);
    }
    None
}

fn model_history(
    cell: Option<&VersionMap>,
    known_seq: Option<u64>,
) -> Vec<(u64, u64, Option<Vec<u8>>)> {
    let Some(cell) = cell else {
        return Vec::new();
    };
    model_sorted(cell)
        .into_iter()
        .filter(|(k, _)| known_seq.is_none_or(|known| k.1 <= known))
        .map(|(k, v)| (k.0, k.1, v))
        .collect()
}

fn model_compact(
    model: &mut CellModel,
    versions: usize,
    snap_seqs: &[u64],
    ttl: Option<u64>,
    now: u64,
) {
    let mut next = CellModel::new();
    for (cell_key, cell) in model.iter() {
        let list = model_sorted(cell);
        let mut needed: BTreeSet<(u64, u64)> = BTreeSet::new();
        for (k, _) in list.iter().take(versions) {
            needed.insert(*k);
        }
        let mut snapshot_needed: BTreeSet<(u64, u64)> = BTreeSet::new();
        for s in snap_seqs {
            if let Some((k, _)) = list.iter().find(|(k, _)| k.1 <= *s) {
                needed.insert(*k);
                snapshot_needed.insert(*k);
            }
        }
        let mut kept = VersionMap::new();
        for (k, value) in list {
            if !needed.contains(&k) {
                continue;
            }
            let expired = ttl.is_some_and(|ttl| {
                value.is_some() && k.0.saturating_add(ttl.saturating_mul(1_000_000)) <= now
            });
            if expired && !snapshot_needed.contains(&k) {
                continue;
            }
            kept.insert(k, value);
        }
        if !kept.is_empty() {
            next.insert(cell_key.clone(), kept);
        }
    }
    *model = next;
}

fn verify_temporal_model(
    db: &Database,
    model: &CellModel,
    ttl: Option<u64>,
    now: u64,
    snapshots: &BTreeMap<String, u64>,
) {
    let mut all_cells: Vec<(Vec<u8>, Vec<u8>)> = model.keys().cloned().collect();
    for r in 0..7 {
        for q in [b"c".as_slice(), b"missing".as_slice()] {
            let key = (format!("r{r}").into_bytes(), q.to_vec());
            if !all_cells.contains(&key) {
                all_cells.push(key);
            }
        }
    }
    let mut expected_scan = Vec::new();
    for (row, qual) in &all_cells {
        let cell = model.get(&(row.clone(), qual.clone()));
        assert_eq!(
            db.get("t", row, "cf_default", qual).unwrap(),
            model_visible(cell, ttl, None, None, now),
            "get {row:?}/{qual:?}"
        );
        for as_of in [0u64, 1_000_000, 2_000_000, 4_000_000, 7_000_000, 9_000_000] {
            assert_eq!(
                db.get_at("t", row, "cf_default", qual, as_of).unwrap(),
                model_visible(cell, ttl, Some(as_of), None, as_of),
                "get_at {row:?}/{qual:?} as_of {as_of}"
            );
        }
        let mut known_seqs: Vec<u64> = snapshots.values().copied().collect();
        known_seqs.push(db.applied_seq());
        known_seqs.sort_unstable();
        known_seqs.dedup();
        for known in &known_seqs {
            assert_eq!(
                db.get_as_known("t", row, "cf_default", qual, None, *known)
                    .unwrap(),
                model_visible(cell, ttl, None, Some(*known), now),
                "get_as_known {row:?}/{qual:?} seq {known}"
            );
            assert_eq!(
                db.get_as_known("t", row, "cf_default", qual, Some(1_000_000), *known)
                    .unwrap(),
                model_visible(cell, ttl, Some(1_000_000), Some(*known), 1_000_000),
                "get_as_known as_of {row:?}/{qual:?} seq {known}"
            );
            let hist = db
                .history("t", row, "cf_default", qual, Some(*known))
                .unwrap();
            let got: Vec<(u64, u64, Option<Vec<u8>>)> =
                hist.into_iter().map(|v| (v.ts, v.seq, v.value)).collect();
            assert_eq!(
                got,
                model_history(cell, Some(*known)),
                "history {row:?}/{qual:?} seq {known}"
            );
        }
        let hist = db.history("t", row, "cf_default", qual, None).unwrap();
        let got: Vec<(u64, u64, Option<Vec<u8>>)> =
            hist.into_iter().map(|v| (v.ts, v.seq, v.value)).collect();
        assert_eq!(got, model_history(cell, None), "history {row:?}/{qual:?}");
        if let Some(value) = model_visible(cell, ttl, None, None, now) {
            expected_scan.push((row.clone(), qual.clone(), value));
        }
    }
    let scan = db.scan("t", b"", None, None, None).unwrap();
    let got_scan: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)> = scan
        .into_iter()
        .map(|e| (e.row_key, e.qualifier, e.value))
        .collect();
    assert_eq!(got_scan, expected_scan);
}

#[test]
fn deterministic_fuzz_ttl_snapshot_compaction_visibility() {
    let dir = temp_test_dir("db_visibility_fuzz");
    let path = dir.join("vis.yb");
    let clock = Arc::new(LogicalClock::new(0));
    let mut schema = TableSchema::simple("t");
    schema.versions = 2;
    schema.ttl = Some(10);
    let ttl = schema.ttl;
    let mut db = open_logical(&path, clock.clone());
    db.create_table(schema).unwrap();
    let mut model: CellModel = BTreeMap::new();
    let mut snapshots: BTreeMap<String, u64> = BTreeMap::new();
    let mut rng = ModelRng(0x4242_2424_1111_7777);
    for step in 0..170u32 {
        let row = format!("r{}", rng.next() % 6).into_bytes();
        let qual = b"c".to_vec();
        let ts = (rng.next() % 9) * 1_000_000;
        if rng.next().is_multiple_of(5) {
            let res = db
                .write_batch(vec![WriteOp::Delete {
                    table: "t".into(),
                    row_key: row.clone(),
                    family: "cf_default".into(),
                    qualifier: qual.clone(),
                    ts: Some(ts),
                }])
                .unwrap();
            let seq = res[0].1;
            model
                .entry((row, qual))
                .or_default()
                .insert((ts, seq), None);
        } else {
            let value = format!("v{step}-{}", rng.next() % 1000).into_bytes();
            let seq = db
                .put_versioned("t", &row, "cf_default", &qual, ts, &value)
                .unwrap();
            model
                .entry((row, qual))
                .or_default()
                .insert((ts, seq), Some(value));
        }
        if step % 17 == 0 {
            clock.set(rng.next() % 20_000_000);
        }
        if step % 19 == 0 {
            let name = format!("s{step}");
            let seq = db.create_snapshot(&name).unwrap();
            snapshots.insert(name, seq);
        }
        if step % 37 == 0 && !snapshots.is_empty() {
            let name = snapshots.keys().next().unwrap().clone();
            db.drop_snapshot(&name).unwrap();
            snapshots.remove(&name);
        }
        if step % 13 == 0 {
            db.flush().unwrap();
        }
        if step % 23 == 0 {
            db.flush().unwrap();
            db.compact().unwrap();
            let snap_seqs: Vec<u64> = snapshots.values().copied().collect();
            model_compact(&mut model, 2, &snap_seqs, ttl, clock.now_micros());
        }
        if step % 11 == 0 {
            verify_temporal_model(&db, &model, ttl, clock.now_micros(), &snapshots);
        }
        if step == 85 {
            db.flush().unwrap();
            drop(db);
            db = open_logical(&path, clock.clone());
            verify_temporal_model(&db, &model, ttl, clock.now_micros(), &snapshots);
        }
    }
    verify_temporal_model(&db, &model, ttl, clock.now_micros(), &snapshots);
    db.flush().unwrap();
    drop(db);
    let db = open_logical(&path, clock);
    db.verify_integrity().unwrap();
    verify_temporal_model(&db, &model, ttl, db.now_micros(), &snapshots);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn memory_structures_stay_bounded_by_options_and_auto_compaction() {
    let dir = temp_test_dir("db_mem_bounds");
    let path = dir.join("bounds.yb");
    let clock = Arc::new(LogicalClock::new(100));
    struct SharedClock(Arc<LogicalClock>);
    impl Clock for SharedClock {
        fn now_micros(&self) -> u64 {
            self.0.now_micros()
        }
    }
    let opts = Options {
        auto_flush_entries: 32,
        max_changes: 64,
        ..Options::default()
    };
    let mut db = Database::open_with(
        &path,
        Box::new(StdFs::new()),
        Box::new(SharedClock(clock.clone())),
        opts,
    )
    .unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    let mut max_memtable = 0usize;
    let mut max_changes = 0usize;
    let mut max_ssts = 0usize;
    for i in 0..420 {
        let key = format!("k{i:04}").into_bytes();
        db.put("t", &key, "cf_default", b"v", b"value").unwrap();
        let stats = db.stats().unwrap();
        max_memtable = max_memtable.max(stats.memtable_entries);
        max_changes = max_changes.max(stats.changes);
        max_ssts = max_ssts.max(stats.sst_files);
    }
    assert!(max_memtable <= 32, "memtable bounded: {max_memtable}");
    assert!(max_changes <= 64, "changes bounded: {max_changes}");
    assert!(max_ssts <= 8, "auto compaction bounds SSTs: {max_ssts}");
    let stats = db.stats().unwrap();
    assert!(stats.memtable_entries <= 32);
    assert!(stats.changes <= 64);
    assert!(stats.sst_files <= 8);
    db.flush().unwrap();
    drop(db);
    let reopened = open_logical(&path, clock);
    reopened.verify_integrity().unwrap();
    assert_eq!(
        reopened.get("t", b"k0419", "cf_default", b"v").unwrap(),
        Some(b"value".to_vec())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
