# ADR-0061: Read-only OPC UA server as an output, with async-opcua

- **Status:** Accepted under the maintainer's delegation; confirm or reverse
- **Date:** 2027-01-01
- **Deciders:** maintainer (delegated)
- **Requirements:** FR-S06, FR-S07, FR-M07, NFR-06

## Problem

SCADA and MES systems want to read the gateway over OPC UA. A server is a new listening port, and
it needs a library.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| `async-opcua`, already used by the OPC UA connector | maintained, one stack for both | its server crates are MPL-2.0 |
| Own server | no new licence | a secure channel and address space are far too much to write safely |
| No server, clients use MQTT | nothing to add | does not serve systems that only speak OPC UA |

## Decision

A sink `type: opcua-server` in its own crate, with `async-opcua` 0.20 and the feature `server`.
It takes the messages of JSON UNS through its own queue, like every output.

- Only `Basic256Sha256` with signing and encryption, and one user with a password. No anonymous.
- Every variable has the access level "current read". There are no methods of our own.
- Any client certificate is accepted: the password says who the client is, the certificate only
  encrypts the channel. The library logs a warning about this at start.
- A replayed value never overwrites a newer one. A point appears after its first value, and the
  server starts empty.
- `deny.toml` gets an MPL-2.0 exception for `async-opcua-server` and
  `async-opcua-core-namespace`. The crates are used unchanged.

## Trade-offs and consequences

Two more MPL-2.0 crates in the daemon, and THIRD-PARTY-LICENSES lists them. A listening port that
is not on localhost. No history read, no alarms, no certificate trust list. Removing the feature is
removing one crate, one config type and the two exceptions.
