# ADR-0019: SLMP client: our own small read-only client

- **Status:** Accepted 2026-12-23 (Phase 5.5.1 plan approved)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07 (read-only, no PLC control), NFR-06. Related: ADR-0003 (licences), ADR-0018

## Problem

The Mitsubishi connector reads device memory over SLMP (MC protocol). The same rules as for S7 apply: **no write and no
remote control path anywhere**, permissive licences only, and a protocol client that can be reviewed.

## Alternatives considered

crates.io metadata read on 2026-12-23; the code was **not** reviewed.

| Crate | Licence | First published | Downloads |
|---|---|---|---|
| `slmp` 0.1.23 | MIT | 2025-12 | 1.0 k |
| `slmp_client` 0.2.2 | BSD-3-Clause | 2021-06 | 5.4 k |
| `melsec_mc` 0.4.13 | MIT | 2025-11 | 0.3 k |
| `rs-melsec` 0.1.0 | MIT | 2024-08 | 1.3 k |
| `tokio-mc` 0.1.4 | MIT | 2024-11 | 4.2 k |
| `plc-comm-slmp` 5.2.0 | MIT | 2026-07 | 0.6 k |

All licences are acceptable. All have little use, and they are general clients. We did not check which of them can write;
a client that can would make "no write path" rest on discipline instead of absence.

## Decision

`heptgon-connector-slmp` has its own client. It builds one request: batch read (command `0x0401`, subcommands `0000` and
`0001`) in a 3E binary frame. A 3E response carries no request number, so a connection whose exchange failed **or was
cancelled** is dropped and never reused.

Enforcement: `frame` has no other builder; a test fails if a write or remote control command code appears in the shipped
source; the test servers log every command and `testenv/check-no-writes.sh` fails on anything but batch read.

## Trade-offs and consequences

- We own the protocol code. It has unit and property tests, an in-process server with faults, and a Python test server.
- Only 3E binary over TCP, and the Q/L device specification (3 byte device number), which iQ-R also accepts for device
  numbers in that range. No 4E, 1E, ASCII, UDP or label access.
- The test servers were written by the same author as the client. The Python server was cross-checked once with the
  independent `pymcprotocol` 0.3.0 client (MIT) on 2026-12-23, run in a throwaway container, never shipped. That is not a
  test against a real device.
- No new dependency.

## Compatibility and licensing impact

New optional `slmp:` block and connector name `slmp` in the config (additive). No change to wire or disk formats.
