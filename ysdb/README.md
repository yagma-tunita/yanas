# ysdb (yanas db)

**ysdb** is the embedded storage component of the **yanas** project: a
lightweight, zero-configuration, time-aware wide-column database with a SQL
subset, multi-version cells, TTL, `AS OF`/`AS KNOWN` queries, crash recovery
and a C ABI. It is an independent component of `yanas`: it has its own version,
build, tests and release assets, and nothing in `sim` or `dcn` requires it.

Current status: **1.0.0 in-tree component of `yanas`** — storage engine,
temporal SQL, CLI, replication, C ABI, tests and benchmarks. It lives inside
the `yanas` repository and depends on the `yanas` repository for build/release
integration; it is **not published as a standalone release yet** — standalone
publishing is deferred until after `yanas` 1.0. See
[`docs/DESIGN.md`](docs/DESIGN.md) for the design and [`docs/API.md`](docs/API.md) for the Rust/SQL/CLI/C ABI reference.

## Features

- Wide-column model: row key, column family, qualifier, `ts` (valid time),
  `seq` (system write order), value; sparse columns and multiple versions.
- Durable storage: segmented WAL with CRC32C and torn-tail recovery, MemTable
  (column-family hash + version-chain arena + ordered index), SSTable v4
  (data blocks with block-local hash directory, index block, Bloom filter,
  meta, footer CRC; data blocks optionally LZ-compressed as block kind 5),
  dual-slot Manifest v2 with alternating generations,
  flush, tiered per-column-family compaction (level fanout, explicit full
  merge), atomic segment rotation, full-on-open
  and `ysdb check` integrity verification. Two-generation manifest retention
  keeps files referenced by the previous manifest slot, and startup/`ysdb gc`
  reclaims unreferenced SSTs and stale `.tmp` files.
- Temporal queries: `get_at`, `get_as_known`, `history`, TTL expiry (including
  TTL evaluated at `AS OF` time), `AS OF TIMESTAMP`, `AS KNOWN SEQ`,
  `HISTORY(col)`, named snapshots (`CREATE/DROP SNAPSHOT`, `AS OF SNAPSHOT`),
  persistent across restarts and pinned across compaction.
- Concurrent readers: read paths take `&self`; share a `Database` through
  `Arc<RwLock<Database>>` for parallel reads (writes/flush/compact take the
  exclusive lock). `Database::read_snapshot()` returns a `ReadSnapshot` pinned
  to its creation sequence with cloned MemTables and `Arc` SST handles; it
  stays consistent while the writer continues, compacts, prunes logs or runs
  GC, and is `Send + Sync` for concurrent snapshot readers.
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
  `COUNT(*)/SUM/MIN/MAX`, `GROUP BY/HAVING`, `AS OF`, `AS KNOWN`, `HISTORY`,
  `LIMIT n [OFFSET m]` / `OFFSET m`),
  `CREATE INDEX ... ON t(col)` / `DROP INDEX`, `UPDATE`,
  `DELETE`, two-table `[INNER | LEFT | RIGHT | FULL [OUTER]] JOIN ... ON a.col = b.col` (qualified or
  unambiguous unqualified columns), `CREATE/DROP SNAPSHOT`,
  `ALTER TABLE ADD/DROP COLUMN`, and explicit
  DML transactions (`BEGIN [TRANSACTION]` / `COMMIT [TRANSACTION]` /
  `ROLLBACK [TRANSACTION]`).
- CLI: `ysdb <db.yb> -c "SQL"`, no-arg REPL on `ysdb.yb`, `ysdb demo [path]`,
  `ysdb check <db.yb>`, `ysdb recover <db.yb>` (writable recovery + slot
  self-heal + deep verify), `ysdb restore <src> <dst>` (read-only source,
  marker-safe copy + target verification), `ysdb stats <db.yb>`, `ysdb gc <db.yb>`,
  `ysdb flush <db.yb>`, `ysdb compact <db.yb>`, `ysdb topology <db.yb>`,
  `ysdb logs <db.yb>`, `ysdb backup <src.yb> <dst.yb>`,
  `ysdb branch <src.yb> <dst.yb> [at_seq]` (historical fork/branch),
  `ysdb sync <src.yb> <dst.yb> [target_seq]`,
  `ysdb serve <db.yb> <addr> [--token t]`,
  `ysdb pull <addr> <dst.yb> [--token t]`,
  `ysdb export-partition <src.yb> <partition> <dst.yb>` (offline
  partition-only log export preserving source seqs),
  `ysdb prune <db.yb> <before_seq>`, `ysdb bench [rows]`, `ysdb --version`.
  Multi-statement `-c` exits non-zero if any statement fails.
