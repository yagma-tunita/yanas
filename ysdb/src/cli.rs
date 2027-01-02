use std::io::{self, BufRead, Write};
use std::time::Instant;
use ysdb::core::catalog::TableSchema;
use ysdb::core::db::Database;
use ysdb::sql::{ExecResult, SqlValue, execute, split_statements};

fn hex_or_empty(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "<empty>".into();
    }
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}
fn open_read_only(path: &str) -> Result<Database, ysdb::core::error::Err> {
    let options = ysdb::core::db::Options {
        read_only: true,
        create_if_missing: false,
        ..ysdb::core::db::Options::default()
    };
    Database::open_with(
        path,
        Box::new(ysdb::core::fs::StdFs::new()),
        Box::new(ysdb::core::clock::SystemClock),
        options,
    )
}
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

fn run_sql(db: &mut Database, sql: &str) -> bool {
    match split_statements(sql) {
        Ok(stmts) => {
            let mut ok = true;
            for stmt in stmts {
                match execute(db, &stmt) {
                    Ok(res) => print_result(res),
                    Err(e) => {
                        ok = false;
                        eprintln!("error: {e}");
                        if db.in_transaction() {
                            if let Err(re) = db.rollback_transaction() {
                                eprintln!("error: {re}");
                            }
                            eprintln!("transaction rolled back");
                            break;
                        }
                    }
                }
            }
            ok
        }
        Err(e) => {
            eprintln!("error: {e}");
            false
        }
    }
}

fn print_help() {
    println!(
        "usage: ysdb <db.yb> [-c \"SQL\"]\n\
               ysdb demo [path]\n\
               ysdb check <db.yb>\n\
               ysdb recover <db.yb>\n\
               ysdb restore <src.yb> <dst.yb>\n\
               ysdb export-partition <src.yb> <partition> <dst.yb>\n\
               ysdb stats <db.yb>\n\
               ysdb gc <db.yb>\n\
               ysdb flush <db.yb>\n\
               ysdb compact <db.yb>\n\
               ysdb topology <db.yb>\n\
               ysdb logs <db.yb>\n\
               ysdb branch <src.yb> <dst.yb> [at_seq]\n\
               ysdb backup <src.yb> <dst.yb>\n\
               ysdb sync <src.yb> <dst.yb> [target_seq]\n\
               ysdb serve <db.yb> <addr> [--token t]\n\
               ysdb pull <addr> <dst.yb> [--token t] [--partition names]\n\
               ysdb prune <db.yb> <before_seq>\n\
               ysdb bench [rows]\n\
               ysdb --version\n\
         \n\
         SQL: CREATE/DROP TABLE, INSERT, SELECT, UPDATE, DELETE,\n\
         BEGIN/COMMIT/ROLLBACK transactions, SAVEPOINT/ROLLBACK TO/RELEASE,\n\
         WHERE/AND/OR/LIKE/IN/BETWEEN, GROUP BY/HAVING, ORDER BY, LIMIT,\n\
         COUNT/SUM/MIN/MAX, AS OF TIMESTAMP/SNAPSHOT, AS KNOWN SEQ,\n\
         HISTORY(col), CREATE/DROP INDEX, ALTER TABLE ADD/DROP COLUMN,\n\
         CREATE/DROP SNAPSHOT.\n\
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
            continue;
        }
        run_sql(db, line);
    }
    Ok(())
}

