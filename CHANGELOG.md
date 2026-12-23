# yanas changelog

All notable changes to the yanas project are recorded here. Component-level
changes remain in `sim/CHANGELOG.md` and, from 0.3 onward, `dcn/CHANGELOG.md`.

## 0.2.2 — 2026-12-21

- Consolidated the project under the **yanas** name and version `0.2.2`.
- Project structure established as `sim/` (migrated 0.2.2 simulator, formerly
  `yanas net`) and `dcn/` (0.3 DCN/YN frontend scaffold).
- Announced component boundary: from 0.3 onward the former `yanas net` is a
  standalone component named **`sim`**; it no longer exclusively occupies the
  `yanas` name. DCN-specific modelling and YN belong to **`dcn`**.
- `sim` 0.2.2 includes hardware/queue/PFC/ECN modeling, node crash and
  cold/warm recovery, batch fault selectors, short command UX, named ports and
  groups, live read-only monitor window, Lua runtime callbacks/groups/crash
  API, unified experiment metrics, `experiment-report`, `--param` and
  `--sweep`.
- Deferred to 0.3/`dcn`: fixed DCN model generators, `traffic-matrix`, YN
  syntax and custom model file format.

See `RELEASE_NOTES.md` for the full 0.2.2 release notes and
`sim/CHANGELOG.md` for simulator component history.
