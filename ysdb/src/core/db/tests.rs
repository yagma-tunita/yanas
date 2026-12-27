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
    let sst = dir.join("crash.yb.sst.1");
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
        let mut db = open_logical(&path, clock.clone());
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
        assert!(db.log_segments().unwrap().len() >= 1);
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
        let mut opts = Options::default();
        opts.auto_flush_entries = 4;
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
