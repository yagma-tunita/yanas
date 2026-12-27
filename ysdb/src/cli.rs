use std::io::{self, BufRead, Write};
use std::time::Instant;
use ysdb::core::catalog::TableSchema;
use ysdb::core::db::Database;
use ysdb::core::types::WriteOp;
use ysdb::sql::{ExecResult, SqlValue, execute, split_statements};

fn print_result(res: ExecResult) {
    match res {
        ExecResult::Affected { rows } => {
            println!("OK ({rows} row(s) affected)");
        }
        ExecResult::Rows(q) => {
            println!("{}", q.columns.join(" | "));
            for row in q.rows {
                let cells: Vec<String> = row.iter().map(SqlValue::display).collect();
                println!("{}", cells.join(" | "));
            }
        }
    }
}

fn run_sql(db: &mut Database, sql: &str) {
    match split_statements(sql) {
        Ok(stmts) => {
            for stmt in stmts {
                match execute(db, &stmt) {
                    Ok(res) => print_result(res),
                    Err(e) => eprintln!("error: {e}"),
                }
            }
        }
        Err(e) => eprintln!("error: {e}"),
    }
}

fn print_help() {
    println!(
        "usage: ysdb <db.yb> [-c \"SQL\"]\n\
               ysdb demo [path]\n\
               ysdb check <db.yb>\n\
               ysdb logs <db.yb>\n\
               ysdb sync <src.yb> <dst.yb> [target_seq]\n\
               ysdb prune <db.yb> <before_seq>\n\
               ysdb bench [rows]\n\
               ysdb --version\n\
         \n\
         SQL: CREATE/DROP TABLE, INSERT, SELECT, UPDATE, DELETE,\n\
         WHERE ... AND ..., ORDER BY, LIMIT, COUNT/SUM/MIN/MAX,\n\
         AS OF TIMESTAMP, AS KNOWN SEQ, HISTORY(col).\n\
         REPL: .tables .schema <t> .flush .help .quit"
    );
}

fn run_repl(db: &mut Database) -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    println!("ysdb interactive shell; type .help for commands");
    loop {
        write!(stdout, "ysdb> ")?;
        stdout.flush()?;
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(cmd) = line.strip_prefix('.') {
            let mut parts = cmd.split_whitespace();
            match parts.next().unwrap_or("") {
                "quit" | "exit" | "q" => break,
                "help" => print_help(),
                "tables" => {
                    for name in db.catalog().tables.keys() {
                        println!("{name}");
                    }
                }
                "schema" => {
                    if let Some(name) = parts.next() {
                        match db.catalog().get(name) {
                            Some(s) => {
                                println!(
                                    "TABLE {} (versions={}, ttl={:?})",
                                    s.name, s.versions, s.ttl
                                );
                                println!("  primary key: {:?}", s.primary_key);
                                for c in &s.columns {
                                    println!("  {} {:?} family={}", c.name, c.col_type, c.family);
                                }
                                println!("  families: {:?}", s.families);
                            }
                            None => eprintln!("error: unknown table '{name}'"),
                        }
                    } else {
                        eprintln!("usage: .schema <table>");
                    }
                }
                "flush" => match db.flush() {
                    Ok(()) => println!("flushed"),
                    Err(e) => eprintln!("error: {e}"),
                },
                other => eprintln!("unknown command .{other}"),
            }
        } else {
            run_sql(db, line);
        }
    }
    Ok(())
}

