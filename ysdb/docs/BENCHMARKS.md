# ysdb benchmarks

Reproduce with:

```sh
cargo build --release
target/release/ysdb bench 5000
```

or via the gate script:

```sh
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/gate6_bench.ps1
```

`ysdb bench [rows]` creates a temporary database, measures and verifies:

- `write`: `rows` point puts through the KV API (durable WAL, default Full sync)
- `read`, `scan`: point reads and prefix scan while data is in the MemTable
- `flush`: freeze MemTable to an SST, save the dual-slot Manifest, rotate the log
- `read_sst`, `scan_sst`: point reads and prefix scan after flush
- `write_extra`, `flush`, `compact`: write an additional 20% of rows and merge
  SSTs into a level-1 file (including snapshot/TTL-aware retention rules)
- `recovery`: close, reopen, read every original and extra key, and verify
  integrity (strict log replay + full SST block verification)
- resource metrics: `sst_files`, `sst_bytes`, `log_bytes`, `memtable_entries`,
  `changes`, `peak_alloc_bytes`, `current_alloc_bytes`

The binary installs a counting global allocator (`src/alloc.rs`) so
`peak_alloc_bytes` is a reproducible in-process allocation high-water mark
instead of an OS-specific RSS reading. `memtable_entries` is zero after flush;
`peak_alloc_bytes` includes the MemTable, opened SST handles, block caches and
the recovery reader. `Options.auto_flush_entries` (default 10,000) bounds the
MemTable between flushes, `Options.max_changes` (default 100,000) bounds the
in-session change buffer, each SST keeps at most 64 cached blocks, and tiered
compaction automatically merges a level into the next when it reaches
`Options.compaction_fanout` (default 4) files; the
`memory_structures_stay_bounded_by_options_and_auto_compaction` test verifies
these bounds with small limits, and explicit `compact()` folds all levels.

## Sample run (Windows, release build, 1.0.0, 2026-12-28)

```
ysdb bench rows=5000 write=1.4539446s read=5.7456ms found=5000 scan=4.0945ms scan_rows=5000 flush=28.4043ms read_sst=52.4071ms found_sst=5000 scan_sst=5.2068ms scan_sst_rows=5000 extra=1000 write_extra=284.1466ms compact=30.7716ms sst_files=1 sst_bytes=441464 log_bytes=461855 memtable_entries=0 changes=6000 recovery=73.664ms recovered=6000 peak_alloc_bytes=5466051 current_alloc_bytes=126148 ok=true
```

Notes and baseline comparison:

- Write throughput is dominated by per-batch `SyncMode::Full` WAL sync (the
  default durability mode). The earlier 1.0 baseline benchmark measured only
  `write/read/scan/flush` (5,000 rows: write ~1.42 s, read ~4.8 ms, scan
  ~3.1 ms, flush ~24 ms). The expanded benchmark adds post-flush SST reads,
  SST scans, extra writes, compaction, reopen recovery and allocation
  accounting; the corresponding `write` time stays in the same range, while
  `read_sst`/`recovery` expose SST block-cache/verification cost that the old
  benchmark did not measure. `Options.sync_mode = Normal` batching trades a
  durability window for higher write throughput.
- Reads/scans benefit from the MemTable hash chain + ordered index and the SST
  block-local hash directory + 64-block cache; `scan_bounded` merges MemTable
  and SST entries once per scan instead of resolving each cell with a separate
  SST rescan.
- `compact` merges the flushed SSTs and persists a new Manifest; `sst_files`
  returns to 1 and `sst_bytes` reflects the retained 6,000 versions.
- Recovery includes strict WAL replay, full SST block verification and reading
  all 6,000 keys; it is bounded by retained log segments and SST size.
- Numbers depend on hardware, filesystem and antivirus; rerun on the target
  machine before comparing. C/C++ ABI link and run checks are run by
  `scripts/gate7_c_abi.ps1` (gcc/g++ `-Wall -Wextra -Werror`, linked against
  `target/release/ysdb.dll` and executed).

