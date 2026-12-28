# ADR-0047: HTTPS push and database outputs as transports of the JSON sink

- **Status:** Accepted
- **Date:** 2026-12-28
- **Deciders:** maintainer
- **Requirements:** FR-S06 (separate sinks), FR-R01, FR-M07

## Problem

Some sites have no broker consumer: they want the data POSTed to their own service, or written
into InfluxDB or PostgreSQL/TimescaleDB. Each needs a durable queue, replay and status, which the
JSON sink already has.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. A bridge behind the broker (Telegraf and the like) | nothing to build | one more service to run; no acknowledgement back to the gateway's queue |
| B. A new sink crate per target, each with its own loop | free to differ | three copies of the delivery, replay and acknowledgement logic |
| C. The delivery loop of the JSON sink over a new transport (`Publisher` and `Events`) | that logic exists once; small crates | the targets inherit the JSON UNS message model |

## Decision

C. `heptgon-sink-http` (JSON array, or InfluxDB line protocol) and `heptgon-sink-postgres`
implement the transport traits of `heptgon-mqtt`. Every output of a config still has its own queue,
task and lifecycle. An acknowledgement is a 2xx answer or a committed statement. Data the target
refuses (HTTP 400, 413, 422; SQLSTATE 22 and 23) is isolated by splitting the batch and dropped
alone; every other failure keeps it queued. The MQTT habit of sending the last values again after
a reconnect is off for these sinks. Heptgon creates no tables, databases or buckets.

## Trade-offs and consequences

- Database rows carry what a JSON UNS data message carries; `meta`, status and events are not
  written.
- One connection and one request at a time per sink: throughput is batch size over round trip.
- `Events` now has non-MQTT implementers; its wording ("broker") is MQTT's.

## Compatibility and licensing impact

New sink types `http-push`, `influxdb`, `postgresql`; keys `batch_max`, `table`. Existing configs
and wire contracts do not change. No new external dependency: `hyper`, `rustls`, `tokio-postgres`
and `tokio-postgres-rustls` were already in the workspace.

## Evidence

`cargo test --workspace` with the test broker; `heptgon-sink-postgres` against a PostgreSQL
container (`HEPTGON_TEST_PG_HOST`); manual runs of `heptgond` against a local HTTPS server,
InfluxDB 2.7 and PostgreSQL. Not tried with TimescaleDB, InfluxDB 1.8 or 3.
