# yanas dcn architecture (0.3 initial boundary)

## Core decision

`yanas dcn` is an upper-layer compiler and model frontend. It reads YN,
builds/validates a DCN model and experiment, emits a versioned configuration
IR, and drives `yanas sim` through its public API. The simulation module does
not know YN and contains no fixed DCN topology generators.

## Pipeline

```
YN file
  -> lexer/parser -> AST
  -> semantic validation + diagnostics (line/column, object ids)
  -> parameter/group/template expansion
  -> DCN model resolution (library or user-defined model)
  -> versioned sim IR (topology, hardware, queues, groups, experiment actions)
  -> sim validation/apply
  -> sim run
  -> generic sim observations (metrics, flows, state, trace)
  -> DCN analysis/report (FCT, convergence, throughput, loss, etc.)
```

## Module boundary

- `sim/` owns the deterministic engine, devices, links, queues, PFC/ECN,
  generic crash/recovery lifecycle, Lua orchestration, generic metrics and
  the public session API/IR.
- `dcn/` owns YN syntax, DCN model definitions/generators, workload/experiment
  descriptions, and DCN-level aggregation/reporting.
- `dcn -> sim` is the only allowed compile-time/runtime dependency direction.
  `sim` must build and test without `dcn`.

## Interface requirements for `sim` (to be extracted/frozen)

1. Typed/versioned configuration IR covering topology, named ports, groups,
   hardware/queues, fault/crash plans, traffic actions and observations.
2. Session/runtime API: apply/validate config, run bounded time, schedule
   actions, query state, read lifecycle/queue/link metrics.
3. Flow-level observation and trace hooks needed for FCT and per-flow DCN
   analysis; aggregate counters alone are not sufficient.
4. Deterministic ordering and reproducible sampling seeds across the boundary.
5. Errors mapped to stable codes so the dcn compiler can attach YN source
   locations.

## Implementation order

1. Extract/freeze the public `sim` API + IR (without changing 0.2 behavior).
2. Define YN syntax and AST/validator in `dcn/yn`.
3. Add YN -> IR compiler and diagnostics.
4. Move DCN model generators from `0.3-models-archive` into `dcn/model`.
5. Add experiment runner and FCT/DCN reports.
6. Add integration tests and scale validation.
