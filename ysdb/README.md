# ysdb (yanas db)

**ysdb** is the embedded storage component of the **yanas** project: a
lightweight, zero-configuration, time-aware wide-column database with a SQL
subset, multi-version cells, TTL, `AS OF`/`AS KNOWN` queries, crash recovery
and a C ABI. It is an independent component of `yanas`: it has its own version,
build, tests and release assets, and nothing in `sim` or `dcn` requires it.

Current status: **in-tree component of `yanas`** (0.1.0 implementation:
storage engine, temporal SQL, CLI, C ABI and tests). It lives inside the
`yanas` repository and depends on the `yanas` repository for build/release
integration; it is **not published as a standalone release yet** — standalone
publishing is deferred until after `yanas` 1.0. See
[`docs/DESIGN.md`](docs/DESIGN.md) for the design.

## Features

- Wide-column model: row key, column family, qualifier, `ts` (valid time),
  `seq` (system write order), value; sparse columns and multiple versions.
- Durable storage: segmented WAL with CRC32C and torn-tail recovery, MemTable
  (column-family hash + version-chain arena + ordered index), SSTable v2
  (data blocks with block-local hash directory, prefix index, Bloom filter,
  meta, footer CRC), dual-slot Manifest v2, flush, per-column-family
  compaction, atomic segment rotation.
- Temporal queries: `get_at`, `get_as_known`, `history`, TTL expiry (including
  TTL evaluated at `AS OF` time), `AS OF TIMESTAMP`, `AS KNOWN SEQ`,
  `HISTORY(col)`, named snapshots (`CREATE/DROP SNAPSHOT`, `AS OF SNAPSHOT`),
  persistent across restarts and pinned across compaction.
- Concurrent readers: read paths take `&self`; share a `Database` through
  `Arc<RwLock<Database>>` for parallel reads (writes/flush/compact take the
  exclusive lock).
- Log pairing and eventual catch-up: `.yb` base state + `.yb.log` /
  `.yb.log.<n>` segments; logs are retained after flush for replicas.
  `applied_seq()`/`latest_seq()`, `log_segments()`,
  `log_changes_since(seq)` (durable CDC from log files) and
  `catch_up_from(source_db, target_seq)` apply source log ops contiguously to a
  replica; reads at an older `known_seq` (`get_as_known`, `AS KNOWN SEQ`) model
  eventually consistent replicas.
- Native KV API: `create_table`, `create_family`, `drop_table`, `put`,
  `put_versioned`, `delete`, `write_batch`, `get`, `get_at`, `get_as_known`,
  `history`, `scan`, `put_if`, `delete_if`, `changes_since`.
- Zero-schema KV helpers: `ensure_table`, `put_kv`, `get_kv`, `delete_kv`,
  `scan_kv` auto-create the table and use `cf_default` + qualifier `v`.
- SQL subset: `CREATE TABLE [IF NOT EXISTS]` (types, `FAMILY`, `PRIMARY KEY`,
  `WITH (ttl = '30d', versions = n)`), `DROP TABLE [IF EXISTS]`, `INSERT`
  (optional column list), `SELECT` (`WHERE ... AND/OR`, `ORDER BY`, `LIMIT`,
  `COUNT(*)/SUM/MIN/MAX`, `GROUP BY`, `AS OF`, `AS KNOWN`, `HISTORY`), `UPDATE`,
  `DELETE`, `CREATE/DROP SNAPSHOT`.
- CLI: `ysdb <db.yb> -c "SQL"`, no-arg REPL on `ysdb.yb`, `ysdb demo [path]`,
  `ysdb check <db.yb>`, `ysdb logs <db.yb>`, `ysdb sync <src.yb> <dst.yb>
  [target_seq]`, `ysdb prune <db.yb> <before_seq>`, `ysdb bench [rows]`,
  `ysdb --version`.
- C ABI: [`include/ysdb.h`](include/ysdb.h) with `ysdb_open`, `ysdb_close`,
  `ysdb_exec`, `ysdb_query` (row callback), `ysdb_put/get/delete` (KV),
  `ysdb_flush`, `ysdb_errmsg`, `ysdb_version`; C example in
  [`examples/c/demo.c`](examples/c/demo.c).
- Deterministic core: injectable `Clock` (`SystemClock`, `LogicalClock`),
  logical sequencing, CRC32C with compile-time table.

## Source layout