fn run_bench_inner(path: &std::path::Path, rows: usize) -> Result<String, ysdb::core::error::Err> {
    let mut db = Database::open(path)?;
    db.create_table(TableSchema::simple("bench"))?;
    crate::alloc::reset_peak();
    let start = Instant::now();
    for i in 0..rows {
        let key = format!("row-{i:08}").into_bytes();
        let val = format!("value-{i}").into_bytes();
        db.put("bench", &key, "cf_default", b"v", &val)?;
    }
    let write_elapsed = start.elapsed();
    let start = Instant::now();
    let mut found = 0usize;
    for i in 0..rows {
        let key = format!("row-{i:08}").into_bytes();
        if db.get("bench", &key, "cf_default", b"v")?.is_some() {
            found += 1;
        }
    }
    let read_elapsed = start.elapsed();
    let start = Instant::now();
    let scan_rows = db.scan("bench", b"row-", None, None, None)?.len();
    let scan_elapsed = start.elapsed();
    let start = Instant::now();
    db.flush()?;
    let flush_elapsed = start.elapsed();
    let start = Instant::now();
    let mut found_sst = 0usize;
    for i in 0..rows {
        let key = format!("row-{i:08}").into_bytes();
        if db.get("bench", &key, "cf_default", b"v")?.is_some() {
            found_sst += 1;
        }
    }
    let read_sst_elapsed = start.elapsed();
    let start = Instant::now();
    let scan_sst_rows = db.scan("bench", b"row-", None, None, None)?.len();
    let scan_sst_elapsed = start.elapsed();
    let extra = (rows / 5).max(1);
    let start = Instant::now();
    for i in 0..extra {
        let key = format!("extra-{i:08}").into_bytes();
        let val = format!("value-extra-{i}").into_bytes();
        db.put("bench", &key, "cf_default", b"v", &val)?;
    }
    let write_extra_elapsed = start.elapsed();
    db.flush()?;
    let start = Instant::now();
    db.compact()?;
    let compact_elapsed = start.elapsed();
    let stats = db.stats()?;
    drop(db);
    let start = Instant::now();
    let reopened = Database::open(path)?;
    let mut recovered = 0usize;
    for i in 0..rows {
        let key = format!("row-{i:08}").into_bytes();
        if reopened.get("bench", &key, "cf_default", b"v")?.is_some() {
            recovered += 1;
        }
    }
    for i in 0..extra {
        let key = format!("extra-{i:08}").into_bytes();
        if reopened.get("bench", &key, "cf_default", b"v")?.is_some() {
            recovered += 1;
        }
    }
    let recovery_elapsed = start.elapsed();
    reopened.verify_integrity()?;
    let peak = crate::alloc::peak_bytes();
    let current = crate::alloc::current_bytes();
    drop(reopened);
    Ok(format!(
        "ysdb bench rows={rows} write={write_elapsed:?} read={read_elapsed:?} found={found} scan={scan_elapsed:?} scan_rows={scan_rows} flush={flush_elapsed:?} read_sst={read_sst_elapsed:?} found_sst={found_sst} scan_sst={scan_sst_elapsed:?} scan_sst_rows={scan_sst_rows} extra={extra} write_extra={write_extra_elapsed:?} compact={compact_elapsed:?} sst_files={} sst_bytes={} log_bytes={} memtable_entries={} changes={} recovery={recovery_elapsed:?} recovered={recovered} peak_alloc_bytes={peak} current_alloc_bytes={current} ok=true",
        stats.sst_files, stats.sst_bytes, stats.log_bytes, stats.memtable_entries, stats.changes
    ))
}

