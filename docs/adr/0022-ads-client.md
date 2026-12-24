# ADR-0022: ADS client: our own small read-only client

- **Status:** Accepted 2026-12-23 (autonomous run; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06

## Decision

`heptgon-connector-ads` has its own AMS/TCP client. It builds two requests, both the ADS command `ReadWrite` with a fixed
read-only index group: symbol information by name (`0xF009`) and sum read (`0xF080`). Symbols are resolved to index group
and offset and cached per connection. **Symbol handles are not used**, because releasing one needs the Write command.

The `ReadWrite` command can also write when used with other index groups. That is why the two groups are constants inside
the two builder functions and nothing else can call the generic encoder from outside the module; tests check both.

Alternatives: Beckhoff's `AdsLib` (MIT, C++, needs FFI) and Rust crates expose writing; not adopted.

## Consequences

Unit, property and fault tests, a Python test server, and a check against the independent `pyads` test server. No TLS
(Secure ADS is not implemented): isolate the network. Simulator only: no compatibility claim.
