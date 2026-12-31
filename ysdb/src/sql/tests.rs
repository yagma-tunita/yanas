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

#[test]
fn insert_arity_errors_do_not_panic() {
    let dir = temp_test_dir("sql_arity");
    let path = dir.join("a.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    execute(
        &mut db,
        "CREATE TABLE t (id INT PRIMARY KEY, v TEXT, n INT)",
    )
    .unwrap();
    let e = execute(&mut db, "INSERT INTO t VALUES (1, 'x')").unwrap_err();
    assert_eq!(e.read_code(), ErrCode::SqlSemantic);
    let e = execute(&mut db, "INSERT INTO t (id, v) VALUES (1)").unwrap_err();
    assert_eq!(e.read_code(), ErrCode::SqlSemantic);
    execute(&mut db, "INSERT INTO t VALUES (1, 'x', 2)").unwrap();
    let r = rows(execute(&mut db, "SELECT id, v, n FROM t").unwrap());
    assert_eq!(
        r.rows,
        vec![vec![
            SqlValue::Int(1),
            SqlValue::Text("x".into()),
            SqlValue::Int(2)
        ]]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn historical_query_ignores_current_value_index() {
    let dir = temp_test_dir("sql_hist_idx");
    let path = dir.join("h.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock.clone());
    execute(&mut db, "CREATE TABLE t (id INT PRIMARY KEY, cat TEXT)").unwrap();
    execute(&mut db, "INSERT INTO t VALUES (1, 'a'), (2, 'b')").unwrap();
    execute(&mut db, "CREATE INDEX idx_cat ON t (cat)").unwrap();
    let before_update_seq = db.applied_seq();
    clock.set(2_000_000);
    execute(&mut db, "UPDATE t SET cat = 'b' WHERE id = 1").unwrap();
    let r = rows(execute(&mut db, "SELECT id FROM t WHERE cat = 'a' ORDER BY id").unwrap());
    assert!(r.rows.is_empty());
    let r = rows(
        execute(
            &mut db,
            &format!(
                "SELECT id FROM t AS KNOWN SEQ {before_update_seq} WHERE cat = 'a' ORDER BY id"
            ),
        )
        .unwrap(),
    );
    assert_eq!(r.rows, vec![vec![SqlValue::Int(1)]]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn statement_splitting_handles_comments_and_timestamps() {
    let stmts = split_statements(
        "-- leading; comment\nSELECT 1; -- trailing; comment\nSELECT 2 -- tail;\n",
    )
    .unwrap();
    assert_eq!(stmts.len(), 2);
    assert!(stmts[0].contains("SELECT 1"));
    assert!(stmts[1].contains("SELECT 2"));

    let dir = temp_test_dir("sql_ts");
    let path = dir.join("ts.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    execute(&mut db, "CREATE TABLE t (id INT PRIMARY KEY, v TEXT)").unwrap();
    execute(&mut db, "INSERT INTO t VALUES (1, 'a')").unwrap();
    execute(
        &mut db,
        "SELECT v FROM t AS OF TIMESTAMP '2020-02-29 12:00:00.5'",
    )
    .unwrap();
    let e = execute(
        &mut db,
        "SELECT v FROM t AS OF TIMESTAMP '2020-02-30 00:00:00'",
    )
    .unwrap_err();
    assert_eq!(e.read_code(), ErrCode::SqlSyntax);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn group_by_having_order_and_index_queries() {
    let dir = temp_test_dir("sql_group");
    let path = dir.join("g.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    for stmt in [
        "CREATE TABLE s (id INT PRIMARY KEY, cat TEXT, price INT)",
        "INSERT INTO s VALUES (1,'a',10),(2,'a',20),(3,'b',5)",
        "CREATE INDEX idx_cat ON s (cat)",
    ] {
        execute(&mut db, stmt).unwrap();
    }
    let r = rows(
        execute(
            &mut db,
            "SELECT cat, COUNT(*), SUM(price) FROM s GROUP BY cat HAVING COUNT(*) > 1 ORDER BY cat DESC",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![vec![
            SqlValue::Text("a".into()),
            SqlValue::Int(2),
            SqlValue::Int(30)
        ]]
    );
    let r = rows(execute(&mut db, "SELECT id FROM s WHERE cat = 'a' ORDER BY id").unwrap());
    assert_eq!(r.rows, vec![vec![SqlValue::Int(1)], vec![SqlValue::Int(2)]]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn sql_ddl_if_exists_snapshots_and_errors() {
    let dir = temp_test_dir("sql_ddl");
    let path = dir.join("d.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    execute(
        &mut db,
        "CREATE TABLE IF NOT EXISTS t (id INT PRIMARY KEY, cat TEXT, n INT)",
    )
    .unwrap();
    execute(
        &mut db,
        "CREATE TABLE IF NOT EXISTS t (id INT PRIMARY KEY, cat TEXT, n INT)",
    )
    .unwrap();
    assert!(matches!(
        execute(&mut db, "CREATE TABLE t (id INT PRIMARY KEY)")
            .unwrap_err()
            .read_code(),
        ErrCode::Exists
    ));
    execute(&mut db, "INSERT INTO t VALUES (1, 'a', 1)").unwrap();
    execute(&mut db, "CREATE INDEX IF NOT EXISTS idx ON t (cat)").unwrap();
    execute(&mut db, "CREATE INDEX IF NOT EXISTS idx ON t (cat)").unwrap();
    assert_eq!(
        execute(&mut db, "CREATE INDEX idx ON t (cat)")
            .unwrap_err()
            .read_code(),
        ErrCode::Exists
    );
    execute(&mut db, "DROP INDEX IF EXISTS missing ON t").unwrap();
    execute(&mut db, "DROP INDEX IF EXISTS idx ON t").unwrap();
    execute(&mut db, "DROP INDEX IF EXISTS idx ON t").unwrap();
    assert_eq!(
        execute(&mut db, "DROP INDEX missing ON t")
            .unwrap_err()
            .read_code(),
        ErrCode::NotFound
    );
    execute(&mut db, "CREATE SNAPSHOT s1").unwrap();
    assert_eq!(
        execute(&mut db, "CREATE SNAPSHOT s1")
            .unwrap_err()
            .read_code(),
        ErrCode::Exists
    );
    execute(&mut db, "DROP SNAPSHOT s1").unwrap();
    assert_eq!(
        execute(&mut db, "DROP SNAPSHOT s1")
            .unwrap_err()
            .read_code(),
        ErrCode::NotFound
    );
    execute(&mut db, "DROP TABLE IF EXISTS missing").unwrap();
    execute(&mut db, "DROP TABLE IF EXISTS t").unwrap();
    execute(&mut db, "DROP TABLE IF EXISTS t").unwrap();
    assert_eq!(
        execute(&mut db, "SELECT * FROM t").unwrap_err().read_code(),
        ErrCode::SqlSemantic
    );
    for bad in [
        "CREATE TABLE nopk (id INT)",
        "CREATE TABLE dup (id INT PRIMARY KEY, id INT)",
        "CREATE TABLE dup_pk (id INT PRIMARY KEY, n INT PRIMARY KEY)",
        "CREATE TABLE badpk (id FLOAT PRIMARY KEY)",
        "CREATE TABLE badpk2 (id INT, PRIMARY KEY (nope))",
        "CREATE TABLE badtype (id INT PRIMARY KEY, x BOOL)",
        "CREATE TABLE badopt (id INT PRIMARY KEY) WITH (foo = 1)",
        "CREATE TABLE badttl (id INT PRIMARY KEY) WITH (ttl = '1y')",
        "CREATE TABLE badttl2 (id INT PRIMARY KEY) WITH (ttl = 5)",
        "CREATE TABLE badver (id INT PRIMARY KEY) WITH (versions = 0)",
        "CREATE TABLE huge_ttl (id INT PRIMARY KEY) WITH (ttl = '18446744073709551615d')",
    ] {
        let err = execute(&mut db, bad).unwrap_err();
        assert!(
            matches!(err.read_code(), ErrCode::SqlSemantic | ErrCode::SqlSyntax),
            "{bad}: {err}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn sql_predicates_like_in_between_or_and_nulls() {
    let dir = temp_test_dir("sql_preds");
    let path = dir.join("p.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    execute(
        &mut db,
        "CREATE TABLE t (id INT PRIMARY KEY, name TEXT, score FLOAT, n INT)",
    )
    .unwrap();
    execute(
        &mut db,
        "INSERT INTO t VALUES (1,'alice',9.5,10),(2,'alicia',8.0,20),(3,'bob',7.5,30),(4,'carol',6.0,20),(5,'dave',5.0,40)",
    )
    .unwrap();
    let ids = |sql: &str, db: &mut Database| -> Vec<i64> {
        let r = rows(execute(db, sql).unwrap());
        r.rows
            .into_iter()
            .map(|row| match row[0] {
                SqlValue::Int(v) => v,
                ref other => panic!("expected id, got {other:?}"),
            })
            .collect()
    };
    assert_eq!(
        ids("SELECT id FROM t WHERE name LIKE 'a%' ORDER BY id", &mut db),
        vec![1, 2]
    );
    assert_eq!(
        ids(
            "SELECT id FROM t WHERE name LIKE 'a_ice' ORDER BY id",
            &mut db
        ),
        vec![1]
    );
    assert_eq!(
        ids(
            "SELECT id FROM t WHERE score > 6.0 AND score <= 8.0 ORDER BY score DESC",
            &mut db
        ),
        vec![2, 3]
    );
    assert_eq!(
        ids(
            "SELECT id FROM t WHERE n IN (10, 30, 50) ORDER BY id",
            &mut db
        ),
        vec![1, 3]
    );
    assert_eq!(
        ids(
            "SELECT id FROM t WHERE n BETWEEN 15 AND 25 ORDER BY id",
            &mut db
        ),
        vec![2, 4]
    );
    assert_eq!(
        ids(
            "SELECT id FROM t WHERE name = 'bob' OR n = 40 ORDER BY id",
            &mut db
        ),
        vec![3, 5]
    );
    assert_eq!(
        ids(
            "SELECT id FROM t WHERE name != 'bob' AND id > 2 ORDER BY id",
            &mut db
        ),
        vec![4, 5]
    );
    assert_eq!(
        ids("SELECT id FROM t WHERE score = 8 ORDER BY id", &mut db),
        vec![2]
    );
    assert!(ids("SELECT id FROM t WHERE name = 'missing'", &mut db).is_empty());
    assert_eq!(
        ids("SELECT id FROM t ORDER BY n DESC, id ASC", &mut db),
        vec![5, 3, 2, 4, 1]
    );
    assert_eq!(
        ids("SELECT id FROM t ORDER BY id ASC LIMIT 2", &mut db),
        vec![1, 2]
    );
    assert!(ids("SELECT id FROM t LIMIT 0", &mut db).is_empty());
    assert_eq!(
        execute(&mut db, "SELECT id FROM t WHERE n LIKE '1%'")
            .unwrap_err()
            .read_code(),
        ErrCode::TypeMismatch
    );
    execute(&mut db, "CREATE TABLE u (id INT PRIMARY KEY, x INT)").unwrap();
    execute(&mut db, "INSERT INTO u (id) VALUES (1), (2)").unwrap();
    execute(&mut db, "INSERT INTO u VALUES (3, 1)").unwrap();
    let r = rows(execute(&mut db, "SELECT id, x FROM u ORDER BY x ASC, id DESC").unwrap());
    assert_eq!(
        r.rows,
        vec![
            vec![SqlValue::Int(2), SqlValue::Null],
            vec![SqlValue::Int(1), SqlValue::Null],
            vec![SqlValue::Int(3), SqlValue::Int(1)],
        ]
    );
    assert_eq!(
        ids(
            "SELECT id FROM t WHERE id <> 2 AND name LIKE 'b_b' ORDER BY id",
            &mut db
        ),
        vec![3]
    );
    // Lowercase keywords, table-level PRIMARY KEY and comments.
    execute(
        &mut db,
        "-- table constraint form\ncreate table lower_pk (id int, v text, primary key (id))",
    )
    .unwrap();
    execute(
        &mut db,
        "insert into lower_pk (id, v) values (1, 'a'), (2, 'b')",
    )
    .unwrap();
    let r = rows(execute(&mut db, "select v from lower_pk where id = 2;").unwrap());
    assert_eq!(r.rows, vec![vec![SqlValue::Text("b".into())]]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn sql_aggregates_group_having_min_max_and_empty() {
    let dir = temp_test_dir("sql_agg");
    let path = dir.join("a.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    execute(
        &mut db,
        "CREATE TABLE t (id INT PRIMARY KEY, name TEXT, score FLOAT, n INT)",
    )
    .unwrap();
    execute(
        &mut db,
        "INSERT INTO t VALUES (1,'alice',9.5,10),(2,'alicia',8.0,20),(3,'bob',7.5,30),(4,'carol',6.0,20),(5,'dave',5.0,40)",
    )
    .unwrap();
    let r = rows(
        execute(
            &mut db,
            "SELECT COUNT(*), SUM(n), MIN(score), MAX(name) FROM t",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![vec![
            SqlValue::Int(5),
            SqlValue::Int(120),
            SqlValue::Float(5.0),
            SqlValue::Text("dave".into())
        ]]
    );
    let r = rows(
        execute(
            &mut db,
            "SELECT COUNT(*), SUM(n), MIN(n), MAX(n) FROM t WHERE id = 999",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![vec![
            SqlValue::Int(0),
            SqlValue::Int(0),
            SqlValue::Null,
            SqlValue::Null
        ]]
    );
    let r = rows(
        execute(
            &mut db,
            "SELECT n, COUNT(*), SUM(score) FROM t GROUP BY n HAVING COUNT(*) >= 1 ORDER BY n DESC",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![
            vec![SqlValue::Int(40), SqlValue::Int(1), SqlValue::Float(5.0)],
            vec![SqlValue::Int(30), SqlValue::Int(1), SqlValue::Float(7.5)],
            vec![SqlValue::Int(20), SqlValue::Int(2), SqlValue::Float(14.0)],
            vec![SqlValue::Int(10), SqlValue::Int(1), SqlValue::Float(9.5)],
        ]
    );
    let r = rows(
        execute(
            &mut db,
            "SELECT n, COUNT(*), SUM(score) FROM t GROUP BY n HAVING COUNT(*) > 1",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![vec![
            SqlValue::Int(20),
            SqlValue::Int(2),
            SqlValue::Float(14.0)
        ]]
    );
    let r = rows(
        execute(
            &mut db,
            "SELECT name, COUNT(*) FROM t GROUP BY name, n HAVING MIN(score) >= 7.0 ORDER BY name ASC",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![
            vec![SqlValue::Text("alice".into()), SqlValue::Int(1)],
            vec![SqlValue::Text("alicia".into()), SqlValue::Int(1)],
            vec![SqlValue::Text("bob".into()), SqlValue::Int(1)],
        ]
    );
    for bad in [
        "SELECT n, COUNT(*) FROM t HAVING COUNT(*) > 1",
        "SELECT n, COUNT(*) FROM t GROUP BY n ORDER BY score",
        "SELECT COUNT(n) FROM t",
        "SELECT SUM(name) FROM t",
        "SELECT COUNT(*), n FROM t",
        "SELECT name FROM t GROUP BY n",
    ] {
        assert!(execute(&mut db, bad).is_err(), "{bad}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn sql_temporal_snapshot_history_errors_and_ttl() {
    let dir = temp_test_dir("sql_snap");
    let path = dir.join("s.yb");
    let clock = Arc::new(LogicalClock::new(1_000_000));
    let mut db = open_db(&path, clock.clone());
    execute(
        &mut db,
        "CREATE TABLE t (id INT PRIMARY KEY, v TEXT, n INT)",
    )
    .unwrap();
    execute(&mut db, "INSERT INTO t VALUES (1, 'a', 1)").unwrap();
    clock.set(2_000_000);
    execute(&mut db, "INSERT INTO t VALUES (1, 'b', 2), (2, 'c', 3)").unwrap();
    execute(&mut db, "CREATE SNAPSHOT snap1").unwrap();
    let snap_seq = db.snapshot_seq("snap1").unwrap();
    clock.set(3_000_000);
    execute(&mut db, "UPDATE t SET v = 'c2', n = 4 WHERE id = 1").unwrap();
    execute(&mut db, "INSERT INTO t VALUES (3, 'd', 5)").unwrap();
    let r = rows(execute(&mut db, "SELECT id, v FROM t ORDER BY id").unwrap());
    assert_eq!(
        r.rows,
        vec![
            vec![SqlValue::Int(1), SqlValue::Text("c2".into())],
            vec![SqlValue::Int(2), SqlValue::Text("c".into())],
            vec![SqlValue::Int(3), SqlValue::Text("d".into())],
        ]
    );
    let r = rows(
        execute(
            &mut db,
            "SELECT id, v FROM t AS OF SNAPSHOT snap1 ORDER BY id",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![
            vec![SqlValue::Int(1), SqlValue::Text("b".into())],
            vec![SqlValue::Int(2), SqlValue::Text("c".into())],
        ]
    );
    let r = rows(
        execute(
            &mut db,
            &format!("SELECT id, v FROM t AS KNOWN SEQ {snap_seq} ORDER BY id"),
        )
        .unwrap(),
    );
    assert_eq!(r.rows.len(), 2);
    assert_eq!(r.rows[0][1], SqlValue::Text("b".into()));
    let r = rows(
        execute(
            &mut db,
            "SELECT id, v FROM t AS OF TIMESTAMP '1970-01-01 00:00:01' ORDER BY id",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![vec![SqlValue::Int(1), SqlValue::Text("a".into())]]
    );
    let r = rows(execute(&mut db, "SELECT HISTORY(v) FROM t WHERE id = 1").unwrap());
    assert_eq!(r.rows.len(), 3);
    assert_eq!(r.rows[0][2], SqlValue::Text("c2".into()));
    assert_eq!(r.rows[1][2], SqlValue::Text("b".into()));
    assert_eq!(r.rows[2][2], SqlValue::Text("a".into()));
    for bad in [
        "SELECT HISTORY(v) FROM t AS OF TIMESTAMP '1970-01-01 00:00:01' WHERE id = 1",
        "SELECT HISTORY(v) FROM t",
        "SELECT HISTORY(v), n FROM t WHERE id = 1",
        "SELECT v FROM t AS OF SNAPSHOT snap1 AS KNOWN SEQ 1",
        "SELECT v FROM t AS OF SNAPSHOT nope",
        "SELECT v FROM t AS OF TIMESTAMP '2020-02-30 00:00:00'",
        "SELECT v FROM t AS OF TIMESTAMP 'bad'",
        "SELECT v FROM t AS KNOWN SEQ -1",
    ] {
        assert!(execute(&mut db, bad).is_err(), "{bad}");
    }
    execute(&mut db, "DROP SNAPSHOT snap1").unwrap();
    assert_eq!(
        execute(&mut db, "SELECT v FROM t AS OF SNAPSHOT snap1")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic
    );
    execute(
        &mut db,
        "CREATE TABLE exp (id INT PRIMARY KEY, v TEXT) WITH (ttl = '1s', versions = 2)",
    )
    .unwrap();
    clock.set(4_000_000);
    execute(&mut db, "INSERT INTO exp VALUES (1, 'x')").unwrap();
    clock.set(5_500_000);
    let r = rows(execute(&mut db, "SELECT v FROM exp").unwrap());
    assert!(r.rows.is_empty());
    let r = rows(
        execute(
            &mut db,
            "SELECT v FROM exp AS OF TIMESTAMP '1970-01-01 00:00:04.5'",
        )
        .unwrap(),
    );
    assert_eq!(r.rows, vec![vec![SqlValue::Text("x".into())]]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn sql_types_escapes_update_delete_and_clauses() {
    let dir = temp_test_dir("sql_types");
    let path = dir.join("ty.yb");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    execute(
        &mut db,
        "CREATE TABLE t (id INT PRIMARY KEY, name TEXT, score FLOAT, raw BLOB)",
    )
    .unwrap();
    execute(
        &mut db,
        "INSERT INTO t (id, name) VALUES (1, 'it''s ok'), (2, 'two')",
    )
    .unwrap();
    execute(&mut db, "INSERT INTO t VALUES (3, 'z', 3, X'00FF10')").unwrap();
    let r = rows(execute(&mut db, "SELECT * FROM t ORDER BY id").unwrap());
    assert_eq!(r.columns, vec!["id", "name", "score", "raw"]);
    assert_eq!(
        r.rows[0],
        vec![
            SqlValue::Int(1),
            SqlValue::Text("it's ok".into()),
            SqlValue::Null,
            SqlValue::Null
        ]
    );
    assert_eq!(
        r.rows[2],
        vec![
            SqlValue::Int(3),
            SqlValue::Text("z".into()),
            SqlValue::Float(3.0),
            SqlValue::Blob(vec![0x00, 0xFF, 0x10])
        ]
    );
    // INSERT on an existing key is a per-column upsert: omitted columns stay.
    execute(&mut db, "INSERT INTO t (id, name) VALUES (3, 'z2')").unwrap();
    let r = rows(execute(&mut db, "SELECT name, score, raw FROM t WHERE id = 3").unwrap());
    assert_eq!(
        r.rows,
        vec![vec![
            SqlValue::Text("z2".into()),
            SqlValue::Float(3.0),
            SqlValue::Blob(vec![0x00, 0xFF, 0x10])
        ]]
    );
    let res = execute(
        &mut db,
        "UPDATE t SET score = 4, raw = X'AB' WHERE id = 1 OR id = 2",
    )
    .unwrap();
    assert_eq!(res, ExecResult::Affected { rows: 2 });
    let r = rows(
        execute(
            &mut db,
            "SELECT id, score, raw FROM t WHERE id IN (1,2) ORDER BY id",
        )
        .unwrap(),
    );
    assert_eq!(
        r.rows,
        vec![
            vec![
                SqlValue::Int(1),
                SqlValue::Float(4.0),
                SqlValue::Blob(vec![0xAB])
            ],
            vec![
                SqlValue::Int(2),
                SqlValue::Float(4.0),
                SqlValue::Blob(vec![0xAB])
            ],
        ]
    );
    assert_eq!(
        execute(&mut db, "UPDATE t SET score = 1, score = 2 WHERE id = 1")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic
    );
    assert_eq!(
        execute(&mut db, "UPDATE t SET id = 9 WHERE id = 1")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic
    );
    assert_eq!(
        execute(&mut db, "UPDATE t SET nope = 1 WHERE id = 1")
            .unwrap_err()
            .read_code(),
        ErrCode::SqlSemantic
    );
    assert_eq!(
        execute(&mut db, "UPDATE t SET score = 'x' WHERE id = 1")
            .unwrap_err()
            .read_code(),
        ErrCode::TypeMismatch
    );
    let res = execute(&mut db, "DELETE FROM t WHERE raw = X'AB'").unwrap();
    assert_eq!(res, ExecResult::Affected { rows: 2 });
    let r = rows(execute(&mut db, "SELECT id FROM t").unwrap());
    assert_eq!(r.rows, vec![vec![SqlValue::Int(3)]]);
    let res = execute(&mut db, "DELETE FROM t").unwrap();
    assert_eq!(res, ExecResult::Affected { rows: 1 });
    for bad in [
        "INSERT INTO t VALUES (1, 'a')",
        "INSERT INTO t (id, nope) VALUES (1, 'a')",
        "INSERT INTO t (id, id) VALUES (1, 2)",
        "INSERT INTO t (name) VALUES ('a')",
        "INSERT INTO t VALUES ('x', 'a', 1.0, X'00')",
        "INSERT INTO t VALUES (1, 5, 1.0, X'00')",
        "INSERT INTO t VALUES (1, 'a', 'x', X'00')",
        "INSERT INTO t VALUES (1, 'a', 1.0, 'x')",
        "INSERT INTO t VALUES (1, 'a', 1.0, X'0')",
    ] {
        assert!(execute(&mut db, bad).is_err(), "{bad}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

struct FuzzRng(u64);
impl FuzzRng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn deterministic_fuzz_sql_parser_and_executor_never_panic() {
    let dir = temp_test_dir("sql_fuzz");
    let path = dir.join("f.db");
    let clock = Arc::new(LogicalClock::new(1_000));
    let mut db = open_db(&path, clock);
    execute(
        &mut db,
        "CREATE TABLE t (id INT PRIMARY KEY, name TEXT, n INT, b BLOB)",
    )
    .unwrap();
    execute(&mut db, "INSERT INTO t VALUES (1, 'a', 10, X'00FF')").unwrap();
    execute(&mut db, "UPDATE t SET n = 11 WHERE id = 1").unwrap();
    execute(&mut db, "CREATE INDEX idx ON t (name)").unwrap();
    let mut rng = FuzzRng(0x5eed_1234_abcd_9876);
    let alphabet: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 \t\n'\"()*,;.=!<>+-_%/\\é中\0".chars().collect();
    for _ in 0..1500 {
        let len = (rng.next() as usize) % 64;
        let s: String = (0..len)
            .map(|_| alphabet[(rng.next() as usize) % alphabet.len()])
            .collect();
        let _ = split_statements(&s);
        let _ = execute(&mut db, &s);
    }
    let seeds = [
        "SELECT * FROM t WHERE id = 1 ORDER BY name DESC LIMIT 2",
        "INSERT INTO t (id, name) VALUES (2, 'b'), (3, 'c')",
        "SELECT COUNT(*), SUM(n), MIN(name), MAX(n) FROM t GROUP BY name HAVING COUNT(*) >= 1",
        "SELECT id FROM t WHERE name LIKE 'a%' OR n BETWEEN 1 AND 20",
        "UPDATE t SET n = 5 WHERE id IN (1, 2)",
        "DELETE FROM t WHERE id = 3",
        "SELECT HISTORY(n) FROM t WHERE id = 1",
        "SELECT * FROM t AS OF TIMESTAMP '1970-01-01 00:00:01' AS KNOWN SEQ 4",
        "CREATE TABLE IF NOT EXISTS t (id INT PRIMARY KEY)",
        "DROP INDEX IF EXISTS idx ON t",
    ];
    for seed in seeds {
        let chars: Vec<char> = seed.chars().collect();
        for _ in 0..120 {
            let mut mutated = chars.clone();
            let op = rng.next() % 3;
            if op == 0 && !mutated.is_empty() {
                let pos = (rng.next() as usize) % mutated.len();
                mutated.remove(pos);
            } else if op == 1 && !mutated.is_empty() {
                let pos = (rng.next() as usize) % mutated.len();
                mutated[pos] = alphabet[(rng.next() as usize) % alphabet.len()];
            } else {
                let pos = (rng.next() as usize) % (mutated.len() + 1);
                mutated.insert(pos, alphabet[(rng.next() as usize) % alphabet.len()]);
            }
            let sql: String = mutated.into_iter().collect();
            let _ = split_statements(&sql);
            let _ = execute(&mut db, &sql);
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