```
src/
├── main.rs          # thin binary entry (calls cli::run)
├── cli.rs           # CLI argument parsing, REPL, check/bench
├── lib.rs           # library exports: core, sql, ffi
├── ffi.rs           # C ABI (ysdb_* symbols)
├── sql/
│   ├── mod.rs       # SQL public types, AST, execute/split_statements re-exports
│   ├── parser.rs    # lexer + recursive descent parser + timestamp/duration
│   ├── exec.rs      # executors, conversions, filters, aggregates, DDL/DML
│   └── tests.rs     # SQL tests
└── core/
    ├── error.rs     # ErrCode/Err
    ├── crc32c.rs    # CRC32C
    ├── keys.rs      # key encoding and ranges
    ├── clock.rs     # Clock, SystemClock, LogicalClock
    ├── fs.rs        # FileSystem/FileOps abstraction + fault injection
    ├── log.rs       # append-log record format and recovery
    ├── catalog.rs   # table schema and catalog
    ├── manifest.rs  # dual-slot manifest
    ├── memtable.rs  # column-family hash + version chain + ordered index
    ├── sstable.rs   # sorted string table (blocks/index/Bloom/meta/footer)
    ├── types.rs     # shared data types (MemEntry, Version, WriteOp, ...)
    └── db/
        ├── mod.rs         # Database struct, open, writes, reads, snapshots, KV helpers
        ├── flush.rs       # flush + compaction (TTL/snapshot-aware)
        ├── replication.rs # log segments, durable CDC, catch-up, pruning
        └── tests.rs       # database tests
```

Structural rules for further work:

- dependency direction: `core/types` has no dependencies besides `std`; `memtable`/`sstable`/`wal`/`manifest` depend only on `types`, `keys`, `crc32c`, `fs`, `error`; `db` is the only module that composes them;
- `sql` depends on `db` and `catalog`, never on `sstable`/`manifest` internals;
- `ffi` depends only on public `db`/`sql` APIs;
- large modules get split before adding new features: `sql` into `lexer/parser/ast/exec`, `db` into `types/visibility/engine/flush` directories.

## Quick start

CLI:

```sh
cargo run -- demo.yb -c "
CREATE TABLE sensor_data (
  device_id TEXT PRIMARY KEY,
  temperature FLOAT FAMILY cf_metrics,
  raw_payload BLOB FAMILY cf_blob
) WITH (ttl = '30d', versions = 3);
INSERT INTO sensor_data (device_id, temperature, raw_payload)
  VALUES ('dev-01', 23.5, X'0102FF');
SELECT device_id, temperature FROM sensor_data WHERE device_id = 'dev-01';
SELECT HISTORY(temperature) FROM sensor_data WHERE device_id = 'dev-01';
"
```

Rust library:

```rust
use ysdb::core::catalog::TableSchema;
use ysdb::core::db::Database;

let mut db = Database::open("demo.yb")?;
db.create_table(TableSchema::simple("t"))?;
db.put("t", b"row", "cf_default", b"col", b"value")?;
let value = db.get("t", b"row", "cf_default", b"col")?;
```

Build and test:

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

## Storage files

For a database path `<db>.yb`:

- `<db>.yb` — fixed 32-byte header (magic, version, CRC32C)
- `<db>.yb.log` / `<db>.yb.log.<n>` — segmented append log (`[type][len][crc][payload]`, CRC32C); flush rotates to a new segment and retains old segments so replicas can catch up with `catch_up_from` / `log_changes_since`
- `<db>.yb.manifest` — dual-slot metadata v2 (catalog, SST references, seq/file ids, named snapshots)
- `<db>.yb.sst.<fileId>` — per-table/column-family SSTables
- `<db>.yb.lock` — process-exclusive lock file

## Documented limits (0.1.0)

- Single-process embedded engine; no distributed mode, replication or Raft.
- SQL has no JOIN, subquery, HAVING, secondary indexes or ALTER.
  `OR`, `IN (...)`, `LIKE` (`%`/`_`), `BETWEEN` and `GROUP BY` (grouped
  aggregates, no ORDER BY with GROUP BY) are supported; primary-key equality
  and range predicates are pushed down to bounded scans; LIMIT is applied
  after filtering/sorting.
- Time branching, rollups and vector indexes are not part of 0.1.0.
- `changes_since` is the in-session change view; use `log_changes_since(seq)`
  for durable change history from retained `.log` segments.
- Replication is log-shipping catch-up via `catch_up_from` (same host filesystem)
  rather than a network protocol; lagging replicas read old `known_seq`
  snapshots for eventual consistency.
- MemTables auto-flush when their shared entry count reaches
  `Options.auto_flush_entries` (default 10,000, set 0 to disable); explicit
  `flush()`/`compact()` are also available. Compaction can also trigger
  automatically when one column family has 8+ SSTs. Each SST keeps a bounded
  in-memory block cache (64 blocks); there is no separate background worker
  thread yet.
- Not a SQLite replacement; it does not read or write SQLite files.

## Relation to yanas

- `ysdb` is a component of the `yanas` umbrella project alongside `sim` and
  `dcn`.
- Dependency direction: `dcn -> ysdb` is optional and only through the C ABI;
  `sim` never depends on `ysdb`; `ysdb` never depends on `sim` or `dcn`.
- `ysdb` has its own version line and tests inside the `yanas` repository;
  release distribution is through `yanas` for now, with standalone assets
  deferred until after `yanas` 1.0.

## License

GNU General Public License v3.0 or later; see `LICENSE` and `COPYRIGHT`.