fn run_bench(rows: usize) -> i32 {
    let dir = ysdb::core::fs::temp_test_dir("bench");
    let path = dir.join("bench.yb");
    let mut db = match Database::open(&path) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    if let Err(e) = db.create_table(TableSchema::simple("bench")) {
        eprintln!("error: {e}");
        return 1;
    }
    let start = Instant::now();
    for i in 0..rows {
        let key = format!("row-{i:08}").into_bytes();
        let val = format!("value-{i}").into_bytes();
        if let Err(e) = db.put("bench", &key, "cf_default", b"v", &val) {
            eprintln!("error: {e}");
            return 1;
        }
    }
    let write_elapsed = start.elapsed();
    let start = Instant::now();
    let mut found = 0usize;
    for i in 0..rows {
        let key = format!("row-{i:08}").into_bytes();
        if matches!(db.get("bench", &key, "cf_default", b"v"), Ok(Some(_))) {
            found += 1;
        }
    }
    let read_elapsed = start.elapsed();
    let start = Instant::now();
    let scan = db.scan("bench", b"row-", None, None, None);
    let scan_elapsed = start.elapsed();
    let scan_n = scan.map(|v| v.len()).unwrap_or(0);
    let start = Instant::now();
    let flush_ok = db.flush().is_ok();
    let flush_elapsed = start.elapsed();
    println!(
        "ysdb bench rows={rows} write={:?} read={:?} found={found} scan={:?} scan_rows={scan_n} flush={:?} ok={flush_ok}",
        write_elapsed, read_elapsed, scan_elapsed, flush_elapsed
    );
    let _ = db.write_batch(vec![WriteOp::Delete {
        table: "bench".into(),
        row_key: b"row-00000000".to_vec(),
        family: "cf_default".into(),
        qualifier: b"v".to_vec(),
        ts: None,
    }]);
    let _ = std::fs::remove_dir_all(&dir);
    0
}

pub fn run() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_help();
        return;
    }
    if args.first().map(String::as_str) == Some("--version")
        || args.first().map(String::as_str) == Some("-V")
    {
        println!("ysdb {}", ysdb::ffi::ysdb_version_str());
        return;
    }
    if args.first().map(String::as_str) == Some("demo") {
        let path = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "demo.yb".to_string());
        let mut db = match Database::open(&path) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        run_sql(
            &mut db,
            "CREATE TABLE IF NOT EXISTS demo (id INT PRIMARY KEY, name TEXT, score FLOAT) WITH (versions = 3);\
             INSERT INTO demo VALUES (1, 'alice', 9.5), (2, 'bob', 8.0);\
             SELECT * FROM demo ORDER BY id;",
        );
        let _ = db.flush();
        return;
    }
    if args.is_empty() {
        args.push("ysdb.yb".to_string());
    }
    if args[0] == "check" {
        if args.len() < 2 {
            eprintln!("usage: ysdb check <db.yb>");
            std::process::exit(2);
        }
        match Database::open(&args[1]) {
            Ok(db) => {
                println!(
                    "OK: {} table(s), next_seq={}",
                    db.catalog().tables.len(),
                    db.next_seq()
                );
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "bench" {
        let rows = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10_000);
        std::process::exit(run_bench(rows));
    }
    if args[0] == "sync" {
        if args.len() < 3 {
            eprintln!("usage: ysdb sync <src.yb> <dst.yb> [target_seq]");
            std::process::exit(2);
        }
        let target = args.get(3).and_then(|s| s.parse::<u64>().ok());
        let mut dst = match Database::open(&args[2]) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match dst.catch_up_from(std::path::Path::new(&args[1]), target) {
            Ok(n) => {
                let _ = dst.flush();
                println!("synced {n} op(s); applied_seq={}", dst.applied_seq());
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "logs" {
        if args.len() < 2 {
            eprintln!("usage: ysdb logs <db.yb>");
            std::process::exit(2);
        }
        match Database::open(&args[1]) {
            Ok(db) => {
                println!("applied_seq={}", db.applied_seq());
                match db.log_segments() {
                    Ok(segs) => {
                        for s in segs {
                            println!("{}", s.display());
                        }
                    }
                    Err(e) => eprintln!("error: {e}"),
                }
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "prune" {
        if args.len() < 3 {
            eprintln!("usage: ysdb prune <db.yb> <before_seq>");
            std::process::exit(2);
        }
        let before = match args[2].parse::<u64>() {
            Ok(v) => v,
            Err(_) => {
                eprintln!("error: bad before_seq");
                std::process::exit(2);
            }
        };
        let mut db = match Database::open(&args[1]) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match db.prune_logs_before(before) {
            Ok(n) => println!("pruned {n} log segment(s)"),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let db_path = &args[0];
    let mut db = match Database::open(db_path) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    if args.len() >= 3 && (args[1] == "-c" || args[1] == "--command") {
        run_sql(&mut db, &args[2]);
        let _ = db.flush();
        return;
    }
    if let Err(e) = run_repl(&mut db) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    let _ = db.flush();
}
