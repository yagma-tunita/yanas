# ysdb API overview

`ysdb` is the in-tree embedded wide-column database component of `yanas`.
See `README.md` for storage layout and SQL syntax; `docs/DESIGN.md` for the
full design.

## Rust

```rust
use ysdb::core::catalog::TableSchema;
use ysdb::core::db::{Database, Options, WriteOp};

let mut db = Database::open("app.yb")?;
```

### Opening / lifecycle

- `Database::open(path)` — default `StdFs`, `SystemClock`, `Options::default()`
- `Database::open_with(path, fs, clock, options)` — injectable `FileSystem`,
  `Clock` (`LogicalClock` for deterministic tests), `Options`
  (`sync_mode`, `replay_mode`, `create_if_missing`, `verify_on_open`,
  `auto_flush_entries`, `max_changes`, `max_key_bytes`, `max_qualifier_bytes`,
  `max_value_bytes`, `max_batch_ops`, `max_name_bytes`, `log_retention_bytes`,
  `compaction_fanout`)
- `sync()` — fsync the active WAL segment (explicit durability point for
  `SyncMode::Normal`; rejected with `ReadOnly` on read-only databases)
- `flush()` — freeze MemTables to SSTs, update Manifest, rotate log segment;
  also persists pending catalog changes when memtables are empty
- `compact()` — TTL/snapshot-aware full merge per `(table, cf)` into one
  level-1 SST; automatic tiered compaction merges a level into the next when it
  reaches `Options.compaction_fanout` (default 4)
- `verify_integrity() -> IntegrityReport` — strict log replay plus full block
  verification and manifest metadata checks for every referenced SST
- `stats() -> Result<DatabaseStats, Err>` — tables, SST count/bytes, MemTable
  entries/versions, retained log bytes, change-buffer and snapshot counts,
  applied sequence (used by benchmarks and bounded-memory tests)
- `recovery_info() -> &RecoveryInfo` — open-time log recovery counters
  (segments, meta-skipped/replayed, replayed batches, truncated tail bytes,
  max replayed seq)
- `topology()`, `set_topology(Topology)`, `partition_for_key(key)`,
  `replicas_for_key(key, nodes)` — persistent key-range partition map with a
  hard redundancy cap; `Topology::new/validate/assign_replicas` and
  `PartitionSpec`, `ReplicaAssignment`, `replica_plan(nodes)` are in
  `ysdb::core::topology` (node names must be unique/non-empty; empty node list
  yields an under-replicated plan)
- `garbage_collect() -> Result<usize, Err>` — delete stale SST `.tmp` files and
  SST files referenced by neither durable manifest generation; also runs on
  open and after manifest saves

### Wide-column / KV API

- `create_table(TableSchema)`, `drop_table(name)`, `create_family(table, family)`
- `put(table, row_key, family, qualifier, value) -> (ts, seq)`
- `put_versioned(...)`, `delete(...)`
- `write_batch(Vec<WriteOp>) -> Vec<(ts, seq)>` (atomic, consecutive seq)
- `read_snapshot() -> ReadSnapshot` — consistent in-memory MVCC read view
  pinned to the current `seq`; `ReadSnapshot` is `Send + Sync` and exposes
  `seq`, `now_micros`, `catalog`, `get`, `get_kv`, `get_at`, `get_as_known`,
  `history`, `scan`, `scan_bounded`, `lookup_index`, `scan_kv`,
  `search_vectors` without taking the database write lock
- `get`, `get_at(valid_ts)`, `get_as_known(valid_ts, known_seq)`
- `history(table, row, family, qualifier, known_seq)`
- `scan(table, row_prefix, family, valid_ts, known_seq)`
- `scan_bounded(table, start_key, end_key, family, valid_ts, known_seq)`
- `put_if`, `delete_if`
- `begin_transaction()`, `commit_transaction()`, `rollback_transaction()`,
  `in_transaction()` — explicit DML transactions; staged reads are visible on
  the handle, commit writes one atomic WAL record, rollback restores
  MemTables/indexes/changes/seq; DDL, snapshots, flush/compact/backup/prune and
  replication helpers return `Busy` while active; `savepoint(name)`,
  `rollback_to_savepoint(name)`, `release_savepoint(name)` implement partial
  rollback inside the active transaction
- `transaction() -> Result<Transaction<'_>, Err>` — RAII transaction guard
  that dereferences to `Database`, has `commit()`/`rollback()`, and rolls back
  on drop if neither was called
- KV helpers (auto-create table, `cf_default`, qualifier `v`):
  `ensure_table`, `put_kv`, `get_kv`, `delete_kv`, `scan_kv`

### Temporal / indexing / advanced

- `create_snapshot(name)`, `drop_snapshot(name)`, `snapshots()`, `snapshot_seq(name)`
- `create_index(table, name, col)`, `drop_index(table, name)`, `lookup_index`
- `put_vector(table, key, &[f32])`, `search_vectors(table, query, k)`
- `rollup(source_table, time_col, value_col, bucket_us, dest_table, RollupAgg)`