- C ABI: [`include/ysdb.h`](include/ysdb.h) with `ysdb_open`, `ysdb_close`,
  `ysdb_exec`, `ysdb_query` (row callback), `ysdb_put/get/delete` (KV),
  `ysdb_prepare/step/column_*/finalize` (prepared statements), `ysdb_flush`,
  `ysdb_begin/commit/rollback/in_transaction`, `ysdb_get_stats`, `ysdb_verify`,
  `ysdb_config_default`, `ysdb_open_with_config`,
  `ysdb_errmsg`, `ysdb_version`; C and C++ examples in
  [`examples/c/demo.c`](examples/c/demo.c) and
  [`examples/cpp/demo.cpp`](examples/cpp/demo.cpp).
- Deterministic core: injectable `Clock` (`SystemClock`, `LogicalClock`),
  logical sequencing, CRC32C with a compile-time scalar table plus an
  x86_64 SSE4.2 mixed-assembly fast path (hand-written x64 routine, runtime
  CPUID detection, scalar fallback; differential-tested for every length and
  alignment). POSIX builds fsync the parent directory after SST/log file
  creation, rename and removal (Windows uses MoveFileExW with
  REPLACE_EXISTING|WRITE_THROUGH for atomic write-through renames); SST range
  scans use a whole-file range skip
  and binary search over the block index.
