use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;
use ysdb::core::catalog::TableSchema;
use ysdb::core::db::Database;
use ysdb::core::fs::temp_test_dir;

fn wait_for_listen(child: &mut std::process::Child) -> String {
    let stdout = child.stdout.take().expect("server stdout piped");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let res = reader.read_line(&mut line).map(|_| line);
        let _ = tx.send(res);
    });
    let line = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("timed out waiting for server startup")
        .expect("failed to read server stdout");
    line.trim()
        .strip_prefix("listening on ")
        .unwrap_or_else(|| panic!("unexpected server line: {line:?}"))
        .to_string()
}

struct ChildGuard(Option<std::process::Child>);

impl ChildGuard {
    fn new(child: std::process::Child) -> Self {
        Self(Some(child))
    }

    fn child(&mut self) -> &mut std::process::Child {
        self.0.as_mut().expect("child already stopped")
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn stop(child: &mut ChildGuard) {
    child.stop();
}

#[test]
fn cli_one_shot_sql_reports_errors() {
    let dir = temp_test_dir("cli_sql");
    let db_path = dir.join("cli.yb");
    let bin = env!("CARGO_BIN_EXE_ysdb");
    let ok = Command::new(bin)
        .arg(&db_path)
        .arg("-c")
        .arg("CREATE TABLE t (id INT PRIMARY KEY, v TEXT); INSERT INTO t VALUES (1, 'a'); SELECT v FROM t")
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(String::from_utf8_lossy(&ok.stdout).contains('a'));

    let bad = Command::new(bin)
        .arg(&db_path)
        .arg("-c")
        .arg("SELECT nope FROM t")
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("SQL_SEMANTIC"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_version_help_and_demo_check_logs() {
    let bin = env!("CARGO_BIN_EXE_ysdb");
    let version = Command::new(bin).arg("--version").output().unwrap();
    assert!(version.status.success());
    let vout = String::from_utf8_lossy(&version.stdout);
    assert_eq!(vout.trim(), format!("ysdb {}", env!("CARGO_PKG_VERSION")));
    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let hout = String::from_utf8_lossy(&help.stdout);
    for word in [
        "demo",
        "check",
        "stats",
        "gc",
        "flush",
        "compact",
        "topology",
        "logs",
        "branch",
        "backup",
        "sync",
        "serve",
        "pull",
        "prune",
        "bench",
        "--version",
    ] {
        assert!(hout.contains(word), "help missing {word}");
    }

    let dir = temp_test_dir("cli_demo");
    let db_path = dir.join("demo.yb");
    let demo = Command::new(bin)
        .arg("demo")
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(
        demo.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&demo.stderr)
    );
    let out = String::from_utf8_lossy(&demo.stdout);
    assert!(out.contains("alice"), "{out}");
    assert!(out.contains("OK"), "{out}");
    assert!(db_path.exists());

    let check = Command::new(bin)
        .arg("check")
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(check.status.success());
    let cout = String::from_utf8_lossy(&check.stdout);
    assert!(cout.contains("OK:"), "{cout}");
    assert!(cout.contains("tables=1"), "{cout}");

    let logs = Command::new(bin)
        .arg("logs")
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(logs.status.success());
    let lout = String::from_utf8_lossy(&logs.stdout);
    assert!(lout.contains("applied_seq="));
    assert!(lout.contains(".log"));

    let stats = Command::new(bin)
        .arg("stats")
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(stats.status.success());
    let sout = String::from_utf8_lossy(&stats.stdout);
    assert!(sout.contains("tables=1"), "{sout}");
    assert!(sout.contains("applied_seq="), "{sout}");

    let gc = Command::new(bin).arg("gc").arg(&db_path).output().unwrap();
    assert!(gc.status.success());
    assert!(String::from_utf8_lossy(&gc.stdout).contains("reclaimed"));

    let flush = Command::new(bin)
        .arg("flush")
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(flush.status.success());
    assert!(String::from_utf8_lossy(&flush.stdout).contains("flushed"));
    let compact = Command::new(bin)
        .arg("compact")
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(compact.status.success());
    assert!(String::from_utf8_lossy(&compact.stdout).contains("compacted"));

    let topo = Command::new(bin)
        .arg("topology")
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(topo.status.success());
    assert!(String::from_utf8_lossy(&topo.stdout).contains("no topology configured"));

    let bad_path = dir.join("bad.yb");
    std::fs::write(&bad_path, b"this is not a ysdb file").unwrap();
    let bad_check = Command::new(bin)
        .arg("check")
        .arg(&bad_path)
        .output()
        .unwrap();
    assert!(!bad_check.status.success());
    assert!(String::from_utf8_lossy(&bad_check.stderr).contains("CORRUPT"));
    let missing = dir.join("missing.yb");
    let missing_check = Command::new(bin)
        .arg("check")
        .arg(&missing)
        .output()
        .unwrap();
    assert!(!missing_check.status.success());
    assert!(!missing.exists());
    assert!(!dir.join("missing.yb.lock").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_repl_commands_and_default_database() {
    let bin = env!("CARGO_BIN_EXE_ysdb");
    let dir = temp_test_dir("cli_repl");
    let db_path = dir.join("repl.yb");
    let mut child = Command::new(bin)
        .arg(&db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(
                b".help\n.tables\nCREATE TABLE r (id INT PRIMARY KEY, v TEXT);\n\
                  INSERT INTO r VALUES (1, 'repl-value');\n.tables\n.schema r\n\
                  .flush\nSELECT v FROM r;\n.quit\n",
            )
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("usage:"), "{stdout}");
    assert!(stdout.contains("TABLE r"), "{stdout}");
    assert!(stdout.contains("flushed"), "{stdout}");
    assert!(stdout.contains("repl-value"), "{stdout}");

    let default_dir = dir.join("default");
    std::fs::create_dir_all(&default_dir).unwrap();
    let mut child = Command::new(bin)
        .current_dir(&default_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b".quit\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(default_dir.join("ysdb.yb").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_backup_branch_sync_and_prune() {
    let bin = env!("CARGO_BIN_EXE_ysdb");
    let dir = temp_test_dir("cli_ops");
    let src = dir.join("src.yb");
    let seq_v1;
    {
        let mut db = Database::open(&src).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        seq_v1 = db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap().1;
        db.put("t", b"r1", "cf_default", b"c", b"v2").unwrap();
        db.put("t", b"r2", "cf_default", b"c", b"v2b").unwrap();
        db.flush().unwrap();
    }
    let bak = dir.join("bak.yb");
    let backup = Command::new(bin)
        .args(["backup", src.to_str().unwrap(), bak.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        backup.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&backup.stderr)
    );
    assert!(String::from_utf8_lossy(&backup.stdout).contains("backup written"));
    {
        let db = Database::open(&bak).unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v2".to_vec())
        );
        db.verify_integrity().unwrap();
    }
    let backup_again = Command::new(bin)
        .args(["backup", src.to_str().unwrap(), bak.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!backup_again.status.success());

    let branch = dir.join("branch.yb");
    let branched = Command::new(bin)
        .args([
            "branch",
            src.to_str().unwrap(),
            branch.to_str().unwrap(),
            &seq_v1.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        branched.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&branched.stderr)
    );
    let bout = String::from_utf8_lossy(&branched.stdout);
    assert!(bout.contains("branched at seq="), "{bout}");
    {
        let db = Database::open(&branch).unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v1".to_vec())
        );
        assert_eq!(db.get("t", b"r2", "cf_default", b"c").unwrap(), None);
    }

    let dst = dir.join("dst.yb");
    let synced = Command::new(bin)
        .args(["sync", src.to_str().unwrap(), dst.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        synced.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&synced.stderr)
    );
    assert!(String::from_utf8_lossy(&synced.stdout).contains("synced"));
    {
        let db = Database::open(&dst).unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v2".to_vec())
        );
        assert_eq!(
            db.get("t", b"r2", "cf_default", b"c").unwrap(),
            Some(b"v2b".to_vec())
        );
    }
    let dst_partial = dir.join("dst_partial.yb");
    let partial = Command::new(bin)
        .args([
            "sync",
            src.to_str().unwrap(),
            dst_partial.to_str().unwrap(),
            &seq_v1.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        partial.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&partial.stderr)
    );
    {
        let db = Database::open(&dst_partial).unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v1".to_vec())
        );
        assert_eq!(db.get("t", b"r2", "cf_default", b"c").unwrap(), None);
    }

    // Produce multiple durable log segments, then prune old ones.
    let prune_db = dir.join("prune.yb");
    let before;
    {
        let mut db = Database::open(&prune_db).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
        db.flush().unwrap();
        db.put("t", b"r2", "cf_default", b"c", b"v2").unwrap();
        db.flush().unwrap();
        before = db.applied_seq() + 1;
    }
    let pruned = Command::new(bin)
        .args(["prune", prune_db.to_str().unwrap(), &before.to_string()])
        .output()
        .unwrap();
    assert!(
        pruned.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pruned.stderr)
    );
    let pout = String::from_utf8_lossy(&pruned.stdout);
    assert!(pout.contains("pruned"), "{pout}");
    let logs = Command::new(bin)
        .args(["logs", prune_db.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(logs.status.success());
    assert!(!String::from_utf8_lossy(&logs.stdout).contains("error"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_bench_reports_all_metrics() {
    let bin = env!("CARGO_BIN_EXE_ysdb");
    let out = Command::new(bin).args(["bench", "40"]).output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let line = String::from_utf8_lossy(&out.stdout);
    for key in [
        "ysdb bench rows=40",
        "write=",
        "read=",
        "scan=",
        "flush=",
        "read_sst=",
        "scan_sst=",
        "compact=",
        "recovery=",
        "recovered=",
        "sst_files=",
        "sst_bytes=",
        "log_bytes=",
        "memtable_entries=",
        "peak_alloc_bytes=",
        "current_alloc_bytes=",
        "ok=true",
    ] {
        assert!(line.contains(key), "bench output missing {key}: {line}");
    }
}

#[test]
fn cli_serve_and_pull_roundtrip_with_token() {
    let dir = temp_test_dir("cli_replica");
    let src = dir.join("src.yb");
    let dst = dir.join("dst.yb");
    let dst_bad = dir.join("bad.yb");
    {
        let mut db = Database::open(&src).unwrap();
        db.put_kv("kv", b"alpha", b"one").unwrap();
        db.put_kv("kv", b"beta", b"two").unwrap();
        db.flush().unwrap();
    }
    let bin = env!("CARGO_BIN_EXE_ysdb");
    let mut child = ChildGuard::new(
        Command::new(bin)
            .args([
                "serve",
                src.to_str().unwrap(),
                "127.0.0.1:0",
                "--token",
                "s3cret",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let addr = wait_for_listen(child.child());
    // A stalled/partial handshake must not block other clients: the server
    // handles connections concurrently with bounded handshake timeouts.
    let mut stalled = std::net::TcpStream::connect(&addr).unwrap();
    stalled.write_all(&[1]).unwrap();

    let pulled = Command::new(bin)
        .args(["pull", &addr, dst.to_str().unwrap(), "--token", "s3cret"])
        .output()
        .unwrap();
    assert!(
        pulled.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pulled.stderr)
    );

    let bad = Command::new(bin)
        .args(["pull", &addr, dst_bad.to_str().unwrap(), "--token", "wrong"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("rejected"),
        "stderr: {}",
        String::from_utf8_lossy(&bad.stderr)
    );
    drop(stalled);
    stop(&mut child);

    let db = Database::open(&dst).unwrap();
    assert_eq!(db.get_kv("kv", b"alpha").unwrap(), Some(b"one".to_vec()));
    assert_eq!(db.get_kv("kv", b"beta").unwrap(), Some(b"two".to_vec()));
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_sql_transactions_commit_rollback_and_errors() {
    let dir = temp_test_dir("cli_tx");
    let db_path = dir.join("tx.yb");
    let bin = env!("CARGO_BIN_EXE_ysdb");
    let run = |sql: &str| {
        Command::new(bin)
            .arg(&db_path)
            .arg("-c")
            .arg(sql)
            .output()
            .unwrap()
    };
    let out = run(
        "CREATE TABLE t (id INT PRIMARY KEY, v TEXT); INSERT INTO t VALUES (1, 'base'); \
         BEGIN; INSERT INTO t VALUES (2, 'two'); UPDATE t SET v = 'upd' WHERE id = 1; ROLLBACK; \
         SELECT id, v FROM t ORDER BY id",
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base"), "{stdout}");
    assert!(!stdout.contains("two"), "{stdout}");

    let out = run("BEGIN; INSERT INTO t VALUES (3, 'three'); COMMIT;");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A script that leaves a transaction open exits non-zero and rolls back.
    let out = run("BEGIN; INSERT INTO t VALUES (4, 'four');");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("rolled back"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // An error inside a transaction rolls the whole transaction back.
    let out = run("BEGIN; INSERT INTO t VALUES (5, 'five'); SELECT nope FROM t; COMMIT;");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("SQL_SEMANTIC"));

    let out = run("SELECT id, v FROM t ORDER BY id");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base"), "{stdout}");
    assert!(stdout.contains("three"), "{stdout}");
    assert!(!stdout.contains("four"), "{stdout}");
    assert!(!stdout.contains("five"), "{stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_pull_partition_filter_and_error_paths() {
    let dir = temp_test_dir("cli_pull_part");
    let src = dir.join("src.yb");
    let dst_part = dir.join("part.yb");
    let dst_full = dir.join("full.yb");
    {
        use ysdb::core::db::Options;
        use ysdb::core::topology::{PartitionSpec, Topology};
        let mut db = Database::open(&src).unwrap();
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
                    end_key: Some(b"t".to_vec()),
                    replicas: 1,
                },
                PartitionSpec {
                    name: "p2".into(),
                    start_key: b"t".to_vec(),
                    end_key: None,
                    replicas: 2,
                },
            ],
        )
        .unwrap();
        db.set_topology(topo).unwrap();
        db.flush().unwrap();
        drop(db);
        let _ = Options::default();
    }
    let bin = env!("CARGO_BIN_EXE_ysdb");
    let exported_p1 = dir.join("p1.yb");
    let exp1 = Command::new(bin)
        .args([
            "export-partition",
            src.to_str().unwrap(),
            "p1",
            exported_p1.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        exp1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&exp1.stderr)
    );
    let exp1 = Database::open(&exported_p1).unwrap();
    assert_eq!(exp1.get_kv("kv", b"a1").unwrap(), None);
    assert_eq!(exp1.get_kv("kv", b"m1").unwrap(), Some(b"two".to_vec()));
    assert_eq!(exp1.get_kv("kv", b"z1").unwrap(), None);
    exp1.verify_integrity().unwrap();
    let bad_export = dir.join("bad_export.yb");
    let exp_bad = Command::new(bin)
        .args([
            "export-partition",
            src.to_str().unwrap(),
            "missing",
            bad_export.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!exp_bad.status.success());
    assert!(!bad_export.exists());
    let plan = Command::new(bin)
        .args(["topology", src.to_str().unwrap(), "--nodes", "n1,n2,n3"])
        .output()
        .unwrap();
    assert!(
        plan.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&plan.stderr)
    );
    let pout = String::from_utf8_lossy(&plan.stdout);
    assert!(pout.contains("redundancy_limit=2"), "{pout}");
    assert!(pout.contains("assigned="), "{pout}");
    assert!(pout.contains("under_replicated=false"), "{pout}");
    let bad_plan = Command::new(bin)
        .args(["topology", src.to_str().unwrap(), "--nodes", "n1,n1"])
        .output()
        .unwrap();
    assert!(!bad_plan.status.success());
    let mut child = ChildGuard::new(
        Command::new(bin)
            .args(["serve", src.to_str().unwrap(), "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let addr = wait_for_listen(child.child());
    let pulled = Command::new(bin)
        .args([
            "pull",
            &addr,
            dst_part.to_str().unwrap(),
            "--partition",
            "p0",
        ])
        .output()
        .unwrap();
    assert!(
        pulled.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pulled.stderr)
    );
    let dst_multi = dir.join("multi.yb");
    let multi = Command::new(bin)
        .args([
            "pull",
            &addr,
            dst_multi.to_str().unwrap(),
            "--partition",
            "p0,p1",
        ])
        .output()
        .unwrap();
    assert!(
        multi.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&multi.stderr)
    );
    let full = Command::new(bin)
        .args(["pull", &addr, dst_full.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        full.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&full.stderr)
    );
    let bad = Command::new(bin)
        .args([
            "pull",
            &addr,
            dst_part.to_str().unwrap(),
            "--partition",
            "missing",
        ])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("rejected"));
    stop(&mut child);

    let part = Database::open(&dst_part).unwrap();
    assert_eq!(part.get_kv("kv", b"a1").unwrap(), Some(b"one".to_vec()));
    assert_eq!(part.get_kv("kv", b"m1").unwrap(), None);
    assert_eq!(part.get_kv("kv", b"z1").unwrap(), None);
    part.verify_integrity().unwrap();
    let multi = Database::open(&dst_multi).unwrap();
    assert_eq!(multi.get_kv("kv", b"a1").unwrap(), Some(b"one".to_vec()));
    assert_eq!(multi.get_kv("kv", b"m1").unwrap(), Some(b"two".to_vec()));
    assert_eq!(multi.get_kv("kv", b"z1").unwrap(), None);
    multi.verify_integrity().unwrap();
    let full = Database::open(&dst_full).unwrap();
    assert_eq!(full.get_kv("kv", b"a1").unwrap(), Some(b"one".to_vec()));
    assert_eq!(full.get_kv("kv", b"m1").unwrap(), Some(b"two".to_vec()));
    assert_eq!(full.get_kv("kv", b"z1").unwrap(), Some(b"three".to_vec()));
    full.verify_integrity().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_recover_heals_manifest_and_restore_verifies_copy() {
    let dir = temp_test_dir("cli_recover_restore");
    let path = dir.join("src.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(ysdb::core::catalog::TableSchema::simple("t"))
            .unwrap();
        db.put("t", b"k", "cf_default", b"v", b"val").unwrap();
        db.flush().unwrap();
        db.create_snapshot("s").unwrap();
    }
    let mut mpath = path.as_os_str().to_os_string();
    mpath.push(".manifest");
    let mpath = std::path::PathBuf::from(mpath);
    let mut bytes = std::fs::read(&mpath).unwrap();
    let g0 = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
    let g1 = u64::from_le_bytes(bytes[64 * 1024 + 4..64 * 1024 + 12].try_into().unwrap());
    let newest = if g0 >= g1 { 0 } else { 1 };
    bytes[newest * 64 * 1024 + 20] ^= 0xFF;
    std::fs::write(&mpath, bytes).unwrap();

    let bin = env!("CARGO_BIN_EXE_ysdb");
    let recover = Command::new(bin)
        .arg("recover")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        recover.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&recover.stderr)
    );
    let out = String::from_utf8_lossy(&recover.stdout);
    assert!(out.contains("manifest_fallback=true"), "{out}");
    assert!(out.contains("manifest_repaired=true"), "{out}");
    assert!(out.contains("OK:"), "{out}");

    let dst = dir.join("dst.yb");
    let restore = Command::new(bin)
        .arg("restore")
        .arg(&path)
        .arg(&dst)
        .output()
        .unwrap();
    assert!(
        restore.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&restore.stderr)
    );
    let out = String::from_utf8_lossy(&restore.stdout);
    assert!(out.contains("restored"), "{out}");
    let copy = Database::open(&dst).unwrap();
    assert_eq!(
        copy.get("t", b"k", "cf_default", b"v").unwrap(),
        Some(b"val".to_vec())
    );
    copy.verify_integrity().unwrap();
    drop(copy);
    // Restore refuses an existing target.
    let again = Command::new(bin)
        .arg("restore")
        .arg(&path)
        .arg(&dst)
        .output()
        .unwrap();
    assert!(!again.status.success());
    let _ = std::fs::remove_dir_all(&dir);
}
