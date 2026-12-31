# ADR-0062: KNX connector with an own KNXnet/IP client

- **Status:** Accepted (decided by the author under the maintainer's instruction to decide; confirm or reverse)
- **Date:** 2027-01-01
- **Deciders:** maintainer (delegated)
- **Requirements:** FR-C09, FR-C05, FR-M07

## Problem

Buildings and utilities of a plant are often on KNX. The gateway may read it and must not write.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Own client for tunnelling | small; it has no frame that writes; no new dependency | only what we write ourselves |
| A KNX library | more features | brings group writes, which would have to be kept unreachable; more to review |
| `knxd` as a separate program | supports more media | another service to run; GPL |

## Decision

An own client over UDP: connect, connection state, disconnect, description, acknowledge and
`GroupValueRead`. No `GroupValueWrite` exists in the code. Asking is off unless `read_at_start`
is set, so that the default puts no telegram on the bus. The point type and the length of the value
choose the decoding, so that no datapoint type has to be configured.

## Trade-offs and consequences

No KNX Secure, no routing, no ETS import. Datapoint types that the length cannot tell apart, such
as dates and times, are not decoded.
