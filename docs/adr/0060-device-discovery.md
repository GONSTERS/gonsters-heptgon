# ADR-0060: Device discovery on an OT network

- **Status:** Accepted (decided by the author under the maintainer's instruction to decide; confirm or reverse)
- **Date:** 2027-01-01
- **Deciders:** maintainer (delegated)
- **Requirements:** FR-S02, FR-M07

## Problem

An integrator wants to know which controllers are on a network before writing connections. Scanning
an OT network can disturb old devices and can be mistaken for an attack.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Command in `heptgonctl`, run by a person | nobody scans by accident or from afar; no new server surface | needs a shell |
| Button in the web UI or a tool for AI agents | easier | a stolen session or an agent can scan the plant network |
| Passive listening only | sends nothing | most protocols here are silent until asked |
| No discovery | no risk | people use general scanners, which are rougher |

## Decision

`heptgonctl discover <address or network>` only. It is not in the daemon, the API, the web UI or MCP.
One connection at a time, a pause before each (default 500 ms, at least 100 ms), at most /24 in one
run, private, link-local and loopback IPv4 only. It sends the identification reads of the connectors
(FR-S02) and nothing else; OPC UA is only noted as an open port. SNMP, ADS and BACnet are left out:
they need a secret or a route, or a broadcast.

## Trade-offs and consequences

A full /24 takes minutes. A device on another port is found only with `--port`. `heptgonctl` now
links five connector crates.

## Compatibility and licensing impact

No config, wire or disk format change. No new third-party dependency.

## Evidence

`cargo test -p heptgonctl discover`: parsing and limits, and a run against a canned Modbus device.
Not tried on a real network or real devices.
