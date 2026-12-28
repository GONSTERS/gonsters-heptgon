# ADR-0049: Kafka output with the pure-Rust client rskafka

- **Status:** Accepted
- **Date:** 2026-12-28
- **Deciders:** maintainer
- **Requirements:** FR-S06 (separate sinks), FR-R01, FR-M07

## Problem

Sites with a Kafka pipeline want the gateway to produce to it, with the same durable queue and
replay as the other outputs.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. `rskafka` | Rust only, small, TLS (rustls) and SASL | no idempotent producer or transactions; younger |
| B. `rdkafka` (librdkafka) | the most complete client | C library: FFI, a C tool chain for every target |
| C. A bridge behind the broker (Kafka Connect) | nothing to build | one more service; no acknowledgement back to the gateway's queue |

## Decision

A, as a transport of the JSON sink (ADR-0047): key is the UNS topic, value the payload, partition
chosen by the Java client's murmur2 hash, `acks` of all in-sync replicas. No compression, no
topic creation, one bootstrap broker in the URL. Credentials only over `kafkas://`.

## Trade-offs and consequences

Delivery is at least once; consumers recognise a repeat by `epoch` and `seq`. The Rust client's own
retry messages are hidden at the default log level; `RUST_LOG` shows them.

## Compatibility and licensing impact

New sink type `kafka` with keys `topic` and `sasl`; the config schema changes additively.
`rskafka` is `MIT OR Apache-2.0`; `cargo deny check bans licenses sources` passes unchanged.

## Evidence

On 2026-12-28 against `apache/kafka:4.1.0` (plain and SASL/PLAIN listeners):
`cargo test -p heptgon-sink-kafka --test broker` 3 passed; `heptgond` with a simulator and the
broker stopped for 40 s: 1212 data records, 1212 distinct `seq`, 94 replayed, no gap.
Not tested: TLS, SCRAM, more than one broker, managed services.
