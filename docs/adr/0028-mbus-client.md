# ADR-0028: M-Bus client: our own read-only master

- **Status:** Accepted 2026-12-23 (autonomous run; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06

## Decision

Own master over a transparent TCP gateway. It can send `SND_NKE` (link reset) and `REQ_UD2` (data request) with primary
addressing, never `SND_UD` (which changes meter settings). Records are decoded for the primary units and for voltage and
current; a record with any other unit extension is reported bad rather than guessed.

## Consequences

No secondary addressing, no multi-telegram answers, no serial port. Points are addressed by record position, which a meter
may change with a firmware update or configuration.
