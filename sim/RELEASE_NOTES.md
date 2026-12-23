# yanas sim 0.2.2 (formerly yanas net)

The 0.2.2 release stabilizes the 0.2.x simulator-foundation line and closes the
hardware, runtime-control, observability and scripting work before the 0.3
data-center model series. It is also the final 0.2.x line historically known as
**yanas net**: starting with 0.3 this module is maintained as the standalone
**`sim`** component of the **yanas** project, while DCN/YN work moves to the
separate `dcn` module. See `../RELEASE_NOTES.md` for the project-level 0.2.2
release notes.

## Highlights

- Hardware foundation: nanosecond time base, link rates and wire
  serialization, per-port queues with SP/WRR scheduling, RED/WRED/ECN,
  shared switch buffers, switch fabric delay/speedup, NIC caps, PFC, link
  BER/FCS and fault/lifecycle metrics.
- Node lifecycle: `node crash`, `node recover|boot [cold|warm]`, `node status`,
  deterministic batch selectors (`@group`, globs, `all`, `%` samples with
  `seed:`), scheduled `fault crash at|every` with optional automatic recovery.
- Command UX: short space-separated forms (`add device`, `set link`,
  `port queue`) alongside historical hyphenated names; named ports and groups;
  `describe`, `show` object forms and `validate`.
- Interactive live monitor: read-only separate terminal dashboard with
  overview, nodes, ports/links, queues, flows and fault/crash schedules;
  `--monitor auto|off|on|attach <snapshot>` with headless fallback.
- Lua runtime API: device groups, batch crash/recovery, lifecycle and metric
  tables, UDP flow table, port naming, deterministic `after`/`every` callbacks
  and `cancel_timers`.
- Generic experiment tooling: multiple UDP flows per host, `experiment-report`
  CSV/JSON metrics, and `--param`/`--sweep` parameter sweeps.

## Scope boundary

- Fixed topology generators (`leaf-spine`/`clos`/`fat-tree`/`hypercube`) and
  `traffic-matrix` are archived on `0.3-models-archive`; they are not part of
  0.2.2.
- YN syntax and custom model file format are deferred to the 0.3 series.
- Existing `.yn` JSON scenes and `.txt`/`.lua` inputs remain compatible.

## Verification

- 2615 unit checks, 85.1% coverage, Linux 268 / Windows 246 scenarios,
  golden state/trace corpora, fuzz, pcapcheck, soak and performance gates
  pass at release preparation time.

# yanas net 0.1.0 beta

This is the first public beta of yanas net, a deterministic offline
Layer-2/Layer-3 network simulator for Linux, macOS, and Windows.

## Highlights

- Terminal-first CLI with `guide` labs, `doctor` checks, aliases, and
  command discovery.
- Switching: VLAN/802.1Q, STP/RSTP, LACP, port security, storm control,
  DHCP snooping, ARP inspection, IGMP snooping.
- Routing: static routes, PBR, VRF, RIP v2, OSPFv2, OSPFv3, BGP.
- OSPFv3: DR/BDR, Network/Link/Type 3/4/5/7 LSAs, stub/NSSA, virtual links,
  external routes/redistribution, pseudo-header checksums, and LSA aging.
- Multicast: IGMP/MLD snooping, static mroute/mroute6, PIM-SM IPv4/IPv6
  (BSR/CRP dynamic RP, Register/Stop, SPT, Assert, refresh/timeout).
- Services and security: DHCP/DHCPv6/PD, DNS, NAT/PAT, ACLs, VRRP/VRRPv3,
  LLDP, SNMPv2c/v3 (authPriv, traps), OSPFv3 IPsec AH,
  QoS, VRF, SLAAC/RA.
- Lua 5.4 scripting with direct topology, IPv6, OSPFv3, and lab helpers.
- Deterministic event engine, TCP stack with PLPMTUD and reference capture
  corpus, fuzzing, sanitizers, coverage gate, soak and performance checks.
- Make and CMake presets/CTest builds; Linux, macOS, and Windows CI.
- Release gate: 1368 unit checks, 245 Linux / 223 Windows scenarios,
  golden state/trace corpora, 200k fuzz iterations, clean clang-tidy, and
  85.4% source coverage (85% floor).

## Install

An offline data ISO (`yanas-net-0.1.0-beta.iso`) is also provided; mount it and
run the Windows installer or use the portable archives. It is not bootable.

### Linux / macOS

```sh
tar xzf yanas-net-0.1.0-beta-<platform>.tar.gz
cd yanas-net-0.1.0-beta-<platform>
./ysn
```

### Windows

Run `yanas-net-0.1.0-beta-setup.exe`, accept the license, choose an install
folder, and optionally add it to your user PATH. An uninstall entry is added to
Windows Settings > Apps. The CLI ZIP remains available for portable use.

## Verify

Each platform release includes a `SHA256SUMS-<platform>.txt` file. Verify with:

```sh
sha256sum -c SHA256SUMS-<platform>.txt
```

On macOS use `shasum -a 256 -c SHA256SUMS-<platform>.txt`.

## Quick start

```sh
./ysn
guide list
guide ospf6
doctor
```

## Code signing status

The 0.1.0 beta binaries are unsigned. No code-signing certificate has been
obtained; signing is deferred until 1.0.0. Verify downloads with the published
SHA-256 checksums.

## Beta scope

Command syntax, scene format, and protocol coverage may still expand before
1.0. The 0.1.0 beta already includes the planned IPv6 and DHCPv6 relay work.

The source archive for the corresponding release is published alongside each
binary package for GPLv3 compliance. See `SOURCE-CODE.md`.
