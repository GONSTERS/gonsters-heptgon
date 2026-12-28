# ADR-0050: One serial or TCP port type for the word-device and meter connectors

- **Status:** Accepted
- **Date:** 2026-12-28
- **Deciders:** maintainer
- **Requirements:** FR-C09, FR-C05, FR-M07

## Problem

Host Link, MEWTOCOL, M-Bus and DNP3 devices are often wired to a serial line. The connectors
spoke TCP only; Modbus RTU already opens a serial port with safe `rustix` calls.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. A small crate with one `Port` (socket or serial line) that implements tokio's read and write | the protocol code is the same for both | one more crate |
| B. `tokio-serial` | maintained library | new dependencies (`serialport`, `mio-serial`) for what `rustix` already does |
| C. Only a serial-to-Ethernet gateway | nothing to build | more hardware at the site |

## Decision

A: `heptgon-serial`. A block takes `device` (with `baud`, `parity`, `stop_bits`) instead of
`host` and `port`; 8 data bits. Host Link sends `CR` and expects `CC` on a serial line. Modbus RTU
keeps its own code.

## Trade-offs and consequences

No 7 data bits, no RS-485 direction control, no sharing of one line between connections. Modbus
RTU could move to the crate later.

## Compatibility and licensing impact

Additive keys in the config schema. No new third-party dependency.

## Evidence

On 2026-12-28 each of the four connectors read its test device over a pseudo-terminal
(`reads_over_a_serial_line`). No serial hardware was used.
