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
| [`ysdb/`](ysdb/README.md) | Embedded wide-column database integrated in-tree (`ysdb`, yanas db) | in-tree component; standalone release deferred until after yanas 1.0 |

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
- `ysdb/` is the embedded wide-column database integrated as an in-tree
  component of `yanas` (`ysdb`, yanas db): own build/tests and version line
  inside this repository; it is not published as a standalone release yet
  (standalone release is deferred until after yanas 1.0). It provides an
  experiment archive for `dcn` and a usable storage module.
- Dependency direction is strictly **`dcn -> sim`** (optional `dcn -> ysdb` via
  the `ysdb` C ABI only). `sim` must build and test without `dcn` or `ysdb`;
  `ysdb` never depends on `sim` or `dcn`; `dcn` may only use the public API/IR
  of `sim` and the C ABI of `ysdb`.

## Directory layout

```
yanas/
├── VERSION
├── README.md
├── RELEASE_NOTES.md
├── CHANGELOG.md
├── LICENSE
├── sim/          # migrated 0.2.2 simulator component with its own build/tests
├── dcn/          # 0.3 DCN frontend skeleton and architecture docs
└── ysdb/         # embedded wide-column database (ysdb, yanas db), 0.1 line
```

See [`RELEASE_NOTES.md`](RELEASE_NOTES.md) for the 0.2.2 release notes and
[`sim/README.md`](sim/README.md) for the simulator component documentation.
