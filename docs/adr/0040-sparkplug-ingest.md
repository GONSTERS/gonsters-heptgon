# ADR-0040: Sparkplug B ingest

- Status: accepted
- Date: 2026-12-25
- Requirements: FR-C08, FR-M07

## Context

Heptgon publishes Sparkplug B. Phase 5.3a adds reading it. ADR-0002 forbids a connector to depend
on a sink, and the protobuf messages lived in the sink.

## Decision

- The messages move to `heptgon-sparkplug-proto`; the sink re-exports them as `proto`.
- The connector only subscribes, to the topics of one edge node. It sends no `NCMD`/`DCMD`, so it
  cannot request a rebirth.
- Only metrics that a point names are kept from the births, which bounds memory.
- A connection with the group id and edge node id of an own Sparkplug sink is refused.

## Consequences

Values appear only after the edge node sends births. A Sparkplug host application (with rebirth
and primary host state) would need a command path and therefore a new decision.
