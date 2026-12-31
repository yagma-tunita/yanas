# yanas changelog

All notable changes to the yanas project are recorded here. Component-level
changes remain in `sim/CHANGELOG.md` and, from 0.3 onward, `dcn/CHANGELOG.md`.

## Unreleased — hardware and lifecycle hardening

- Added the in-tree `ysdb/` component (embedded wide-column database) to the
  `yanas` repository: `.yb` + `.yb.log` segmented storage, SST/Manifest/
  Compaction, named snapshots, eventual-consistency log catch-up, SQL subset,
  CLI, Rust/C ABI and its own tests/build/version line. It is integrated as a
  `yanas` component and is not declared/published as a standalone release yet;
  standalone release is deferred until after yanas 1.0. `ysdb` is isolated from
  `sim` and `dcn` at build time; `dcn -> ysdb` integration is optional and C
  ABI only.

- Links now model independent A→B and B→A paths: delay, rate, loss, duplicate
  rate, jitter and BER can be configured per direction with `set-link ... a|b`.
  The paths round-trip through typed experiment specs, JSON scenes and saved
  state, and the asymmetric settings are shown by `links`/`describe`.
- Port, link and node lifecycle changes now invalidate the right events and
  in-flight frames. Queue drains left over from a port bounce, link bounce,
  port down or crash can no longer drain or double-release a later queue, and
  frames already serialising across a bounced link are discarded instead of
  being delivered into the new incarnation. This also fixes shared-buffer
  accounting across crash/boot and link-failure scenarios.
- Connection creation rejects missing ports before dereferencing them;
  RED average queue depth is updated by byte-weighted arrival deltas; and the
  MAC address constructor rejects accidental null-pointer construction.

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
