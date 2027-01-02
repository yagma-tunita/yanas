# ysdb 1.0 verification gates

All verification scripts and artifacts live inside `D:\yanas\ysdb`:

- scripts: `scripts/gate*.ps1`, `scripts/verify_1_0.ps1`
- deterministic artifacts (written by the scripts): `artifacts/gate*.txt`,
  `artifacts/bench-release.txt`, `artifacts/verification-summary.txt`
- sim fixtures/workflow: `tests/fixtures/sim/`, `docs/SIM_VERIFICATION.md`

Run everything with:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify_1_0.ps1
```

The script stops on the first failing gate and writes
`artifacts/verification-summary.txt` with `PASS`/`FAIL` per gate.

| Gate | Requirement | Primary tests / scripts | Evidence |
| --- | --- | --- | --- |
| 1 | Subprocess crash recovery: child writes/aborts at multiple points; parent reopens and verifies | `src/bin/ysdb_crash_child.rs`, `tests/crash_recovery.rs`, `scripts/gate1_crash.ps1` | `artifacts/gate1_crash.txt` — WAL-only abort, partial WAL append, flush stages (SST write/sync/rename before+after, manifest partial write/sync, log rotate), compaction crash stages, snapshot manifest crash, background-compaction .bg write abort + stale cleanup, torn transaction commit record discard, crash during manifest-heal write + fallback/reopen repair |
| 2 | Corruption matrix for WAL/log, SST, Manifest, checkpoint metadata; all report `Corrupt`, no panic/silent empty | `tests/corruption_matrix.rs`, `scripts/gate2_corruption.ps1` | `artifacts/gate2_corruption.txt` — bad types/lengths/CRC/op-kind/UTF-8, strict torn tails, read-only log reader, SST magic/version/footer/block/entry/truncation matrix, lazy-open read errors, manifest zero-length/truncation/slot fallback/both-slots/oversized/version/snapshot metadata/missing SST |
| 3 | Deterministic fuzz/differential tests: key codec, log decode, SST block decode, SQL parser, index maintenance, TTL/snapshot/compaction visibility | `src/core/{keys,log,sstable}.rs` tests, `src/sql/tests.rs`, `src/core/db/tests.rs`, `scripts/gate3_fuzz.ps1` | `artifacts/gate3_fuzz.txt` — fixed-seed xorshift loops, 1,000-key codec roundtrip/order, 500 log roundtrips + 3,000 random decodes, SST block decode fuzz + 12 random SST vs `BTreeMap` differentials, SQL parser/executor fuzz with mutations, index maintenance model, TTL/snapshot/compaction visibility differential |
| 4 | Concurrency stress: parallel readers with writer/flush/compaction; no deadlock/race/corruption | `tests/concurrency_stress.rs`, `scripts/gate4_concurrency.ps1` | `artifacts/gate4_concurrency.txt` — 5 reader threads + writer doing puts, flushes, compactions, snapshots, scans, `stats()`, final reopen and integrity check |
| 5 | Joint verification with sim outputs (state, experiment-report, checkpoint, journal) and documented workflow | `tests/fixtures/sim/`, `tests/sim_joint.rs`, `scripts/gate5_sim.ps1`, `docs/SIM_VERIFICATION.md` | `artifacts/gate5_sim.txt` — JSON/CSV/journal/checkpoint metadata ingestion, SQL checks, `AS OF`/`AS KNOWN`/snapshot/time travel, compaction-pinned snapshot, reopen verification |
| 6 | Performance/resource benchmarks documented and reproducible; memory bounded | `ysdb bench` (`src/cli.rs`, `src/alloc.rs`), `tests` memory bound test, `scripts/gate6_bench.ps1`, `docs/BENCHMARKS.md` | `artifacts/gate6_bench.txt`, `artifacts/bench-release.txt` — write/read/scan/flush/SST read+SST scan/compact/recovery/peak allocation metrics; bounded MemTable/changes/SST test |
| 7 | Every CLI subcommand and C ABI function exercised; C/C++ link test; every SQL statement/feature tested | `tests/cli.rs`, `src/ffi.rs` tests, `src/sql/tests.rs`, `scripts/gate7_cli_sql.ps1`, `scripts/gate7_c_abi.ps1`, `examples/c/abi_full.c` | `artifacts/gate7_cli_sql.txt`, C compiler/g++ link+run output — REPL, demo, read-only check/stats/logs/backup-serve paths, recover (heal + verify), restore (copy + verify + existing target refusal), stats, gc, flush, compact, topology, single/multi-partition filtered pull preserving source seq gaps, offline export-partition CLI and Rust `export_partition_to` catalog/data filtering, stats, invalid-partition and existing-target refusal, logs, backup, branch, sync, serve, pull (including a stalled partial-handshake client alongside a successful pull), prune, bench, version/help; all exported ABI functions (including config default/open_with_config validation, topology bytes/partition lookup, sync, typed exec_params) and error paths; SQL DDL/DML/queries/predicates/aggregates/temporal/indexes/TTL/types/errors |
| 8 | Version/format/API compatibility and full docs; `cargo fmt/clippy/test/release` clean | `tests/compatibility.rs`, `docs/COMPATIBILITY.md`, `docs/*`, `scripts/gate8_compat.ps1` | `artifacts/gate8_compat.txt` — `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets`, `cargo build --release`, version/header/error-code/on-disk format golden tests |
| 9 | Production hardening: two-generation manifest fallback, GC/temp cleanup, fallback-safe log pruning and retention, resource limits, signed INT PK ordering with legacy schema compatibility, LIKE memory safety, `stats`/`gc` CLI, x64 assembly CRC32C differential tests | `tests/production_hardening.rs`, `src/core/crc32c.rs` tests, `scripts/gate9_hardening.ps1` | `artifacts/gate9_hardening.txt` — startup/orphan GC, old SST retention + newest-slot corruption fallback reopen, older-manifest-aware prune + fallback replay, bounded automatic log retention, InvalidArg limits without state mutation, negative INT PK ordering/ranges/update/delete + reopen, legacy schema decode, large LIKE inputs, CLI stats/gc, hardware-vs-scalar CRC32C every length/alignment, tiered auto-compaction across many levels preserving current/snapshot/history state and reopening, MVCC `ReadSnapshot` consistency under concurrent writer/flush/compaction/GC/log-prune with forced manifest rotation, DML tx commit/rollback/index restore/DDL-Busy guards, no WAL trace before commit, commit-fault rollback and WAL truncation, CLI transaction commit/rollback/uncommitted-exit, nested savepoint rollback/release/index-restore and final-commit-only WAL sequence (SQL + C ABI), SQL positional parameter binding typed/quoted/injection-safe/placeholder-in-comment handling and count/type errors, NULL literal/IS NULL/IS NOT NULL/INSERT NULL omission/UPDATE to tombstone/index maintenance, LIMIT/OFFSET after ORDER BY/GROUP BY/aggregates with error paths, Windows write-through atomic rename replace test, explicit sync forcing Normal-mode WAL fsync and read-only rejection, missing-manifest/missing-main open rejection without GC deletion, marker-guarded backup and incomplete-backup marker rejection, ALTER TABLE ADD/DROP COLUMN schema evolution with NULL backfill, index/PK drop guards, reopen persistence and DDL-in-tx rejection, two-table INNER/LEFT/RIGHT/FULL JOIN qualified/ambiguous columns and NULL padded sides, joins with WHERE/ORDER/LIMIT and invalid-join errors, recovery counters/torn-tail accounting and deep verify meta mismatch detection, topology validation/redundancy cap/replica assignment/`replica_plan` under-replication/duplicate-node rejection/persistence/backup/corruption and CLI `--nodes` plan, manifest-slot fallback reporting, read-only non-mutating fallback + deep-verify corruption, writable auto-heal to dual valid slots, background compaction worker install/cleanup with concurrent flushes and Drop join, read-only shared-lock opens/mutation rejection/no torn-tail truncation/no-create-missing and backup from read-only, lock-file-less read-only backup open without creating a lock, covered-log sidecar skip with corrupt/missing-meta fallback and strict verify detection, SST v4 LZ block compression roundtrip/edge lengths/corrupt-stream fuzzing and compressed-block corruption handling, WAL type-2 compressed record roundtrip/torn/corrupt handling |

## Design notes verified by the gates

- New database opening writes an initial empty Manifest slot so a crash during
  the first flush still leaves a valid older generation while WAL replay
  recovers committed data.
- Flush/compaction remove stale `.tmp` files before writing, track created
  files for cleanup on errors, and restore manifest metadata if a manifest
  write fails; compaction leaves old SST in-memory handles intact until the new
  Manifest is saved.
- Log readers for replication/prune/integrity open files read-only and do not
  truncate torn tails; `Database::open` (lenient) truncates only an incomplete
  torn tail, while `ReplayMode::Strict` reports any truncation as `Corrupt`.
- SST footer offsets and block lengths are bounds-checked before allocation or
  reads; block decode uses saturating cursor arithmetic so malformed payloads
  return `Corrupt` instead of panicking.
- Automatic compaction triggers when a column family has 8+ SSTs; stats expose
  MemTable/SST/log/change/snapshot sizes for resource tests.
- SSTs and WAL segments are retained for both durable manifest generations;
  corruption of the newest slot falls back to the older slot with all
  referenced SSTs and required log segments still present. GC runs on open,
  after manifest saves, and via `ysdb gc`; stale `.tmp` and unreferenced SSTs
  are deleted only when neither valid slot references them.
- Public writes enforce configured key/qualifier/value/batch/name limits before
  WAL append and use checked sequence arithmetic; rejected writes leave state
  unchanged. SQL tables created by v3 schemas use sign-bit-flipped INT primary
  keys for correct signed ordering and range pushdown, while legacy v1/v2
  schemas keep raw big-endian keys.

## Results (2026-12-28, Windows x86_64 MSVC, release 1.0.0)

`scripts/verify_1_0.ps1` was executed in `D:\yanas\ysdb`; all gates passed and
the summary is in `artifacts/verification-summary.txt`. Individual gate exits
and outputs are recorded in the corresponding `artifacts/gate*.txt` files.







































