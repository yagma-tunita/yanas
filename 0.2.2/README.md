# yanas net 0.2.2

This directory is the entry point for the **0.2.2 release** of yanas net DCN.

- Status: released / frozen
- Source branch: [`0.2.0`](https://github.com/yagma-tunita/yanas-net-dcn/tree/0.2.0)
- Release tag: [`v0.2.2`](https://github.com/yagma-tunita/yanas-net-dcn/releases/tag/v0.2.2)
- Previous baseline: [`v0.2.1`](https://github.com/yagma-tunita/yanas-net-dcn/releases/tag/v0.2.1)
- Current version: `0.2.2`

## Focus of 0.2.2

0.2.2 stabilizes the 0.2.x simulator-foundation line before the 0.3
data-center model series:

1. Hardware and link modeling: nanosecond time base, link rates and wire
   serialization, queues with SP/WRR scheduling, RED/WRED/ECN, shared switch
   buffers, switch fabric delay/speedup, NIC caps, PFC, BER/FCS and hardware
   fault/lifecycle metrics.
2. Node runtime control: `node crash`, `node recover|boot [cold|warm]`,
   `node status`, deterministic batch selectors, and scheduled
   `fault crash at|every` with optional automatic recovery.
3. Command UX: short space-separated forms, named ports, device groups,
   `describe`, `show` object forms and `validate` while keeping historical
   commands compatible.
4. Observability: read-only live monitor window (`--monitor`), unified
   `experiment-report` CSV/JSON metrics, and shared metric collection.
5. Lua runtime API: groups, batch crash/recovery, lifecycle/metrics/flows
   tables, named ports, and deterministic simulation-time callbacks.

## Scope boundary

- Fixed topology generators (`leaf-spine`/`clos`/`fat-tree`/`hypercube`) and
  `traffic-matrix` are archived on `0.3-models-archive`; they are not part of
  0.2.2.
- YN syntax and custom model file format are deferred to the 0.3 series.
- Existing `.yn` JSON scenes and `.txt`/`.lua` inputs remain compatible.

## Verification

- 2615 unit checks, 268 Linux / 246 Windows scenarios, golden state/trace
  corpora, 200k fuzz iterations, pcapcheck, soak and performance checks
  (28.45M events/s) pass.

## Source of truth

The source code for this release is on the
[`0.2.0`](https://github.com/yagma-tunita/yanas-net-dcn/tree/0.2.0) branch at
tag [`v0.2.2`](https://github.com/yagma-tunita/yanas-net-dcn/releases/tag/v0.2.2).
The frozen 0.1.0 release remains on `release/0.1.0` at `v0.1.0-beta`.

See [CHANGELOG.md](https://github.com/yagma-tunita/yanas-net-dcn/blob/0.2.0/CHANGELOG.md),
[RELEASE_NOTES.md](https://github.com/yagma-tunita/yanas-net-dcn/blob/0.2.0/RELEASE_NOTES.md)
and [DEVELOPMENT_LOG.md](https://github.com/yagma-tunita/yanas-net-dcn/blob/0.2.0/DEVELOPMENT_LOG.md).
