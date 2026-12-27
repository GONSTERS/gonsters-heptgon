# ADR-0044: Alarms and events are a buffered, opt-in event type

- Status: Accepted (maintainer, 2026-12-27)
- Date: 2026-12-27
- Requirements: FR-C10, FR-M07, FR-J01

## Context

PLCs and machines report alarms as events, not as values. OPC UA has Alarms and Conditions for
this. Polling a value per alarm bit loses text, severity and short events. The JSON UNS contract
already has an `event/{event_type}` branch.

## Decision

- A new event type `alarm` under the asset, only for connections configured for it. It is an
  addition to `uns-json/1`: no existing topic or field changes.
- Alarms go through the same durable queue as samples, are never retained, and carry `replay`.
- OPC UA uses an event subscription only. ConditionRefresh and Acknowledge are method calls and
  are not used (FR-M07).
- The Sparkplug sink drops alarms; Sparkplug B has no alarm message.
- The plugin protocol has no alarm message yet; plugins cannot report alarms.

## Consequences

- A consumer cannot build the list of active alarms from a fresh start: conditions that were
  already active are reported only at their next change.
- At most 1000 alarms wait between the connector and the sink; older ones are dropped with a
  warning.
- Consumers that validate `event/#` against the `connection_state` schema must accept `alarm` too.
