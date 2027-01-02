# ysdb 1.0 compatibility

Status: 1.0.0. Compatibility is verified by `tests/compatibility.rs` (run by
`scripts/gate8_compat.ps1`) and by the C/C++ ABI script
`scripts/gate7_c_abi.ps1`.

## Version

- `VERSION`, `Cargo.toml` package version, `ysdb --version`, and the C ABI
  `ysdb_version()` all report the same string: `1.0.0`.
- Database files carry their own format versions and CRC32C checksums; opening
  a newer/unsupported format version reports `Corrupt` rather than guessing.

## On-disk formats

| Artifact | Version | Compatibility / structure |
| --- | --- | --- |
| Database header `<db>.yb` | 1 | 32 bytes: magic `YANASDB\0`, version u32 LE, reserved fields, CRC32C over first 28 bytes |
| WAL/log record | 1/2 | `[type u8][payloadLen u32 LE][payloadCrc u32 LE][storedPayload]`; type 1 raw payload, type 2 greedy-LZ compressed payload (decompressed limit 64 MiB); CRC covers type, length and stored payload |
| SSTable | 4 (reader accepts 3 and 4) | magic `YSSST001` in 40-byte footer at EOF, version u32 LE=4, offsets to index/bloom/meta, footer CRC32C; data blocks are kind 1 raw or kind 5 greedy-LZ compressed (literal 1..128 / match 3..130, distance 1..65535) |
| Manifest | 2 (reader accepts 1 and 2) | dual 64 KiB slots `MAN1`, generation, payload length, CRC32C, catalog + SST refs + snapshot map |
| Table schema | 3 (reader accepts 1, 2 and 3) | version, name, PK, columns/families, TTL, versions, indexes, primary-key encoding (v3) |
| Log segment meta sidecar | 2 (reader accepts 1 and 2; optional) | v2 32 bytes: magic `YDBLMETA`, version u32 LE=2, max_seq u64 LE, segment length u64 LE, CRC32C over first 28 bytes; v1 24 bytes omits length. Used to skip covered non-active segments during open only when length/max_seq match |
| Topology file | 1 | `<db>.yb.topology`: magic `YTOPO001`, version u32 LE=1, redundancy_limit u32, partitions (name/start/optional end/replicas), trailing CRC32C |
| Key encoding | 1 | escaped row key `00 00`, cfId BE, escaped qualifier `00 00`, `~ts` BE, `~seq` BE; INT SQL primary keys use sign-bit-flipped big-endian in v3 schemas, legacy big-endian in v1/v2 schemas |

CRC/truncation/offset/duplicate-metadata corruption is reported as
`Corrupt`; see `tests/corruption_matrix.rs` and `docs/VERIFICATION.md` gate 2.
The manifest uses alternating generations so a torn write in one slot can fall
back to the previous valid slot; both invalid slots report `Corrupt`. The
initial schema-only Manifest slot is written when a new database is created so
a crash during the first flush never leaves an unrecoverable missing manifest.
The engine retains SST files and log segments needed by the older slot until a
subsequent manifest save overwrites it; unreferenced files are reclaimed by
`Database::garbage_collect()` / `ysdb gc` and at open. A v3 table schema adds
the primary-key encoding byte; older v1/v2 schemas decode as
`LegacyBigEndian`, so existing SQL databases keep their row-key mapping.

## Rust API

Public modules and types are stable for the 1.0 line:

- `ysdb::core::{catalog, clock, crc32c, db, error, fs, keys, log, manifest,
  memtable, sstable, types}`
- `ysdb::sql::{execute, split_statements, ExecResult, QueryResult, SqlValue}`
- `ysdb::ffi::{ysdb_version, ysdb_version_str}` and the `extern "C"` functions.

Additive helpers in 1.0 include `Database::stats() -> Result<DatabaseStats,
Err>`, `Database::fork_to`, `backup_to`, `put_vector`/`search_vectors`,
`rollup`, replication helpers (`apply_log_bytes`, `catch_up_from`,
`log_changes_since`, `prune_logs_before`), log-retention
`prune_logs_to_size`, storage maintenance `garbage_collect`, and MVCC read
snapshots via `Database::read_snapshot` / `ReadSnapshot`, explicit DML
transactions (`begin_transaction` / `commit_transaction` / `rollback_transaction`,
SQL `BEGIN`/`COMMIT`/`ROLLBACK`, RAII `Database::transaction()`), and C ABI
transaction/stats/verify entry points.

## C ABI

The hand-written header `include/ysdb.h` is BOM-free, has no Rust types, and
maps error codes 0..14 one-to-one to `ErrCode` discriminants:

```
0 OK, 1 IO, 2 CORRUPT, 3 INVALID_ARG, 4 NOT_FOUND, 5 EXISTS,
6 UNSUPPORTED, 7 SQL_SYNTAX, 8 SQL_SEMANTIC, 9 TYPE, 10 BUSY,
11 NOMEM, 12 INTERNAL, 13 RANGE, 14 READ_ONLY
```

Numeric values never change across versions. Exported symbols:
`ysdb_version`, `ysdb_open`, `ysdb_close`, `ysdb_errmsg`, `ysdb_exec`,
`ysdb_query`, `ysdb_put`, `ysdb_get`, `ysdb_delete`, `ysdb_prepare`,
`ysdb_step`, `ysdb_column_count`, `ysdb_column_name`, `ysdb_column_text`,
`ysdb_column_is_null`, `ysdb_column_int64`, `ysdb_column_double`,
`ysdb_finalize`, `ysdb_flush`, `ysdb_sync`, `ysdb_begin`, `ysdb_commit`, `ysdb_rollback`,
`ysdb_in_transaction`, `ysdb_savepoint`, `ysdb_rollback_to_savepoint`,
`ysdb_release_savepoint`, `ysdb_get_stats`, `ysdb_verify`, `ysdb_sync`,
`ysdb_exec_params`,
`ysdb_set_topology_bytes`, `ysdb_topology_get_bytes`, `ysdb_partition_for_key`,
`ysdb_config_default`,
`ysdb_open_with_config`.

The C header compatibility test checks every error code and symbol, and the
C/C++ link script compiles and runs `examples/c/abi_full.c` (all functions),
`examples/c/demo.c` and `examples/cpp/demo.cpp` against the release DLL using
`-Wall -Wextra -Werror`.

## Format change rules

Format versions are independent and bumped only for incompatible layout
changes; readers reject unknown versions as `Corrupt`. WAL/Manifest/SST
checksums and structural bounds are verified on open (`verify_on_open`) and by
`Database::verify_integrity()` / `ysdb check`. SQL syntax additions remain a
superset; existing statements and error classes are preserved.














