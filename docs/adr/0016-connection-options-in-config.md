# ADR-0016: Connection options in the config

- **Status:** Accepted 2026-12-20 (Phase 3 plan approved; Q-P3-6)
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C06, FR-M01 (config validation), NFR-06. Related: ADR-0002, ADR-0008

## Problem

A connection has host, port, unit id, security settings, certificates and credentials. Today the only
connector, `sim`, has its own `sim:` block in `ConnectionConfig`. Four more connectors need the same, and a
typo in one connector's option must be a config error, not an ignored key. Secrets must not appear in
plain text or logs.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. One typed block per connector (`modbus:`, `opcua:`, ...), exactly one allowed | Typed, schema per connector, same pattern as `sim:` | A new connector needs a config change |
| B. A free-form `options:` map validated by the connector | No config change per connector | Config crate cannot validate or generate a schema, errors come late |
| C. One flat struct with all options | Simple | Keys of other connectors are accepted silently |

## Decision

Option A. `connections[].<connector name>` holds the options of that connector, named like the connector
kind (`modbus`, `mqtt`, `opcua`, `s7`, `sim`). A connection may only carry the block of its own `connector`;
any other block is a config error naming the key. The structs live in `heptgon-config` (like `SimSettings`);
`heptgond` maps them to the plain option structs of each connector crate, so connector crates do not depend on
`heptgon-config`. The point `address` string stays the per-point part and is parsed by the connector at build time,
so a wrong address is reported before anything starts (as now).

- Secrets (`password`, `private_key_passphrase`) use the existing secret references (`env:` or `file:`) and are
  resolved at start, never stored in `Config` as text, never printed by `config` or logs.
- File paths (trust store, certificates, keys) are checked for existence at start, not at load, so `validate`
  works on another machine.
- The JSON Schema is generated for every block (`UPDATE_SCHEMA=1`).
- `heptgond` has one enum `AnyConnector` that implements `Connector` by delegation to the four connectors and
  `sim`, because the trait is not object safe.

## Trade-offs and consequences

- Adding a connector touches `heptgon-config` and `heptgond` (one enum arm each). This is deliberate: nothing is
  loaded at run time (PRD 4.2).
- The config reference grows by one section per connector.

## Compatibility and licensing impact

Additive keys in the config schema. Existing configs stay valid. No wire or disk change. No new dependency.
