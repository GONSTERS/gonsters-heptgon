# ADR-0023: IEC 60870-5-104 client, interrogation only

- **Status:** Accepted 2026-12-23 (autonomous run; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06

## Decision

Own client that can send STARTDT, TESTFR confirmations, S acknowledgements and one application message: the general
interrogation `C_IC_NA_1`. No command, set-point, clock synchronisation, reset or file message can be built.

**To review:** the interrogation travels in the control direction. It asks for data and changes nothing in the process,
and every IEC 104 master sends it, so we count it as a read. It is the only such message.

Values are read by polling: each read interrogates the station and returns what arrived, spontaneous values included.
Values between two reads are not delivered as events; a push mode (`subscribe`) is possible later.

No permissive, maintained Rust library was looked for in depth; C libraries (`lib60870`) are GPL, which ADR-0003 forbids.

## Consequences

Counters need a counter interrogation, which is not sent: a counter is read only if the station reports it in the general
interrogation. Time tags are not used as source time. Simulator only. IEC 104 has no security: use a VPN or an isolated
network.
