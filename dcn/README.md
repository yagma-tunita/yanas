# yanas dcn

Upper-layer DCN experiment module. Status: structure/design skeleton for the
0.3 line; no implementation or YN syntax is committed yet.

## Responsibility

- Parse and validate YN model/experiment files.
- Expand parameters, groups, templates and DCN model definitions.
- Contain fixed/parameterized DCN model libraries (for example Clos, fat-tree,
  hypercube, BCube, DCell) outside the simulation kernel.
- Compile YN into the versioned configuration IR/public API of `../sim`.
- Run experiments through `sim` and produce DCN-level observations and reports
  (FCT, convergence, flow/queue metrics, etc.).

## Non-responsibility

- No packet forwarding, protocol state machines, event queue or hardware model
  implementation; those stay in `../sim`.
- No direct includes of `sim` internal headers. Only the public API/IR contract
  is allowed.
- No dependency from `sim` back into `dcn`.

## Directory layout (planned)

```
dcn/
  docs/        architecture and interface contracts
  yn/          YN lexer/parser/AST/validator/compiler
  model/       DCN model library and custom model templates
  compiler/    YN -> sim IR translation
  experiment/  experiment runner, FCT and DCN reports
  tests/       unit/integration/golden tests for dcn
```

See `docs/ARCHITECTURE.md` for the planned boundary and interface pipeline.