- Industrial 1.0 verification gates: subprocess crash recovery (abort at WAL,
  flush, compaction and snapshot points), WAL/SST/Manifest/checkpoint
  corruption matrix, deterministic fuzz/differential tests (key codec, log, SST
  blocks, SQL parser, index maintenance, temporal/compaction visibility),
  concurrent reader/writer stress, joint verification against real `sim`
  state/report/checkpoint/journal outputs, resource-bounded benchmarks and
  C/C++ ABI link tests. See [`docs/VERIFICATION.md`](docs/VERIFICATION.md),
  [`docs/SIM_VERIFICATION.md`](docs/SIM_VERIFICATION.md),
  [`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md) and
  [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md).
- Resource observability: `Database::stats()` reports MemTable entries/versions,
  SST count/bytes, log bytes, change buffer and snapshot counts; `ysdb bench`
  measures writes/reads/scans (MemTable and SST), flush, compaction, recovery
  and peak in-process allocation.

## Source layout

```
src/
├── main.rs          # thin binary entry (calls cli::run, counting allocator)
├── cli.rs           # CLI argument parsing, REPL, check/bench
├── alloc.rs         # counting global allocator for bench memory metrics
├── bin/
│   └── ysdb_crash_child.rs # subprocess crash-recovery helper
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
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo build --release
```

Full verification (all 8 gates, writing artifacts under `artifacts/`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify_1_0.ps1
```

## Storage files

For a database path `<db>.yb`:

- `<db>.yb` — fixed 32-byte header (magic, version, CRC32C)
- `<db>.yb.log` / `<db>.yb.log.<n>` — segmented append log (`[type][len][crc][payload]`, CRC32C; records >=64 bytes use type 2 greedy-LZ payload when smaller, type 1 raw otherwise); flush rotates to a new segment and retains old segments so replicas can catch up with `catch_up_from` / `log_changes_since`. Rotated segments get an advisory CRC'd `<segment>.meta` sidecar (`max_seq`); on open, non-active segments covered by the older durable manifest generation are skipped without decoding, while missing/invalid meta falls back to full replay. `verify_integrity` always replays every retained segment strictly.
- `<db>.yb.manifest` — dual-slot metadata v2 (catalog, SST references, seq/file ids, named snapshots)
- `<db>.yb.sst.<tableHex>.<cfId>.<fileId>` — per-table/column-family SSTables (SST v4; readers accept v3/v4; metadata records table name, cf_id, level, seq range and key range; repetitive data blocks use greedy LZ compression as block kind 5; opening verifies against the manifest)
- `<db>.yb.lock` — process-exclusive lock file

## Documented limits (1.0.0)

- Single-process embedded engine; no distributed mode, consensus or Raft.
  Replication is log-shipping (`catch_up_from`, `ysdb serve`/`pull`) against a
  single writer; replicas are read-mostly mirrors with eventual catch-up.
- SQL has no subquery; JOIN is limited to one two-table INNER/LEFT/RIGHT/FULL equi-join
  (`FROM a [INNER] JOIN b ON a.col = b.col`) with qualified/unambiguous
  column resolution, WHERE/ORDER BY/LIMIT, and rejects GROUP BY/HAVING,
  aggregates, HISTORY and self-joins. `ALTER TABLE ADD COLUMN` / `DROP COLUMN`
  evolve the sparse schema (dropped cells remain on disk but are hidden from
  SQL; dropping the primary key or an indexed column is rejected).
  `OR`, `IN (...)`, `LIKE` (`%`/`_`), `BETWEEN`, `GROUP BY` with `HAVING`
  (grouped aggregates, no ORDER BY with GROUP BY), and secondary indexes
  (`CREATE INDEX ... ON t(col)` / `DROP INDEX ... ON t`, equality lookups are
  accelerated by an in-memory value->row-key index rebuilt on open and
  maintained on writes) are supported; primary-key equality and range
  predicates are pushed down to bounded scans; LIMIT is applied after
  filtering/sorting.
- Backup: `backup_to` writes a `.backup.incomplete` marker first, copies main
  file, SSTs, retained logs and the manifest last, fsyncs files and parent
  directory, then removes the marker; `Database::open` rejects a target with a
  leftover marker as `Corrupt`. Opening a database whose main file exists but
  manifest is missing (or manifest exists without main file) reports `Corrupt`
  instead of creating an empty database or running GC, so SST data is never
  silently discarded.
- Historical branches are supported via `Database::fork_to` / `ysdb branch
  <src> <dst> [at_seq]` (replays retained log history up to `at_seq`, then the
  branch diverges independently).
- Vector values can be stored with `put_vector(table, key, &[f32])` and queried
  with `search_vectors(table, query, k)` (brute-force cosine similarity over
  the table; persisted like normal cells in qualifier `__vector`).
- Rollup/downsampling: `Database::rollup(source_table, time_column,
  value_column, bucket_us, dest_table, RollupAgg::{Sum,Avg,Min,Max,Count})`
  groups rows by `time / bucket_us` and writes `time` + `value` cells into the
  destination table. ANN vector indexes remain future work.
- Parameter binding (Rust/SQL): `sql::bind_params(sql, &[SqlValue])` and
  `sql::execute_params(db, sql, &[SqlValue])` safely substitute positional
  `?` placeholders outside strings/comments with typed INT/FLOAT/TEXT/BLOB
  literals (single quotes doubled, finite floats normalized, count checked;
  NULL supported; non-finite FLOAT rejected); add `NULL` literal / `IS NULL` / `IS NOT NULL` predicates, INSERT NULL omits a cell, UPDATE col=NULL writes a tombstone (NULL comparisons are false).
- Transactions: `begin_transaction()` / `commit_transaction()` /
  `rollback_transaction()` (SQL `BEGIN`/`COMMIT`/`ROLLBACK`) stage DML in
  memory with immediate read-your-writes visibility and rollback via saved
  MemTable/index/change state. `COMMIT` appends every staged op as one atomic
  WAL record (sync per `sync_mode`), so a crash before commit leaves no WAL
  trace and a torn commit tail is recovered as uncommitted. Schema/snapshot/
  DDL, flush, compaction, backup/prune and replication maintenance are rejected
  with `Busy` while a transaction is open. SQL DDL inside a transaction is
  rejected with `SQL_SEMANTIC`; CLI scripts roll back and fail non-zero on an
  error or an uncommitted transaction. Isolation requires exclusive access to
  the `Database` for the transaction duration (true for CLI/FFI single-handle
  sessions); other threads must not read through the same handle meanwhile.
- Read-only mode: `Options { read_only: true, .. }` / `ysdb_config.read_only`
  opens a database with a shared lock, does not truncate torn WAL tails, skips
  startup GC/cleanup and rejects all mutating operations with
  `ErrCode::ReadOnly` (`YSDB_ERR_READ_ONLY = 14`); multiple read-only handles
  may coexist while a writer is excluded, and read-only open never creates a
  lock file (lock-file-less backups can be opened on read-only media). Backup
  from a read-only source is supported and writes a target `.lock` file.
- Recovery observability: `Database::recovery_info()` reports segment count,
  meta-skipped/replayed segments, replayed batches, total torn-tail bytes and
  max replayed seq; `ysdb stats` prints these counters. Log meta v2 records
  both max_seq and segment byte length (length mismatch forces full replay).
  `verify_integrity` deeply checks strict log replay/sequence monotonicity,
  sidecar meta consistency, duplicate/missing/mismatched SST refs in both
  durable manifest generations, snapshots <= applied_seq, and every SST block.
- Partitioning & replica redundancy: a persistent topology file
  (`<db>.yb.topology`, CRC32C) defines contiguous key-range partitions and a
  hard `redundancy_limit`; each partition declares replicas in
  `1..=redundancy_limit`. `Topology::partition_for_key` / `assign_replicas`
  (and `Database` wrappers) resolve the owning partition and deterministically
  select at most the partition's effective replica count from available nodes.
  Topology is copied by backups, validated on open, and shown by
  `ysdb topology <db.yb>`.
- `changes_since` is the in-session change view; use `log_changes_since(seq)`
  for durable change history from retained `.log` segments.
- Replication supports local log-shipping catch-up via `catch_up_from` and a
  TCP log pull (`ysdb serve` / `ysdb pull`) with watermark-based incremental
  batches and an optional shared `--token` (compared in constant time, max
  1024 bytes). The server handles clients concurrently (bounded to 16 active
  connections), applies 10 s handshake / 30 s write timeouts and rejects
  oversized pull frames/streams (64 MiB per frame, 512 MiB per pull); lagging
  replicas read old `known_seq` snapshots for eventual consistency.
- MemTables auto-flush when their shared entry count reaches
  `Options.auto_flush_entries` (default 10,000, set 0 to disable); explicit
  `flush()`/`compact()` are also available. Tiered compaction automatically
  merges a level's SSTs into the next level when it reaches
  `Options.compaction_fanout` files (default 4; 0 disables); explicit
  `compact()` still folds every level of a column family into one level-1
  SST. Automatic tiered compaction runs in a background worker thread: it
  merges/reads selected SSTs and writes a `.bg` temp SST off the write path,
  then the main thread atomically renames it and installs the new manifest on
  the next poll/flush/compact (`wait_background_compaction()` waits explicitly;
  `Drop` joins the worker). Only one job runs at a time and a write-stall
  backpressure threshold bounds pending SSTs. Each SST keeps a bounded
  in-memory block cache (64 blocks). The in-session `changes_since` buffer is
  bounded by
  `Options.max_changes` (default 100,000; 0 disables the cap); durable change
  history comes from retained log segments via `log_changes_since`.
- `SyncMode::Normal` can be made durable explicitly with `Database::sync()` /
  `ysdb_sync()`; `SyncMode::Full` fsyncs every WAL append.
- `ysdb check` / `ysdb stats` / `ysdb logs` / `ysdb backup` source / `ysdb serve`
  open the source database read-only (shared lock, no GC, no WAL truncation,
  no lock-file creation for lock-less backups); `ysdb check` / `verify_integrity`
  re-verifies the manifest, every SST block
  (full CRC and metadata match) and replays log segments in strict mode.
- The C header is BOM-free and documented; it is checked with both C and C++
  compilers (`gcc -Wall -Wextra -Werror`, `g++ -Wall -Wextra -Werror`), linked
  against `ysdb.dll` and run in the release validation
  (`scripts/gate7_c_abi.ps1`; `examples/c/abi_full.c` exercises every ABI
  function).
- `ysdb bench` runs writes, MemTable/SST reads and scans, flush, compaction,
  reopen recovery and allocation peak accounting; see
  [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) for the reproducible sample and
  resource-bound explanation.
- Verification scripts and committed sim fixtures live under `scripts/` and
  `tests/fixtures/sim/`; all gate outputs are reproduced by
  `scripts/verify_1_0.ps1`.
- Limits: one WAL record/batch is capped at 64 MiB, a manifest slot at 64 KiB
  (catalog + SST references + snapshots), and `Options.auto_flush_entries`
  bounds memtable growth between flushes. `Options` also enforces
  `max_key_bytes` (64 KiB), `max_qualifier_bytes` (64 KiB), `max_value_bytes`
  (16 MiB), `max_batch_ops` (100,000) and `max_name_bytes` (255) on public
  writes. `Options.log_retention_bytes` (default 256 MiB, 0 disables) prunes
  covered inactive log segments oldest-first after flush while never removing
  a segment still needed by either durable manifest generation. A locked
  database open returns `Busy`.
- SQL `INT` primary keys use order-preserving signed encoding (sign bit
  flipped) in new v3 table schemas; databases created with v1/v2 schemas keep
  their legacy big-endian key mapping and remain readable.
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




































