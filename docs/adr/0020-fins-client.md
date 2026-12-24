# ADR-0020: FINS client, and shared code for word-device connectors

- **Status:** Accepted 2026-12-23 (autonomous run, see the maintainer's mandate of that day; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06. Related: ADR-0003, ADR-0018, ADR-0019

## Decision

- `heptgon-connector-fins` has its own client. It builds one command, Memory Area Read (`0101`), over FINS/TCP (with the node
  handshake) or FINS/UDP. It has no builder for any write or mode change command. UDP answers are matched by service id.
- No crate was adopted: a general FINS library can write and change the CPU mode, so "no write path" would rest on
  discipline. Crates were not surveyed in depth.
- Value decoding and block planning, identical for word devices, moved to `heptgon-connector-words`, now used by SLMP and
  FINS.

## Consequences

The protocol code is ours and tested with unit and property tests, an in-process server with faults and a Python test
server. The server was cross-checked once with the independent `fins` 1.0.5 client (licence not declared; run in a
throwaway container, not used otherwise, never shipped). Simulator only: no compatibility with a real device is claimed.
FINS has no authentication: isolate the network.
