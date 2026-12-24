# ADR-0021: EtherNet/IP client: our own small read-only client

- **Status:** Accepted 2026-12-23 (autonomous run; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06. Related: ADR-0003, ADR-0018

## Decision

`heptgon-connector-eip` has its own client: RegisterSession, then SendRRData with unconnected CIP messages. It can build
Read Tag (`0x4C`), alone or in a Multiple Service Packet (`0x0A`), optionally routed by Unconnected Send (`0x52`), and
nothing else. No Write Tag, reset or mode service exists in the code. Each reply is matched by the sender context.

No crate was adopted: general CIP libraries write tags as a normal feature. Crates were not surveyed in depth.

Unconnected messaging keeps the client small (no Forward Open, no connection state). Requests and replies are kept under
about 460 bytes. Throughput for very large tag lists would gain from connected messaging with larger packets; not done.

## Consequences

Tested with unit and property tests, an in-process server with faults and a Python test server, cross-checked once with
the independent `pycomm3` client (MIT, run in a throwaway container). Simulator only: no compatibility with a real
controller is claimed. CIP has no authentication here (CIP Security is not implemented): isolate the network.
