use super::*;
use crate::core::clock::LogicalClock;
use crate::core::db::Options;
use crate::core::fs::{StdFs, temp_test_dir};
use std::sync::Arc;

struct SharedClock(Arc<LogicalClock>);
impl crate::core::clock::Clock for SharedClock {
    fn now_micros(&self) -> u64 {
        self.0.now_micros()
    }
}

fn open_db(path: &std::path::Path, clock: Arc<LogicalClock>) -> Database {
    Database::open_with(
        path,
        Box::new(StdFs::new()),
        Box::new(SharedClock(clock)),
        Options::default(),
    )
    .unwrap()
}

fn rows(result: ExecResult) -> QueryResult {
    match result {
        ExecResult::Rows(r) => r,
        ExecResult::Affected { .. } => panic!("expected rows"),
    }
}

#[test]
fn create_insert_select_where_order_limit() {
    let dir = temp_test_dir("sql_basic");
    let path = dir.join("x.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    execute(
        &mut db,
        "CREATE TABLE sensor_data (\n\
             device_id TEXT PRIMARY KEY,\n\
             temperature FLOAT FAMILY cf_metrics,\n\
             humidity FLOAT FAMILY cf_metrics,\n\
             raw_payload BLOB FAMILY cf_blob\n\
             ) WITH (ttl = '30d', versions = 3)",
    )
    .unwrap();
    execute(
        &mut db,
        "INSERT INTO sensor_data (device_id, temperature, humidity, raw_payload) \
             VALUES ('dev-01', 23.5, 41.0, X'0102FF'), ('dev-02', 20.0, 30.0, X'AA')",
    )
    .unwrap();
    let r = rows(
        execute(
            &mut db,
            "SELECT device_id, temperature FROM sensor_data WHERE device_id = 'dev-01'",
        )
        .unwrap(),
    );
    assert_eq!(r.columns, vec!["device_id", "temperature"]);
    assert_eq!(
        r.rows,
        vec![vec![SqlValue::Text("dev-01".into()), SqlValue::Float(23.5)]]
    );
    let r = rows(
            execute(
                &mut db,
                "SELECT device_id, temperature FROM sensor_data WHERE temperature > 20.0 ORDER BY temperature DESC LIMIT 1",
            )
            .unwrap(),
        );
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], SqlValue::Text("dev-01".into()));
    let r = rows(
        execute(
            &mut db,
            "SELECT COUNT(*), SUM(temperature) FROM sensor_data",
        )
        .unwrap(),
    );
    assert_eq!(r.columns, vec!["COUNT(*)", "SUM(temperature)"]);
    assert_eq!(r.rows, vec![vec![SqlValue::Int(2), SqlValue::Float(43.5)]]);
    execute(
        &mut db,
        "UPDATE sensor_data SET humidity = 50.0 WHERE device_id = 'dev-02'",
    )
    .unwrap();
    let r = rows(
        execute(
            &mut db,
            "SELECT humidity FROM sensor_data WHERE device_id = 'dev-02'",
        )
        .unwrap(),
    );
    assert_eq!(r.rows, vec![vec![SqlValue::Float(50.0)]]);
    execute(
        &mut db,
        "DELETE FROM sensor_data WHERE device_id = 'dev-02'",
    )
    .unwrap();
    let r = rows(execute(&mut db, "SELECT device_id FROM sensor_data").unwrap());
    assert_eq!(r.rows.len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn as_of_and_errors() {
    let dir = temp_test_dir("sql_temporal");
    let path = dir.join("t.yb");
    let clock = Arc::new(LogicalClock::new(1_000_000));
    let mut db = open_db(&path, clock.clone());
    execute(
        &mut db,
        "CREATE TABLE t (id INT PRIMARY KEY, v TEXT FAMILY f1)",
    )
    .unwrap();
    execute(&mut db, "INSERT INTO t (id, v) VALUES (1, 'a')").unwrap();
    clock.set(2_000_000);
    execute(&mut db, "INSERT INTO t (id, v) VALUES (1, 'b')").unwrap();
    let r = rows(
        execute(
            &mut db,
            "SELECT v FROM t AS OF TIMESTAMP '1970-01-01 00:00:01' WHERE id = 1",
        )
        .unwrap(),
    );
    assert_eq!(r.rows, vec![vec![SqlValue::Text("a".into())]]);
    let r = rows(execute(&mut db, "SELECT v FROM t WHERE id = 1").unwrap());
    assert_eq!(r.rows, vec![vec![SqlValue::Text("b".into())]]);
    let r = rows(execute(&mut db, "SELECT HISTORY(v) FROM t WHERE id = 1").unwrap());
    assert_eq!(r.columns, vec!["ts", "seq", "value"]);
    assert_eq!(r.rows.len(), 2);
    assert_eq!(r.rows[0][2], SqlValue::Text("b".into()));
    assert_eq!(r.rows[1][2], SqlValue::Text("a".into()));
    for id in 2..=5 {
        execute(
            &mut db,
            &format!("INSERT INTO t (id, v) VALUES ({id}, 'x{id}')"),
        )
        .unwrap();
    }
    let r = rows(
        execute(
            &mut db,
            "SELECT id FROM t WHERE id >= 2 AND id < 5 ORDER BY id",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![
            vec![SqlValue::Int(2)],
            vec![SqlValue::Int(3)],
            vec![SqlValue::Int(4)]
        ]
    );
    assert!(execute(&mut db, "SELECT nope FROM t").is_err());
    assert!(execute(&mut db, "SELECT FROM t").is_err());
    assert!(execute(&mut db, "SELECT v FROM t WHERE id = 'x'").is_err());
    assert!(execute(&mut db, "SELECT COUNT(*), v FROM t").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
