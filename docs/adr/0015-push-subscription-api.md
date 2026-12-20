# ADR-0015: Push (subscription) API of the connector SDK

- **Status:** Accepted 2026-12-20 (Phase 3 plan approved; Q-P3-3)
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C01, FR-C04, FR-C05, FR-M07. Related: ADR-0002

## Problem

The SDK only knows polled `read`. OPC UA monitored items and MQTT ingest deliver changes by themselves. The
runtime must still own reconnect, state events and the bad-quality rule (FR-C05), and a fast source must never
block the protocol task or grow memory without bound.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. A bounded stream per connection that coalesces per point | Fits the supervisor, no callbacks into runtime code, memory bound is the number of points | A burst on one point loses the older values of that burst |
| B. A callback trait the connector calls | Simple for connector authors | The connector calls into runtime code from its own tasks; back-pressure and panics cross the boundary |
| C. An `mpsc` channel with `try_send` | Familiar | Drops the *newest* when full, and needs a size guess |

## Decision

Option A.

- `Connector::subscribe(&self, points: &[PointSpec]) -> Result<Subscription, ConnectorError>`. The default returns
  `Unsupported`. A connector with `capabilities().subscribe == true` implements it and the supervisor uses it
  instead of the poll scheduler for that connection. `PointSpec.interval` is only a sampling hint for the source.
- `Subscription` is the receiving end of `push::channel(points)`. The connector keeps the `PushSender`.
  `PushSender::send(index, reading)` never blocks: the pending value of that point is replaced by the new one
  (**drop-oldest per point**), and a counter of replaced values grows. So at most one pending change per point exists.
- The sender reports the end with `PushSender::close(error)`; dropping it ends the stream with a protocol error
  ("subscription ended"). Either one makes the supervisor treat it as a lost connection: every point is reported bad
  once, the state goes to `retrying`, and after backoff the connector connects and subscribes again (FR-C05).
- The first value after every (re)subscribe is the connector's job (OPC UA sends it, MQTT has none until a message).
- Heartbeat re-publication of quiet points stays in the mapper (`heartbeat_s`), not in connectors.
- There is still no write method. A subscription is a read.

## Trade-offs and consequences

- A source that changes faster than the pipeline drains loses intermediate values of a point (counted). Sinks
  already work from the latest value per point plus the queue, so this is the same trade as a poll interval.
- Connectors that push must run their own task; they own its shutdown (`disconnect`).

## Compatibility and licensing impact

Additive change to the SDK (`subscribe` with a default). No config, wire or on-disk change. No new dependency.