### Replication / history

- `log_segments()`, `log_changes_since(seq)`, `log_path()`
- `applied_seq()`, `latest_seq()`, `catch_up_from(source_base, target_seq)`
- `apply_log_bytes(bytes)` — validates the whole incoming stream (sequence
  continuity, catalog, column families) before appending; returns op count;
  `apply_filtered_log_bytes(bytes)` allows source sequence gaps for
  partition-filtered replication streams
- `prune_logs_before(seq)` — only deletes non-active segments already covered
  by `last_seq` in every durable manifest slot; `prune_logs_to_size(limit)` —
  oldest-first covered-segment pruning to a byte budget (also applied
  automatically after flush when `Options.log_retention_bytes > 0`, default
  256 MiB)
- `fork_to(source, target, at_seq)` — refuses an existing target and cleans up
  partial files on failure; `backup_to(target)` — marker-guarded backup copies
  main file, SSTs, retained logs and the manifest last, fsyncs files/directory
  and removes the `.backup.incomplete` marker only on success (cleans up partial
  output on in-process failure; leftover marker is rejected as `Corrupt` on open)
- TCP log pull: `ysdb serve <db> <addr> [--token t]` / `ysdb pull <addr>
  <dst> [--token t]`. The server prints `listening on <addr>` (supports
  `127.0.0.1:0`) and streams framed log records followed by a zero terminator;
  `0xFFFFFFFF` signals auth/stream failure to the client. Request layout:
  `token_len u16 LE`, `token bytes`, `since u64 LE`, `filter_len u16 LE`,
  `filter bytes` (empty = full stream, otherwise comma-separated topology
  partition names;
  filtered stream sends catalog ops plus matching row-key ops as one-op
  batches preserving original seqs). Connections are
  served concurrently (up to 16 active), handshake reads time out after 10 s
  and writes after 30 s, tokens are constant-time compared and limited to
  1024 bytes, frames are limited to 64 MiB + framing and a pull stream is
  capped at 512 MiB. A stalled handshake therefore cannot block other pulls.

### Concurrency

Read APIs take `&self`; wrap in `Arc<RwLock<Database>>` for parallel readers.
Writes, flush, compact take the exclusive lock. `read_snapshot()` clones the
current MemTables/catalog/index map and shares immutable SST handles via `Arc`,
so the returned snapshot can be read concurrently with later writer activity
and compaction/GC without holding the database lock.

## SQL (via `ysdb::sql` / CLI / C ABI)

```sql
CREATE TABLE [IF NOT EXISTS] t (id INT PRIMARY KEY, v TEXT FAMILY cf, ...)
  [WITH (ttl = '30d', versions = 3)];
DROP TABLE [IF EXISTS] t;
CREATE [UNIQUE]? INDEX [IF NOT EXISTS] idx ON t (col);
DROP INDEX [IF EXISTS] idx ON t;
INSERT INTO t [(cols...)] VALUES (...), (...);
SELECT * | col | COUNT(*) | SUM/MIN/MAX(col)
  FROM t [[INNER | LEFT | RIGHT | FULL [OUTER]] JOIN t2 ON t.col = t2.col]
  [AS OF TIMESTAMP 'YYYY-MM-DD HH:MM:SS[.ffffff]' | AS OF SNAPSHOT name]
  [AS KNOWN SEQ n]
  [WHERE pred [AND pred...] [OR ...]]   -- = != < <= > >=, LIKE, IN, BETWEEN
  [GROUP BY col,...] [HAVING agg op lit [AND ...]]
  [ORDER BY col [ASC|DESC],...] [LIMIT n [OFFSET m]];
UPDATE t SET col = lit,... [WHERE ...];
DELETE FROM t [WHERE ...];
CREATE SNAPSHOT name; DROP SNAPSHOT name;
ALTER TABLE t ADD [COLUMN] col TYPE [FAMILY f];
ALTER TABLE t DROP [COLUMN] col;
BEGIN [TRANSACTION]; COMMIT [TRANSACTION]; ROLLBACK [TRANSACTION];
SAVEPOINT name; ROLLBACK [TRANSACTION] TO [SAVEPOINT] name; RELEASE [SAVEPOINT] name;
```

`ysdb::sql::bind_params(sql, &[SqlValue])` substitutes positional `?`
placeholders outside string literals and `--` comments with safely rendered
typed literals (TEXT quotes doubled, BLOB hex, FLOAT finite with decimal,
count checked; NULL supported as SQL `NULL`; non-finite FLOAT rejected with `TYPE`; count mismatch
`INVALID_ARG`). `ysdb::sql::execute_params(db, sql, params)` binds then
executes. NOTE: this is Rust/SQL helper binding; C `ysdb_prepare` remains
immediate execution without bind parameters.

