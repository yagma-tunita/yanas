# YN syntax draft (Stage 1)

Status: design draft for 0.2.2. No parser or compatibility break is introduced
by this document. Today `.yn` files are JSON scenes; this draft defines the
direction for a human-readable, versioned model/experiment format and the
migration path from the current JSON form.

## Goals

- Describe custom models and experiments without adding fixed model
  generators to the simulator.
- Separate static model definitions from runtime behaviour and observations.
- Make every file statically validatable, deterministic and canonicalisable.
- Keep object references stable when users add ports, links or devices.
- Give Lua a clear role: procedural experiments and dynamic behaviour, not
  static model syntax.

## Non-goals

- No built-in fat-tree, Clos, BCube, DCell or other fixed topology generators.
- No per-packet or performance-critical logic in the grammar.
- No hidden dependence on wall-clock time, environment or unordered maps.
- YN is not a general-purpose programming language; loops, conditionals and
  complex computation belong in Lua.

## File layers

| File | Role |
| --- | --- |
| `.yn` | Declarative model and experiment description. Static validation before execution. |
| `.lua` | Procedural experiment control, custom dynamic logic, callbacks. |
| `.txt` | Quick line-command scripts; remains for interactive/tutorial use. |

A `.yn` file may refer to Lua hooks by name, but it must remain valid and
meaningful without running arbitrary Lua during parsing.

## Proposed top-level structure

A file starts with a version header and contains named sections. Section order
is canonical, but the validator may accept sections in any order and report
duplicate definitions.

- `yn <version>`: format version and optional file name/title metadata.
- `units`: optional explicit defaults for time, rate and byte quantities.
- `parameters`: typed constants with defaults and allowed ranges. Parameters
  are substituted when the experiment is instantiated.
- `groups`: named sets of devices for batch operations.
- `devices`: device instances and their kind (`end`, `switch`, `router`).
- `ports`: named ports attached to devices, with addressing and link-layer
  attributes.
- `links`: endpoint pairs, delay, rate and optional impairment parameters.
- `hardware`: device/switch/port hardware attributes such as NIC rate, switch
  fabric delay/speedup, shared buffer and queue profiles.
- `experiment`: simulation timeline, traffic, fault/crash actions and run
  segments.
- `observe`: named snapshots and reports (metrics, state digests, custom
  assertions).

## Lexical rules (draft)

- UTF-8 text, LF preferred; `#` starts a line comment and `//` is accepted as
  an inline comment only where unambiguous.
- Identifiers begin with a letter or underscore and contain letters, digits,
  underscores, hyphens and dots. Device and port references are not
  identifiers.
- Strings use double quotes with escape sequences; unquoted words are allowed
  for simple symbolic values.
- Numbers are integers or decimals with optional unit suffixes such as
  `ns`, `us`, `ms`, `s`, `bps`, `kbps`, `mbps`, `gbps`.
- Lists use comma-separated values inside brackets; ranges and sets may use
  `a..b` and `*`/`all` only inside explicit group/target contexts.
- Newlines separate statements; braces are optional if the final grammar uses
  indentation-free blocks with explicit `end` keywords. The final choice must
  be settled before implementation, not mixed.

## Model objects

Objects have a unique identifier and a type. Ports may be referenced as
`device:index` (compatibility) or `device:name` (recommended in new files).
Named ports are stable when a new port is inserted earlier in a device.

Example shape (illustrative only; parser not implemented):

- a device declaration gives its id and kind;
- a port declaration gives its device, name, MAC, optional address/prefix and
  VLAN;
- a link declaration connects two endpoint references and carries delay/rate;
- hardware declarations attach properties to existing objects or to a named
  profile that can be instantiated by several objects.

Profiles and templates are not fixed models. They are user-defined bundles of
properties (for example a custom queue profile or host profile) that help
users avoid repetition while leaving topology construction entirely to the
model author.

## Experiment section

The experiment section describes *what happens over simulation time*, not the
static topology:

- run segments with explicit durations or absolute times;
- traffic sources/sinks using generic primitives;
- fault and crash actions: link down/up, port down/up, node crash, cold boot,
  warm recovery;
- batch targets: explicit list, named group, range, or deterministic
  proportion with a seed;
- observation points that snapshot selected metrics or state digests.

Runtime actions must be ordered deterministically when they share a timestamp:
stable object id order first, then declaration order. Random selection uses an
explicit seed recorded in the file.

## Fault and crash vocabulary (reserved)

The grammar must reserve distinct verbs for:

- `down`/`up`: link or port availability;
- `crash`: stop the node process/model while retaining the static definition;
- `boot`/`reboot`: cold start with defined state reset;
- `recover`: warm recovery with defined retained state.

The exact state reset policy is defined by the core crash model (Stage 3), not
invented independently by the parser.

## Lua boundary

YN declares models and deterministic timelines. Lua may:

- generate YN-like structures through the public API;
- attach callbacks to simulation time or observations;
- issue batch crash/recovery actions and read metrics;
- implement custom dynamic policies that cannot be expressed declaratively.

Lua callbacks must run only at deterministic scheduling boundaries and cannot
modify in-flight packets or event ordering. Static model definitions should
remain in YN so that a model can be validated, diffed and archived without
executing Lua.

## Validation and diagnostics

The validator checks at minimum:

- version and section syntax;
- duplicate ids, unknown references, endpoint existence and link conflicts;
- address/prefix validity and duplicate IP/MAC assignments where required;
- hardware/queue parameter ranges and unit validity;
- time ordering and impossible batch targets;
- parameter range/type constraints.

Every error reports file, line, column, object id and a stable error code.
Warnings are separated from errors; `--strict` can turn selected warnings into
failures.

## Compatibility and migration

- Version 0 is the current JSON scene format; it remains loadable and is
  explicitly identified as legacy JSON.
- New text YN files declare their version in the header.
- A migration tool will read legacy JSON scenes and emit canonical YN; it must
  preserve deterministic object order and print a compatibility report.
- Command scripts remain available; YN does not replace quick interactive
  command usage.

## Implementation plan after Stage 1

1. Review and freeze this draft, including the final block syntax choice.
2. Define the typed AST and validator independently of the parser.
3. Implement parser with diagnostics and a canonical serializer.
4. Add the legacy JSON reader/migrator.
5. Bind experiment actions to the Stage 3 crash/fault model and Lua API.
6. Keep fixed model libraries outside the core, as 0.3 examples/libraries.
