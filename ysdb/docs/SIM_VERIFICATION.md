# Joint verification with yanas sim

Gate 5 uses real outputs produced by the sibling simulator (`D:\yanas\sim`)
as a ysdb workload. Files are stored under `tests/fixtures/sim/` and all
writes stay inside `ysdb`.

## Workflow

1. `tests/fixtures/sim/workload.txt` builds a two-endpoint topology with a UDP
   sink and flow, starts a journal, runs the simulation, emits two experiment
   reports (CSV and JSON) and two `state` JSON snapshots, and writes a
   checkpoint (`checkpoint <path>`) after the first report.
2. Regenerate the fixtures with the simulator:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File tests/fixtures/sim/reproduce.ps1
   ```

   `reproduce.ps1` runs `ysn.exe tests/fixtures/sim/workload.txt`, captures
   stdout/stderr as ASCII/UTF-8 text, and splits the committed fixtures in
   `tests/fixtures/sim/out/`:

   - `state_0.json`, `state_1.json` — `state` JSON snapshots at two sim times
   - `report_0.csv`, `report_1.csv` — `experiment-report csv` outputs
   - `report_0.json`, `report_1.json` — `experiment-report json` outputs
   - `journal.txt`, `workload.journal` — simulator journal entries
   - `checkpoint.snap`, `workload.snap` — simulator checkpoint (header,
     binary state, scene JSON and embedded journal)
   - `stdout.txt` — simulator transcript including the checkpoint summary line

   The committed outputs are sufficient when `ysn.exe` is unavailable; the
   regeneration script verifies the same layout when it is present.
3. Run the joint test (or the gate script, which regenerates when possible):

   ```powershell
   cargo test --test sim_joint -- --nocapture
   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/gate5_sim.ps1
   ```

## What `tests/sim_joint.rs` verifies

- **Parser/metadata checks:** parses the simulator JSON (without external
  crates), CSV, journal and checkpoint files. The checkpoint header fields
  (`YANAS-CHECKPOINT 1`, `sim 0.2.2`, `time`, `seq`, `digest`, `content`,
  `state`, `scene`, `journal`) are checked against the simulator stdout summary
  line and embedded journal; scene/device counts are validated.
- **Ingestion into ysdb:** creates typed SQL tables (`sim_journal`,
  `sim_reports`, `sim_devices`, `sim_checkpoints`) and writes every simulator
  record with `ts = 2024-01-01 00:00:00 UTC + sim_time_ns / 1000`, using
  explicit valid-time timestamps so SQL `AS OF TIMESTAMP`, `AS KNOWN SEQ`,
  `HISTORY` and named snapshots all exercise ysdb temporal paths.
- **Query/differential checks:**
  - CSV and JSON experiment reports agree field-by-field for time, device/link
    counts, frames, bytes, throughput and UDP sink metrics.
  - SQL reads of `sim_reports` match JSON values; `SUM`/`MAX` aggregates match
    the simulator metrics.
  - `sim_devices` rows match per-device port aggregates from the state JSON.
  - `sim_journal` rows match every journal entry in order; `LIKE 'run %'` and
    `sim_time_ns = 0` predicates match the sim transcript.
  - `sim_checkpoints` matches the checkpoint header and embedded journal.
- **Time travel / snapshots:** the first three journal entries, state `0`,
  report `0` and checkpoint metadata are ingested, flushed, and pinned with a
  named snapshot (`sim_checkpoint`); the later journal entries, state `1` and
  report `1` are then ingested, flushed and compacted. The test checks:
  - current queries return the latest state/report/journal (e.g. device A
    `tx` = state 1, two reports, five journal entries),
  - `AS OF SNAPSHOT sim_checkpoint` and `AS KNOWN SEQ <snapshot seq>` return
    the checkpoint-era rows,
  - `AS OF TIMESTAMP '2024-01-01 00:00:04'` returns report 0 and state 0 while
    excluding report 1/state 1 (timestamped at 00:00:05),
  - `HISTORY(tx)` for device A returns state 1 then state 0 values.
- **Persistence:** all checks run again after closing and reopening the
  database; compaction runs with the snapshot pinned and `verify_integrity`
  validates WAL replay and every SST block.

The simulator itself is never modified by ysdb tests or scripts.
