# yanas 0.2.2 release notes

**Release:** yanas 0.2.2  
**Date:** 2026-12-21  
**Components:** `sim` 0.2.2 (released), `dcn` 0.3 scaffold

## Project consolidation and component rename

0.2.2 is the final 0.2.x release and the first release presented under the
unified **yanas** project. For project rationality, the original **yanas net**
simulator no longer exclusively occupies the `yanas` name:

- from **0.3** onward, the former `yanas net` is a standalone component under
  `yanas` named **`sim`**;
- `yanas` is the umbrella project;
- the new **`dcn`** module is the upper-layer DCN model/experiment frontend:
  YN input language, DCN model library, YN-to-sim compilation and DCN-level
  reports;
- dependency direction is strictly `dcn -> sim`; the `sim` component remains
  independently buildable and does not depend on `dcn`.

The `sim` source tree, Git history, tags and 0.2.2 simulator release assets
remain compatible with the existing `ysn` CLI and scene formats. Historical
`yanas net` references in component docs describe the pre-0.3 lineage.

## sim 0.2.2 highlights

- Hardware foundation: nanosecond time base, link rate/wire serialization,
  per-port queues with SP/WRR scheduling, RED/WRED/ECN, shared switch buffers,
  switch fabric delay/speedup, NIC caps, PFC, BER/FCS and fault metrics.
- Node lifecycle: `node crash`, `node recover|boot [cold|warm]`,
  `node status`, deterministic batch selectors (`@group`, globs, `all`,
  `%` samples with `seed:`), scheduled `fault crash at|every` with optional
  automatic recovery.
- Command UX: short space-separated command forms (`add device`, `set link`,
  `port queue`) alongside historical hyphenated names; named ports and groups;
  `describe`, object `show` forms and `validate`.
- Interactive read-only live monitor window with overview, nodes, ports/links,
  queues, flows and fault/crash schedules; `--monitor
  auto|off|on|attach <snapshot>` with headless fallback.
- Lua runtime API: groups, batch crash/recovery, lifecycle/metrics/flows
  tables, named ports, deterministic `after`/`every` simulation callbacks and
  `cancel_timers`.
- Generic experiment tooling: multiple UDP flows per host,
  `experiment-report [csv|json]`, and `--param`/`--sweep` parameter sweeps.

## Scope boundary and 0.3

- Fixed DCN topology generators (`leaf-spine`/`clos`, `fat-tree`, `hypercube`)
  and `traffic-matrix` remain archived on `0.3-models-archive`; they are not
  part of `sim` 0.2.2 and will be implemented as DCN models in `dcn` for 0.3.
- YN syntax and custom model file format are deferred to `dcn` in 0.3.
- Existing `.yn` JSON scenes, `.txt` scripts and `.lua` scripts remain
  compatible.
- Generic multipath/ECMP, large-scale DCN validation, flow-level FCT metrics
  and DCN-specific extensions belong to the 0.3 line.

## Verification

- `sim` 0.2.2: 2615 unit checks, 268 Linux / 246 Windows scenarios, golden
  state/trace corpora, 200k fuzz iterations, pcapcheck, soak and performance
  gates pass (performance ~25M events/s; coverage 85.1%).
- Release workflow: Linux, macOS and Windows packaging plus release
  publication succeeded for `v0.2.2`.

## Assets and source

- Release tag: `v0.2.2` (`sim` component release)
- Simulator sources: [`sim/`](sim/README.md)
- DCN scaffold: [`dcn/`](dcn/README.md)
- Component release notes: [`sim/RELEASE_NOTES.md`](sim/RELEASE_NOTES.md)
