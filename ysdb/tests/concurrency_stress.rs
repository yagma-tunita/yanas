use std::collections::BTreeMap;
use std::sync::{Arc, Barrier, RwLock};
use ysdb::core::catalog::TableSchema;
use ysdb::core::clock::LogicalClock;
use ysdb::core::db::{Database, Options};
use ysdb::core::fs::temp_test_dir;

struct SharedClock(Arc<LogicalClock>);
impl ysdb::core::clock::Clock for SharedClock {
    fn now_micros(&self) -> u64 {
        self.0.now_micros()
    }
}

fn open_shared(path: &std::path::Path, clock: Arc<LogicalClock>) -> Database {
    Database::open_with(
        path,
        Box::new(ysdb::core::fs::StdFs::new()),
        Box::new(SharedClock(clock)),
        Options::default(),
    )
    .unwrap()
}

#[test]
fn concurrent_readers_with_writer_flush_and_compaction() {
    let dir = temp_test_dir("conc_stress");
    let path = dir.join("stress.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut schema = TableSchema::simple("t");
    schema.versions = 3;
    {
        let mut db = open_shared(&path, clock.clone());
        db.create_table(schema).unwrap();
        db.put("t", b"row-00", "cf_default", b"v", b"v-init")
            .unwrap();
        db.flush().unwrap();
    }
    let db = Arc::new(RwLock::new(open_shared(&path, clock.clone())));
    let barrier = Arc::new(Barrier::new(6));
    let mut readers = Vec::new();
    for tid in 0..5 {
        let shared = db.clone();
        let barrier = barrier.clone();
        readers.push(std::thread::spawn(move || {
            barrier.wait();
            for iter in 0..350usize {
                let key = format!("row-{:02}", (iter + tid * 7) % 24).into_bytes();
                {
                    let r = shared.read().unwrap();
                    let got = r.get("t", &key, "cf_default", b"v").unwrap();
                    if let Some(v) = got {
                        assert!(
                            v.starts_with(b"v-"),
                            "reader {tid} iter {iter} saw invalid value {v:?}"
                        );
                    }
                    let known = r.applied_seq();
                    let _ = r
                        .get_as_known("t", &key, "cf_default", b"v", None, known)
                        .unwrap();
                    if iter % 9 == 0 {
                        let stats = r.stats().unwrap();
                        assert_eq!(stats.tables, 1);
                    }
                }
                if iter % 11 == tid {
                    let r = shared.read().unwrap();
                    let rows = r.scan("t", b"row-", None, None, None).unwrap();
                    for row in &rows {
                        assert!(row.row_key.starts_with(b"row-"));
                        assert!(row.value.starts_with(b"v-"));
                    }
                }
            }
        }));
    }
    let writer = {
        let shared = db.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            let mut expected: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
            for i in 0..260usize {
                let key = format!("row-{:02}", i % 24).into_bytes();
                let value = format!("v-{i}").into_bytes();
                {
                    let mut w = shared.write().unwrap();
                    w.put("t", &key, "cf_default", b"v", &value).unwrap();
                    expected.insert(key, value);
                }
                if i % 17 == 0 {
                    let mut w = shared.write().unwrap();
                    w.flush().unwrap();
                }
                if i % 41 == 0 {
                    let mut w = shared.write().unwrap();
                    w.compact().unwrap();
                }
                if i % 23 == 0 {
                    let mut w = shared.write().unwrap();
                    let _ = w.create_snapshot(&format!("s{i}"));
                }
                if i % 53 == 0 {
                    let mut w = shared.write().unwrap();
                    let names: Vec<String> = w.snapshots().keys().cloned().collect();
                    if names.len() > 2 {
                        let _ = w.drop_snapshot(&names[0]);
                    }
                }
            }
            let mut w = shared.write().unwrap();
            w.flush().unwrap();
            w.compact().unwrap();
            expected
        })
    };
    let expected = writer.join().expect("writer thread");
    for h in readers {
        h.join().expect("reader thread");
    }
    {
        let mut w = db.write().unwrap();
        w.flush().unwrap();
        w.verify_integrity().unwrap();
    }
    drop(db);
    let reopened = Database::open(&path).unwrap();
    reopened.verify_integrity().unwrap();
    for (k, v) in &expected {
        assert_eq!(
            reopened.get("t", k, "cf_default", b"v").unwrap().as_ref(),
            Some(v),
            "key {k:?}"
        );
    }
    drop(reopened);
    let _ = std::fs::remove_dir_all(&dir);
}
