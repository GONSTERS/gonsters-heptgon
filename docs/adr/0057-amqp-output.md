# ADR-0057: AMQP 0-9-1 output with lapin

- **Status:** Accepted
- **Date:** 2026-12-31
- **Deciders:** maintainer (phase 11 plan)
- **Requirements:** FR-S06, NFR-06

## Problem

Users want the data in RabbitMQ. A client library is needed; only `ring`, no `aws-lc`, and the
licence policy apply.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| `lapin` | maintained, MIT | its `rustls` feature brings `aws-lc` |
| `amqprs` | smaller | refused by the licence check |
| RabbitMQ's MQTT plugin, no new code | nothing to add | needs a plugin on the broker |

## Decision

`lapin` 4 with the features `tokio`, `rustls--ring` and `rustls-native-certs`, without `rustls`.
Messages are persistent and published with publisher confirms. The output declares nothing.

## Trade-offs and consequences

No `mandatory` flag: what no queue is bound for is dropped by the broker without an error. No
client certificates.

## Compatibility and licensing impact

MIT. New sink type `amqp` and key `exchange`.

## Evidence

`Cargo.lock` has no `aws-lc` package. `crates/heptgon-sink-amqp/tests/server.rs` passed against
RabbitMQ 4 without TLS and with a test CA; a CA that did not sign the certificate was refused.
