# yanas

**yanas** is a modular deterministic network engineering project. It is an
offline local toolchain for simulation, DCN modelling and reproducible network
experiments, released under the GNU GPL v3.0 or later.

Current release: **`0.2.2`**

## Components

| Component | Role | Status |
| --- | --- | --- |
| [`sim/`](sim/README.md) | Deterministic network simulation component (formerly **yanas net**) | 0.2.2 released; standalone component from 0.3 |
| [`dcn/`](dcn/README.md) | DCN model library, YN compiler and experiment frontend | 0.3 scaffold/design |

Starting with **0.3**, the former `yanas net` is maintained as the standalone
`sim` component and no longer monopolizes the `yanas` project name. `yanas`
becomes the umbrella project; `dcn` is the separate upper-layer module for
YN syntax, DCN model definitions, experiment orchestration and DCN reports.

## Module boundary

- `sim/` owns the deterministic event engine, devices, links,
  queues/hardware, generic node crash/recovery lifecycle, command UX, live
  monitor, Lua runtime API and generic metrics.
- `dcn/` owns YN parsing/validation, DCN model libraries, YN-to-sim
  compilation and DCN-level experiment analysis/reports.
- Dependency direction is strictly **`dcn -> sim`**. `sim` must build and test
  without `dcn`; `dcn` may only use the public API/IR of `sim`.

## Directory layout

```
yanas/
├── VERSION
├── README.md
├── RELEASE_NOTES.md
├── CHANGELOG.md
├── LICENSE
├── sim/          # migrated 0.2.2 simulator component with its own build/tests
└── dcn/          # 0.3 DCN frontend skeleton and architecture docs
```

See [`RELEASE_NOTES.md`](RELEASE_NOTES.md) for the 0.2.2 release notes and
[`sim/README.md`](sim/README.md) for the simulator component documentation.