fn run_bench(rows: usize) -> i32 {
    let dir = ysdb::core::fs::temp_test_dir("bench");
    let path = dir.join("bench.yb");
    let result = run_bench_inner(&path, rows);
    let _ = std::fs::remove_dir_all(&dir);
    match result {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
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
        if !run_sql(
            &mut db,
            "CREATE TABLE IF NOT EXISTS demo (id INT PRIMARY KEY, name TEXT, score FLOAT) WITH (versions = 3);\
             INSERT INTO demo VALUES (1, 'alice', 9.5), (2, 'bob', 8.0);\
             SELECT * FROM demo ORDER BY id;",
        ) {
            std::process::exit(1);
        }
        if let Err(e) = db.flush() {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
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
        match open_read_only(&args[1]) {
            Ok(db) => match db.verify_integrity() {
                Ok(rep) => println!(
                    "OK: tables={} sst_files={} log_segments={} log_batches={} applied_seq={}",
                    rep.tables, rep.sst_files, rep.log_segments, rep.log_batches, rep.applied_seq
                ),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            },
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
                if let Err(e) = dst.flush() {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
                println!("synced {n} op(s); applied_seq={}", dst.applied_seq());
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "backup" {
        if args.len() < 3 {
            eprintln!("usage: ysdb backup <src.yb> <dst.yb>");
            std::process::exit(2);
        }
        let db = match open_read_only(&args[1]) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match db.backup_to(std::path::Path::new(&args[2])) {
            Ok(()) => println!("backup written to {}", args[2]),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "serve" {
        if args.len() < 3 {
            eprintln!("usage: ysdb serve <db.yb> <addr> [--token t]");
            std::process::exit(2);
        }
        let db = std::sync::Arc::new(match open_read_only(&args[1]) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        });
        let listener = match std::net::TcpListener::bind(&args[2]) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        let token = args
            .iter()
            .position(|a| a == "--token")
            .and_then(|i| args.get(i + 1))
            .cloned();
        if token.as_ref().is_some_and(|t| t.len() > 1024) {
            eprintln!("error: token exceeds 1024 bytes");
            std::process::exit(2);
        }
        let addr = listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| args[2].clone());
        println!("listening on {addr}");
        let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        const MAX_CLIENTS: usize = 16;
        for stream in listener.incoming() {
            let Ok(mut s) = stream else {
                continue;
            };
            if active.load(std::sync::atomic::Ordering::Acquire) >= MAX_CLIENTS {
                let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(2)));
                let _ = s.write_all(&u32::MAX.to_le_bytes());
                continue;
            }
            active.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let db = db.clone();
            let token = token.clone();
            let active = active.clone();
            std::thread::spawn(move || {
                let _guard = ActiveClient(active);
                handle_replication_client(s, &db, token.as_deref());
            });
        }
        return;
    }
    if args[0] == "pull" {
        if args.len() < 3 {
            eprintln!("usage: ysdb pull <addr> <dst.yb>");
            std::process::exit(2);
        }
        use std::io::{Read, Write};
        let mut dst = match Database::open(&args[2]) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        let since = dst.applied_seq();
        let partition = args
            .iter()
            .position(|a| a == "--partition")
            .and_then(|i| args.get(i + 1))
            .cloned();
        if partition
            .as_ref()
            .is_some_and(|p| p.is_empty() || p.len() > 1024)
        {
            eprintln!("error: bad partition name for pull");
            std::process::exit(2);
        }
        let token = args
            .iter()
            .position(|a| a == "--token")
            .and_then(|i| args.get(i + 1))
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or_default();
        if token.len() > 1024 {
            eprintln!("error: token exceeds 1024 bytes");
            std::process::exit(2);
        }
        let mut s = match std::net::TcpStream::connect(&args[1]) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(30)));
        let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(30)));
        let request_result = (|| -> std::io::Result<()> {
            s.write_all(&(token.len() as u16).to_le_bytes())?;
            s.write_all(&token)?;
            s.write_all(&since.to_le_bytes())?;
            let pbytes = partition.as_deref().unwrap_or("").as_bytes();
            s.write_all(&(pbytes.len() as u16).to_le_bytes())?;
            s.write_all(pbytes)?;
            s.flush()
        })();
        if let Err(e) = request_result {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        const STREAM_ERROR: u32 = u32::MAX;
        let mut bytes = Vec::new();
        let mut stream_err: Option<String> = None;
        loop {
            let mut len_buf = [0u8; 4];
            if let Err(e) = s.read_exact(&mut len_buf) {
                stream_err = Some(format!("stream truncated: {e}"));
                break;
            }
            let n = u32::from_le_bytes(len_buf);
            if n == 0 {
                break;
            }
            if n == STREAM_ERROR {
                stream_err = Some("replication server rejected request or failed".into());
                break;
            }
            const MAX_FRAME_BYTES: u32 = 64 * 1024 * 1024 + 16;
            const MAX_PULL_BYTES: usize = 512 * 1024 * 1024;
            if n > MAX_FRAME_BYTES {
                stream_err = Some(format!("replication frame too large: {n} bytes"));
                break;
            }
            let start = bytes.len();
            if start.saturating_add(n as usize) > MAX_PULL_BYTES {
                stream_err = Some("replication stream exceeds 512 MiB limit".into());
                break;
            }
            bytes.resize(start + n as usize, 0);
            if let Err(e) = s.read_exact(&mut bytes[start..]) {
                stream_err = Some(format!("stream truncated: {e}"));
                break;
            }
        }
        if let Some(e) = stream_err {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        let apply_result = if partition.is_some() {
            dst.apply_filtered_log_bytes(&bytes)
        } else {
            dst.apply_log_bytes(&bytes)
        };
        match apply_result {
            Ok(n) => {
                if let Err(e) = dst.flush() {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
                println!("pulled {n} op(s); applied_seq={}", dst.applied_seq());
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "branch" {
        if args.len() < 3 {
            eprintln!("usage: ysdb branch <src.yb> <dst.yb> [at_seq]");
            std::process::exit(2);
        }
        let at = args.get(3).and_then(|s| s.parse::<u64>().ok());
        match Database::fork_to(
            std::path::Path::new(&args[1]),
            std::path::Path::new(&args[2]),
            at,
        ) {
            Ok(db) => println!("branched at seq={}", db.applied_seq()),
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
        match open_read_only(&args[1]) {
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
    if args[0] == "recover" {
        if args.len() < 2 {
            eprintln!("usage: ysdb recover <db.yb>");
            std::process::exit(2);
        }
        let db = match Database::open(&args[1]) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        let r = db.recovery_info();
        match db.verify_integrity() {
            Ok(rep) => {
                println!(
                    "recovered: segments={} skipped={} replayed={} batches={} truncated_tail={} manifest_fallback={} manifest_repaired={} OK: tables={} sst_files={} log_segments={} log_batches={} applied_seq={}",
                    r.log_segments,
                    r.skipped_meta_segments,
                    r.replayed_segments,
                    r.replayed_batches,
                    r.truncated_tail_bytes,
                    r.manifest_fallback,
                    r.manifest_repaired,
                    rep.tables,
                    rep.sst_files,
                    rep.log_segments,
                    rep.log_batches,
                    rep.applied_seq
                );
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "restore" {
        if args.len() < 3 {
            eprintln!("usage: ysdb restore <src.yb> <dst.yb>");
            std::process::exit(2);
        }
        let src = match open_read_only(&args[1]) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        if let Err(e) = src.backup_to(std::path::Path::new(&args[2])) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        drop(src);
        let dst = match open_read_only(&args[2]) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match dst.verify_integrity() {
            Ok(rep) => println!(
                "restored {} (tables={} sst_files={} applied_seq={})",
                args[2], rep.tables, rep.sst_files, rep.applied_seq
            ),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "export-partition" {
        if args.len() < 4 {
            eprintln!("usage: ysdb export-partition <src.yb> <partition> <dst.yb>");
            std::process::exit(2);
        }
        let src = match open_read_only(&args[1]) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match src.export_partition_to(&args[2], std::path::Path::new(&args[3])) {
            Ok(r) => println!(
                "exported partition={} ops={} applied_ops={} tables={} sst_files={} applied_seq={}",
                r.partition, r.ops, r.applied_ops, r.tables, r.sst_files, r.applied_seq
            ),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "stats" {
        if args.len() < 2 {
            eprintln!("usage: ysdb stats <db.yb>");
            std::process::exit(2);
        }
        let db = match open_read_only(&args[1]) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match db.stats() {
            Ok(s) => {
                let r = db.recovery_info();
                println!(
                    "tables={} sst_files={} memtable_entries={} memtable_versions={} sst_bytes={} log_bytes={} changes={} snapshots={} applied_seq={} recovery_segments={} recovery_skipped={} recovery_replayed={} recovery_batches={} recovery_truncated_tail={} recovery_manifest_fallback={} recovery_manifest_repaired={}",
                    s.tables,
                    s.sst_files,
                    s.memtable_entries,
                    s.memtable_versions,
                    s.sst_bytes,
                    s.log_bytes,
                    s.changes,
                    s.snapshots,
                    s.applied_seq,
                    r.log_segments,
                    r.skipped_meta_segments,
                    r.replayed_segments,
                    r.replayed_batches,
                    r.truncated_tail_bytes,
                    r.manifest_fallback,
                    r.manifest_repaired
                );
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "topology" {
        if args.len() < 2 {
            eprintln!("usage: ysdb topology <db.yb> [--nodes n1,n2,...]");
            std::process::exit(2);
        }
        let nodes: Option<Vec<String>> = args
            .iter()
            .position(|a| a == "--nodes")
            .and_then(|i| args.get(i + 1))
            .map(|s| s.split(',').map(String::from).collect());
        let db = match open_read_only(&args[1]) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match db.topology() {
            Some(t) => {
                let plan = if let Some(nodes) = &nodes {
                    match t.replica_plan(nodes) {
                        Ok(plan) => Some(plan),
                        Err(e) => {
                            eprintln!("error: {e}");
                            std::process::exit(1);
                        }
                    }
                } else {
                    None
                };
                println!(
                    "redundancy_limit={} partitions={}",
                    t.redundancy_limit,
                    t.partitions.len()
                );
                for (i, p) in t.partitions.iter().enumerate() {
                    let effective = t.effective_replicas(i).unwrap_or(0);
                    let extra = plan
                        .as_ref()
                        .map(|plan| {
                            let a = &plan[i];
                            format!(
                                " assigned={} under_replicated={}",
                                a.assigned.join(","),
                                a.under_replicated
                            )
                        })
                        .unwrap_or_default();
                    println!(
                        "partition[{}] name={} replicas={} effective_replicas={} start={} end={}{}",
                        i,
                        p.name,
                        p.replicas,
                        effective,
                        hex_or_empty(&p.start_key),
                        p.end_key
                            .as_deref()
                            .map(hex_or_empty)
                            .unwrap_or_else(|| "<inf>".into()),
                        extra
                    );
                }
            }
            None => println!("no topology configured"),
        }
        return;
    }
    if args[0] == "gc" {
        if args.len() < 2 {
            eprintln!("usage: ysdb gc <db.yb>");
            std::process::exit(2);
        }
        let db = match Database::open(&args[1]) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match db.garbage_collect() {
            Ok(n) => println!("reclaimed {n} file(s)"),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "flush" {
        if args.len() < 2 {
            eprintln!("usage: ysdb flush <db.yb>");
            std::process::exit(2);
        }
        let mut db = match Database::open(&args[1]) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match db.flush().and_then(|_| db.stats()) {
            Ok(s) => println!(
                "flushed; sst_files={} applied_seq={}",
                s.sst_files, s.applied_seq
            ),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args[0] == "compact" {
        if args.len() < 2 {
            eprintln!("usage: ysdb compact <db.yb>");
            std::process::exit(2);
        }
        let mut db = match Database::open(&args[1]) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        match db.compact().and_then(|_| db.stats()) {
            Ok(s) => println!(
                "compacted; sst_files={} applied_seq={}",
                s.sst_files, s.applied_seq
            ),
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
        let ok = run_sql(&mut db, &args[2]);
        if db.in_transaction() {
            eprintln!("error: uncommitted transaction rolled back");
            let _ = db.rollback_transaction();
            std::process::exit(1);
        }
        if let Err(e) = db.flush() {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        if !ok {
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = run_repl(&mut db) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    if db.in_transaction() {
        let _ = db.rollback_transaction();
    }
    if let Err(e) = db.flush() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

struct ActiveClient(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for ActiveClient {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

fn constant_time_token_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn handle_replication_client(mut s: std::net::TcpStream, db: &Database, token: Option<&str>) {
    use std::io::{Read, Write};
    use ysdb::core::log::{LogBatch, ReplayMode, decode_stream, encode_record};
    const STREAM_ERROR: u32 = u32::MAX;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(30)));
    let segments = match db.log_segments() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            let _ = s.write_all(&STREAM_ERROR.to_le_bytes());
            return;
        }
    };
    let _ = (|| -> std::io::Result<()> {
        let mut tlen_buf = [0u8; 2];
        if s.read_exact(&mut tlen_buf).is_err() {
            return Ok(());
        }
        let tlen = u16::from_le_bytes(tlen_buf) as usize;
        if tlen > 1024 {
            s.write_all(&STREAM_ERROR.to_le_bytes())?;
            return s.flush();
        }
        let mut got_token = vec![0u8; tlen];
        if tlen > 0 && s.read_exact(&mut got_token).is_err() {
            return Ok(());
        }
        if let Some(expected) = token
            && !constant_time_token_eq(&got_token, expected.as_bytes())
        {
            s.write_all(&STREAM_ERROR.to_le_bytes())?;
            return s.flush();
        }
        let mut since_buf = [0u8; 8];
        if s.read_exact(&mut since_buf).is_err() {
            return Ok(());
        }
        let since = u64::from_le_bytes(since_buf);
        let mut flen_buf = [0u8; 2];
        if s.read_exact(&mut flen_buf).is_err() {
            return Ok(());
        }
        let flen = u16::from_le_bytes(flen_buf) as usize;
        if flen > 1024 {
            s.write_all(&STREAM_ERROR.to_le_bytes())?;
            return s.flush();
        }
        let mut filter_bytes = vec![0u8; flen];
        if flen > 0 && s.read_exact(&mut filter_bytes).is_err() {
            return Ok(());
        }
        type PartitionRange = (Vec<u8>, Option<Vec<u8>>);
        let ranges: Option<Vec<PartitionRange>> = if flen == 0 {
            None
        } else {
            let names = match String::from_utf8(filter_bytes) {
                Ok(n) => n,
                Err(_) => {
                    s.write_all(&STREAM_ERROR.to_le_bytes())?;
                    return s.flush();
                }
            };
            let Some(topo) = db.topology() else {
                s.write_all(&STREAM_ERROR.to_le_bytes())?;
                return s.flush();
            };
            let mut ranges = Vec::new();
            for name in names.split(',') {
                if name.is_empty() {
                    s.write_all(&STREAM_ERROR.to_le_bytes())?;
                    return s.flush();
                }
                let Some(part) = topo.partitions.iter().find(|p| p.name == name) else {
                    s.write_all(&STREAM_ERROR.to_le_bytes())?;
                    return s.flush();
                };
                ranges.push((part.start_key.clone(), part.end_key.clone()));
            }
            Some(ranges)
        };
        let stream_result = (|| -> Result<(), String> {
            for seg in segments {
                let data = db.fs().read_all(&seg).map_err(|e| e.to_string())?;
                if data.is_empty() {
                    continue;
                }
                let batches =
                    decode_stream(&data, ReplayMode::Lenient).map_err(|e| e.to_string())?;
                for batch in batches {
                    if let Some(ranges) = &ranges {
                        for (i, op) in batch.ops.iter().enumerate() {
                            let seq = batch.seq_first + i as u64;
                            if seq <= since {
                                continue;
                            }
                            let include = match op {
                                ysdb::core::log::LogOp::CreateTable { .. }
                                | ysdb::core::log::LogOp::DropTable { .. } => true,
                                ysdb::core::log::LogOp::Put { row_key, .. }
                                | ysdb::core::log::LogOp::Delete { row_key, .. } => {
                                    ranges.iter().any(|(start, end)| {
                                        row_key.as_slice() >= start.as_slice()
                                            && end.as_deref().is_none_or(|e| row_key.as_slice() < e)
                                    })
                                }
                            };
                            if !include {
                                continue;
                            }
                            let record = encode_record(&LogBatch {
                                seq_first: seq,
                                ops: vec![op.clone()],
                            })
                            .map_err(|e| e.to_string())?;
                            s.write_all(&(record.len() as u32).to_le_bytes())
                                .map_err(|e| e.to_string())?;
                            s.write_all(&record).map_err(|e| e.to_string())?;
                        }
                        continue;
                    }
                    let mut ops = Vec::new();
                    let mut first_seq = 0u64;
                    for (i, op) in batch.ops.iter().enumerate() {
                        let seq = batch.seq_first + i as u64;
                        if seq <= since {
                            continue;
                        }
                        if ops.is_empty() {
                            first_seq = seq;
                        }
                        ops.push(op.clone());
                    }
                    if ops.is_empty() {
                        continue;
                    }
                    let record = encode_record(&LogBatch {
                        seq_first: first_seq,
                        ops,
                    })
                    .map_err(|e| e.to_string())?;
                    s.write_all(&(record.len() as u32).to_le_bytes())
                        .map_err(|e| e.to_string())?;
                    s.write_all(&record).map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        })();
        match stream_result {
            Ok(()) => {
                s.write_all(&0u32.to_le_bytes())?;
            }
            Err(e) => {
                eprintln!("error: {e}");
                s.write_all(&STREAM_ERROR.to_le_bytes())?;
            }
        }
        s.flush()
    })();
}
