# yanas net 0.2.1 development

This directory is the entry point for the **0.2.1 development** line of yanas net DCN.

- Status: active development
- Source branch: [`0.2.0`](https://github.com/yagma-tunita/yanas-net-dcn/tree/0.2.0)
- Base release: [`v0.1.0-beta`](https://github.com/yagma-tunita/yanas-net-dcn/releases/tag/v0.1.0-beta)
- Frozen tag: [`v0.2.1`](https://github.com/yagma-tunita/yanas-net-dcn/releases/tag/v0.2.1)
- Current branch version: `0.2.1` (development)

## Focus of 0.2.1

0.2.x is a **simulator-foundation** line, not yet the data-center topology
release. The current plan is:

1. Scale and performance: larger topologies, event throughput and bounded memory.
2. Model fidelity: configurable queues/buffers, link rates, drop policies,
   fault injection, and clearer switch/server abstractions.
3. Experiment tooling: typed experiment configuration, topology and traffic
   matrix generators, parameter sweeps, batch scenarios and reproducible reports.
4. Observability: per-flow, queue and link metrics; stable trace/pcap/report
   output.
5. Data-center-specific topologies and protocols (Clos/hypercube/BCube/DCell,
   ECMP, PFC/RoCE/DCQCN) are deferred until the foundation is complete.

## Current progress

- Hardware foundation (2026-12): nanosecond time base, link rate/wire
  serialization, per-port byte-served queues, multi-queue SP/WRR scheduling,
  RED/WRED and ECN marking, PFC (IEEE 802.1Qbb), switch fabric delay/speedup,
  shared switch buffer pool, NIC rate cap, link BER/FCS drops, link/queue
  utilization and latency metrics, hardware fault model (port/device down,
  timed faults, MTBF) and scene/state persistence.
- Performance pass (0.2.1): slab event pool, pooled Ethernet frames with
  intrusive `FramePtr`, hierarchical timing wheel event queue, O(1) device
  lookup, pre-reserved state JSON, hoisted engine loop check.
- Refactoring: command modules + dispatch table, typed experiment spec
  (devices/ports/links/switches/routes/queues), central command catalog,
  topic-split unit tests, JSON hardware helpers, grouped port state.
- Existing 0.1.0 protocol surface remains available on the `0.2.0` branch.
- Version on the active branch: `0.2.1` development.
- Local check after review: 2593+ unit checks (ASan/UBSan), Linux scenarios,
  golden, fuzz, pcap, soak, perf and Windows 239 scenarios pass.

## Source of truth

The source code for this line is on the
[`0.2.0`](https://github.com/yagma-tunita/yanas-net-dcn/tree/0.2.0) branch.
The frozen 0.1.0 release remains on
[`release/0.1.0`](https://github.com/yagma-tunita/yanas-net-dcn/tree/release/0.1.0)
and tag
[`v0.1.0-beta`](https://github.com/yagma-tunita/yanas-net-dcn/releases/tag/v0.1.0-beta).

See [CHANGELOG.md](https://github.com/yagma-tunita/yanas-net-dcn/blob/0.2.0/CHANGELOG.md)
and [DEVELOPMENT_LOG.md](https://github.com/yagma-tunita/yanas-net-dcn/blob/0.2.0/DEVELOPMENT_LOG.md).
