# ADR-0018: S7 client: our own small read-only client

- **Status:** Accepted 2026-12-20 under Q-P3-2 (Phase 3 plan approved)
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C06 (S7), FR-C05, FR-M07 (read-only, no PLC control), NFR-06. Related: ADR-0003 (licences)

## Problem

The S7 connector reads data blocks, merker, inputs and outputs over S7comm (ISO-on-TCP). The rules: no `unsafe` of ours outside
an approved isolated FFI crate; LGPL needs an approved ADR; **no write and no PLC control path anywhere** (no write variable,
no stop or start, no block upload or download).

## Alternatives considered

| Option | Licence | Pure Rust | Notes |
|---|---|---|---|
| A. Own small client: TPKT, COTP connect, setup communication, read variable | ours (Apache-2.0) | yes | About 600 lines with the block planner. Only read request builders exist, so a write cannot be built by mistake. |
| B. Snap7 (C++) through an FFI crate | LGPL-3.0 (library); bindings MulanPSL-2.0 or MIT | no | Needs LGPL approval, an isolated `unsafe` FFI crate and a C++ build. The library can write and control the PLC, so "no write path" would rest on discipline instead of absence. Rejected. |
| C. A Rust S7 crate from crates.io | see table | yes | None is a good fit, see below. |

Crates looked at (crates.io metadata read on 2026-12-20; the code was **not** reviewed in depth):

| Crate | Licence | First published | Downloads | Remark |
|---|---|---|---|---|
| `s7` 0.1.9 | non-standard | 2019 | 19 k | unmaintained since 2019, licence not on the allow list |
| `s7-client` / `s7-comm` | non-standard | 2023 | 5 k | licence not on the allow list |
| `tokio-s7` 0.1.7 | Apache-2.0 | 2026-06 | 1.4 k | six months old |
| `turbos7` 0.2.1 | MIT OR Apache-2.0 | 2026-05 | 137 | seven months old |
| `snap7-client` 0.1.7 | MIT | 2026-05 | 2.5 k | also implements S7CommPlus; broader than we want |
| `fieldr-s7` 0.3.0 | Apache-2.0 | 2026-12-08 | 31 | described as a read-only codec, twelve days old |

All permissive candidates are under a year old with little use, and a PLC protocol client is security-relevant code that we
would have to review line by line anyway. The protocol subset we need is small.

## Spike (what was run)

A throwaway Python client (about 50 lines, not committed; `~/scratchpad/s7_proto.py`) was run inside the S7 test container
against the Snap7 test server (`testenv/simulators/s7`):

| Step | Result |
|---|---|
| COTP connection request with TSAPs `0100` and `0100 + rack*0x20 + slot` | connection confirmed |
| S7 setup communication, requested PDU 480 | negotiated PDU size 480 |
| Read variable, DB1 offset 0, 20 bytes | `41480000fb2efde8...`; `DBD0` real = 12.5, `DBW4` int = -1234 (as scripted) |
| Read variable of a missing DB99 | item return code `0x0A` (object does not exist) |

So the three request types (connect, setup communication, read variable) are enough, and the response layout is simple.

## Decision

Option A. The `heptgon-connector-s7` crate contains its own client with exactly these requests: COTP connection request,
S7 setup communication, and read variable (function `0x04`). It has no builder for write variable (`0x05`), download,
upload, PLC control, or any other function. The negotiated PDU size limits each read; the block planner merges neighbouring
items and splits by the PDU size (read response overhead is 14 bytes). Item return codes other than `0xFF` become bad
readings with a reason, never a value. Any frame that does not parse is a protocol error that drops the connection.

Enforcement: the function codes the crate can send are one enum with the two request kinds (as the Modbus `Func`); a test
greps the shipped source for the other function codes; the test server logs every request and the end-to-end read-only test
fails on a write or control request (plan 6.5). Snap7 is used only as a *server* in a test container, a separate process that is
never linked, shipped or in `Cargo.lock`.

## Trade-offs and consequences

- We own the protocol code and must test it well: unit and property tests on every decoder (random bytes never panic), the
  Snap7 server, and fault injection (bad frames, closed sockets, late answers) as for Modbus.
- Only classic S7comm. **S7-1200/1500 with optimised block access or without PUT/GET enabled cannot be read by absolute
  address**; that limit is documented, not hidden. S7CommPlus is not implemented. Nothing here shows compatibility with a real PLC.
- No new dependency. No licence or advisory impact.

## Compatibility and licensing impact

None on config (ADR-0016 already defines the `s7:` block), wire format, disk format or the dependency tree.
