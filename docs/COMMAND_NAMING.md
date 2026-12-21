# Command naming and interaction conventions

Status: draft for 0.2.2 (Stage 1). This document defines the command surface
that experiments should use; the command catalog remains the single source of
truth for availability and help text.

## Principles

1. Prefer short verb/object phrases, with words separated by spaces.
2. Keep names predictable: same verb for the same action, same noun for the
   same object.
3. Hyphenated command names remain valid compatibility aliases; new commands
   must not introduce new ad-hoc punctuation.
4. Everything must be discoverable through `help`, command completion and
   error hints.
5. Output must remain deterministic and stable for scenario and golden tests.

## Canonical style

The current engine accepts the historical hyphenated names and the short
space-separated form. The short form is the recommended writing style:

| Historical form | Recommended short form |
| --- | --- |
| `add-device A end` | `add device A end` |
| `add-port A aa:bb:cc:00:00:01 10.0.0.1/24` | `add port A aa:bb:cc:00:00:01 10.0.0.1/24` |
| `connect A:0 B:0` | unchanged; object references are separate |
| `set-link A:0 rate 10g` | `set link A:0 rate 10g` |
| `set-device A down` | `set device A down` |
| `port-queue A:0 on 1000 10` | `port queue A:0 on 1000 10` |
| `port-sched A:0 wrr 1 2` | `port sched A:0 wrr 1 2` |
| `queue-status A:0` | `queue status A:0` |
| `link-stats A:0` | `link stats A:0` |
| `switch-buffer SW 4000` | `switch buffer SW 4000` |
| `fault-stats A` | `fault stats A` |

Object references use `device:index` or `device:name`:

- `A:0` always means port index 0, for backward compatibility.
- `A:uplink` resolves a port named `uplink` on `A`.
- Port names are set with `port name A:0 uplink`; numeric-only names are
  rejected so they cannot be confused with indexes.
- Port names are unique per device and are persisted in scenes.

## Groups

Device groups are runtime shorthand for objects that are acted on together.
The first commands are:

- `group <name> add <device...>`
- `group <name> remove <device...>`
- `group <name> clear`
- `group <name> list`
- `group list`

Groups are generic: no fixed topology or workload model is implied.

## Target selectors

Commands that act on one or many devices (initially `node` and `fault crash`)
accept the same selector grammar:

- one device name;
- `@group` or `group:<name>` for group members;
- `all` or `*` for every device;
- a glob such as `H*` or `SW?`;
- a `%` sample suffix such as `all%50` or `@edge%50`;
- `seed:<value>` to make sample selection reproducible.

Selected devices are deduplicated and processed in stable device-name order.

## Inspection and validation

- `ports <device>` lists port indexes, names and counters.
- `describe <device>` lists all ports with effective link/hardware/queue state.
- `describe <dev:idx|dev:name>` inspects one port.
- `show device <name>`, `show port <ref>`, `show link <ref>` map to
  `describe`; `show queue <ref>` maps to `queue status`.
- `validate [--strict]` is an alias of `check`/`lint`.
- `show` without arguments still lists devices.

## Units

Durations accept a suffix where the command supports it (`ns`, `us`, `ms`,
`s`, `m`, `h`). Rates accept `bps` or short names such as `10g`, `25g`,
`100g`, `400g`. Byte capacities are plain bytes. New commands must follow the
same parsing helpers rather than inventing local rules.

## Migration rules

- Existing `.txt` scripts and `.yn` JSON scenes keep working.
- New documentation and examples use the short space-separated form, except
  where a command has only one word.
- `help <command>` and completion continue to use the catalog's canonical
  name; the short form is an input alias, not a second implementation.
- Command behavior is implemented once in the topology handlers; aliases only
  normalize input.

## Delivered in Stage 2

- Space-separated two-to-four word forms normalize to the existing handler
  names.
- Named ports, groups, `describe`, `show` object forms and `validate`.
- Port names and groups persist through scene save/load.
