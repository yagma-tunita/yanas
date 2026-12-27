# ysdb 0.1.0 release notes

**ysdb** is the embedded, time-aware wide-column database component of the
`yanas` project.

## Highlights

- Wide-column storage: row key, column families, sparse qualifiers, per-cell
  `(ts, seq)` versions, TTL, `AS OF TIMESTAMP`, `AS KNOWN SEQ`, `HISTORY`.
- Engine: segmented append log (`.yb.log` / `.yb.log.<n>`) with CRC32C and
  torn-tail recovery, MemTable (column-family hash + version-chain arena +
  ordered index), SST v2 (block-local hash directory, Bloom, index, footer CRC,
  bounded block cache), dual-slot Manifest v2, flush, automatic flush threshold,
  TTL/snapshot-aware compaction with automatic trigger, named snapshots.
- Eventual consistency support: retained log segments, durable
  `log_changes_since`, `applied_seq`/`latest_seq`, `catch_up_from` replica
  catch-up, `get_as_known`/`AS KNOWN SEQ` lagging reads, `prune_logs_before`,
  CLI `logs`/`sync`/`prune`.
- Concurrency: `&self` read paths, `Arc<RwLock<Database>>` parallel readers.
- SQL subset: CREATE/DROP TABLE (IF [NOT] EXISTS), CREATE/DROP SNAPSHOT, INSERT
  (optional column list), SELECT (AND/OR, IN, LIKE, BETWEEN, GROUP BY,
  ORDER BY, LIMIT, aggregates, AS OF/AS KNOWN/AS OF SNAPSHOT, HISTORY), UPDATE,
  DELETE; primary-key range pushdown.
- Interfaces: Rust library/KV helpers, CLI (`-c`, REPL, demo, check, logs,
  sync, prune, bench), C ABI (`include/ysdb.h`) with SQL exec/query and KV
  put/get/delete; C/C++ and Rust examples.
- Quality: unit tests across modules, concurrent reader test, crash/torn-tail
  and corruption tests, replica catch-up test, clippy/fmt gates, release build.

## Known limits

- Single-process embedded engine; replication is same-filesystem log catch-up
  (no TCP protocol yet).
- No JOIN, subquery, HAVING, secondary indexes or ALTER in SQL.
- Compaction is explicit or threshold-triggered; no dedicated background worker
  thread yet.
- No time branching, rollups or vector indexing (0.2+).
