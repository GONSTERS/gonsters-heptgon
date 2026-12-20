# ADR-0013: Shared MQTT transport crate and the source of the Sparkplug protobuf definitions

- **Status:** Accepted 2026-12-20 (Phase 2.5 plan approved; Q-P25-2 and Q-P25-3).
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-S01, FR-S06. Related: ADR-0002 (workspace layout), ADR-0003 (licence policy), ADR-0004 (MQTT client)

## Problem

1. The Sparkplug sink needs the same MQTT connection handling as the JSON sink (TLS, MQTT 3.1.1
   and 5, reconnect with backoff, last will, tracked publishes, events). Today that code is
   `client.rs` inside `heptgon-sink-json`. FR-S06 says the two sinks are independent, so neither
   may depend on the other. Sparkplug also has to subscribe (NCMD, STATE), which the client cannot do.
2. Sparkplug B payloads are protobuf. The official definition (`sparkplug_b.proto`) is published
   under the Eclipse Public License 2.0. CLAUDE.md: EPL needs an approved ADR.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Sparkplug sink depends on `heptgon-sink-json` | no new crate | breaks the independence of the sinks, drags JSON code in |
| Copy `client.rs` into the Sparkplug crate | independent | two copies of security relevant TLS code to patch |
| **New crate `heptgon-mqtt` with the transport only** | one copy, no encoding knowledge, both sinks depend on it | one more crate, a mechanical move |
| Vendor the Eclipse `.proto` and generate with `prost-build` | exact field numbers by construction | EPL-2.0 file in the product, needs `protoc` or a build dependency |
| **Hand-written `prost` structs from the specification** | no EPL file, no build step, no `protoc` | field numbers typed by hand, so they need an independent check |
| Own Rust decoder as the only test | no EPL anywhere | not independent: the same person's reading of the spec on both sides |

## Decision

1. Create `crates/heptgon-mqtt`. It holds what `client.rs` and `message.rs` hold today, unchanged
   in behaviour, plus: `Publisher::subscribe(topic, qos)` (default: not supported, so test doubles
   need no change), `LinkEvent::Message { topic, payload }` for incoming publishes, a `PayloadKind`
   (`Json` or `Binary`) in `LinkSettings` that selects the MQTT 5 payload properties, and the
   Sparkplug needs for QoS 0 and 1. It knows nothing about topics or payload formats.
   `heptgon-sink-json` re-exports `client` and `message` from it, so its public paths and its tests do
   not change. `heptgon-sink-sparkplug` depends on `heptgon-mqtt` only.
2. The shipped Sparkplug encoder uses hand-written `prost` message structs (`Payload`, `Metric`,
   `PropertySet`, `PropertyValue`, `DataSet` and the data type enum) with the field numbers of the
   specification. No `.proto` file from Eclipse is part of the product, and `prost-build` is not used.
3. The independent check is a Python program in `testenv/sparkplug/` that decodes every payload
   with the **official** `sparkplug_b.proto` (EPL-2.0). That file sits next to the program with its
   licence header and a README that says it is test tooling and is never built into or shipped
   with any Heptgon artefact. The Python `protobuf` package (BSD-3-Clause) runs only in the test
   container. A test in Rust also checks every field number we use against the numbers written in
   `schemas/sparkplug/field-numbers.txt`, which is copied from the specification text by hand and
   reviewed.

## Trade-offs and consequences

- The JSON sink changes only by deleting files and adding a re-export. Its whole suite (unit,
  lifecycle, broker, contract, end to end, chaos) must pass before and after the move.
- A wrong field number would be found by the independent decoder, not by our own tests.
- The EPL-2.0 file is in the repository, but only as test tooling. If the project later wants a
  repository with no EPL file at all, the decoder can be rewritten around our own definitions and the
  independence argument is then weaker.

## Compatibility and licensing impact

No config or wire change for the JSON sink. New crate `heptgon-mqtt` (Apache-2.0). New product
dependency: `prost` (Apache-2.0), checked with `cargo deny`. `testenv/sparkplug/sparkplug_b.proto`
is EPL-2.0 and test-only; the `deny.toml` licence policy covers Cargo dependencies and is not
affected.

## Evidence

JSON sink suite green before and after the move (task 3). Independent decoder runs against the
real broker (task 12).