`ysdb::sql::execute(&mut Database, sql)` executes one statement and returns
`ExecResult::{Rows(QueryResult), Affected{rows}}`;
`ysdb::sql::split_statements(sql)` splits a multi-statement script.

## CLI

```
ysdb [db.yb] [-c "SQL"]        # REPL (default ysdb.yb) or one-shot SQL
ysdb demo [path]
ysdb check <db.yb>             # read-only integrity report (strict verify)
ysdb recover <db.yb>           # writable recovery/heal + full verification
ysdb restore <src> <dst>       # read-only source, marker-safe copy + verify
ysdb export-partition <src> <partition> <dst>  # offline filtered partition export
ysdb stats <db.yb>             # read-only engine counters and sizes
ysdb gc <db.yb>                # reclaim unreferenced SST and temp files
ysdb flush <db.yb>             # flush memtables and rotate the log
ysdb compact <db.yb>           # full per-column-family compaction
ysdb logs <db.yb>              # read-only log segment listing
ysdb branch <src.yb> <dst.yb> [at_seq]
ysdb backup <src.yb> <dst.yb>
ysdb sync <src.yb> <dst.yb> [target_seq]
ysdb serve <db.yb> <addr> [--token t]
ysdb pull <addr> <dst.yb> [--token t] [--partition name[,name...]]
ysdb prune <db.yb> <before_seq>
ysdb bench [rows]              # write/read/scan/flush/compact/recovery/memory metrics
ysdb --version
```

## C ABI (`include/ysdb.h`)

- `ysdb_open`, `ysdb_close`, `ysdb_errmsg`, `ysdb_version`, `ysdb_flush`, `ysdb_sync`
  (`ysdb_version` returns the Cargo package version, currently `1.0.0`)
- `ysdb_begin`, `ysdb_commit`, `ysdb_rollback`, `ysdb_in_transaction`,
  `ysdb_savepoint`, `ysdb_rollback_to_savepoint`, `ysdb_release_savepoint`
- `ysdb_get_stats(db, ysdb_stats *out)` and `ysdb_verify(db,
  ysdb_integrity *out)`; structs use `uint64_t` fields for ABI stability
- `ysdb_exec_params(db, sql, const ysdb_value *params, nparams)` executes one
  SQL statement with positional `?` parameters; `ysdb_value.kind`: 0=NULL,
  1=INT (`int_val`), 2=FLOAT (`float_val`), 3=TEXT (NUL-terminated UTF-8),
  4=BLOB (`blob` + `len`); non-finite floats/unknown kind/null pointers return
  `INVALID_ARG`/`TYPE`
- `ysdb_set_topology_bytes(db, data, len)` / `ysdb_topology_get_bytes(db, out,
  *inout_len)` exchange canonical `YTOPO001` topology bytes (NULL out queries
  required size; too small returns `RANGE`; missing topology returns `NOT_FOUND`)
- `ysdb_partition_for_key(db, key, key_len, out_name, *inout_len, out_replicas)`
  resolves a key range partition and effective replica count (`*inout_len`
  includes trailing NUL; NULL out_name queries required size)
- `ysdb_config_default(ysdb_config *out)` and `ysdb_open_with_config(path,
  cfg, out)`: configure sync/replay mode, create/verify flags, auto-flush,
  max_changes, write limits, log retention and compaction fanout across the
  C boundary (`size` must equal `sizeof(ysdb_config)`; NULL cfg uses defaults)
- `ysdb_exec(db, sql)`, `ysdb_query(db, sql, callback, user)`
- KV: `ysdb_put`, `ysdb_get`, `ysdb_delete` (default table/family/qualifier `v`)
- Prepared statements: `ysdb_prepare`, `ysdb_step`, `ysdb_column_count`,
  `ysdb_column_name`, `ysdb_column_text`, `ysdb_column_is_null`,
  `ysdb_column_int64`, `ysdb_column_double`, `ysdb_finalize`
- `ysdb_get` buffer sizing: `*out_len` is input capacity and output length.
  Pass `out = NULL` to query the required size in `*out_len` (returns
  `YSDB_OK`); with a non-null too-small buffer returns `YSDB_ERR_RANGE` and
  stores the required size in `*out_len`; missing keys return
  `YSDB_ERR_NOT_FOUND` with `*out_len = 0`.
- Errors map 1:1 to `ErrCode` discriminants (0 OK, 1 IO, 2 CORRUPT, ... 13 RANGE, 14 READ_ONLY).
- Both C (`examples/c/demo.c`) and C++ (`examples/cpp/demo.cpp`) examples
  include the shared header. Compile checks: `gcc -std=c11 -Wall -Wextra
  -Werror -Iinclude -fsyntax-only examples/c/demo.c` and `g++ -std=c++17
  -Wall -Wextra -Werror -Iinclude -fsyntax-only examples/cpp/demo.cpp`.
- A locked database returns `YSDB_ERR_BUSY` (code 10).































