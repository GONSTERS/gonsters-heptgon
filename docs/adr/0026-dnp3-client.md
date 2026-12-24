# ADR-0026: DNP3 client: our own read-only master

- **Status:** Accepted 2026-12-23 (autonomous run; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06

## Decision

Own master over TCP that reads class 0 (all static data) and picks the configured points from the answer. It can produce
application functions CONFIRM and READ and the link acknowledgements only: no select, operate, write, time sync, restart or
unsolicited control. The known Rust implementation is not available under a licence this project can use.

## Consequences

**To review:** the CI test servers were written together with the client from the same reading of IEEE 1815. One manual run
against an opendnp3 outstation (Apache-2.0, through `dnp3-python`; throwaway container) read binary, analog, counter and
output status points correctly over 100 reads. Treat the connector as experimental. No Secure Authentication, no events (classes 1 to 3), no serial line. A
`device restart` indication is left set, because clearing it is a write.
