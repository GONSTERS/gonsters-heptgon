# Benchmarks (NFR-01, NFR-02, NFR-03)

Measured 2026-12-21 on the maintainer's development machine. **This is not the reference machine** of NFR-01 (a 4-core/8-GB Linux IPC):
the numbers show what the code does on this hardware, they do not close the NFRs. Raw output: [benchmark-raw.txt](benchmark-raw.txt).

| | |
|---|---|
| Machine | Apple M4 (Mac16,10) running Docker Desktop 28.3.3 |
| Linux VM | kernel 6.10.14-linuxkit, aarch64, **10 vCPUs, 8 GB** (shared with other containers that were running) |
| Daemon | release build (`lto = "thin"`), commit of the PR #6 branch, in the dev container |
| Broker | Mosquitto 2 (the test broker) on the same host, reached through the Docker host gateway |
| Load | sim connector, 500 points per connection, a new value every sample (nothing suppressed by deadband), QoS 1 JSON UNS sink, durable queue with `fsync: interval` |
| Probe | one plain MQTT 3.1.1 subscriber, same container and clock; latency = receive time minus the sample's `ets` (ms resolution) |
| Method | 10 s warm-up, 60 s window, `cargo test --release -p heptgond --test bench -- --ignored` (`crates/heptgond/tests/bench.rs`), single run per row |

## Results

| Offered (samples/s) | `inflight` | Delivered (samples/s) | Latency p50 / p95 / p99 / max (ms) | RSS | CPU (of one core) | Queue |
|---|---|---|---|---|---|---|
| 10,000 | 32 (default) | 10,001 | 10 / 18 / 23 / 67 | 12.2 MiB | 13 % | empty at the end |
| 20,000 | 32 (default) | 19,997 | 9 / 18 / 23 / 53 | 15.8 MiB | 19 % | ~300 records |
| 50,000 | 32 (default) | **33,965** | 12,598 / 21,381 / 22,016 / 22,042 | 24.1 MiB | 38 % | **1.1 M records, 268 MB, 21,757 dropped** (size limit) |
| 50,000 | **256** | 49,989 | 8 / 19 / 27 / 54 | 24.9 MiB | 52 % | ~230 records |

## What this shows

- **NFR-02 (p95 < 50 ms at 10,000 samples/s, no backlog): p95 18 ms measured here.** The probe measures edge receipt to a subscriber behind the broker, which is more than edge receipt to publish, so the margin is conservative. Not yet measured on the reference hardware.
- **NFR-01 (50,000 samples/s): reached only with a larger in-flight window.** With the default `inflight: 32` the sink is limited by the broker round trip (QoS 1 acknowledgements) and delivers about 34,000 samples/s here; the queue grows and, once its size limit is hit, drops the oldest records (counted, as designed). With `inflight: 256` it delivers 49,989 samples/s with a p95 of 19 ms. **Finding: for loads above about 30,000 samples/s raise `queue.inflight`; the default stays at 32 for conservative broker behaviour.** This is documented in [operations.md](../../operations.md). Whether a broker accepts a window of 256 depends on the broker (MQTT 5 receive maximum, `max_inflight_messages` and similar settings).
- **NFR-03 idle RSS < 50 MB:** 8.2 MiB measured in Phase 3 (`docs/testing/phase-3/performance-sanity.md`). At 50,000 samples/s, 24.9 MiB.
- **NFR-03 < 300 MB at 100 connections and 20,000 points:** 62.6 MiB measured in Phase 3 with Modbus connections at 1 s.
- Memory stays small because the queue is on disk; the daemon is bounded by design, and the soak run checks that it stays so.

## Not measured here

- The reference 4-core/8-GB Linux IPC. Repeat with the command above on that machine; `BENCH_OUT=file` saves the report.
- Throughput with a remote broker, a TLS broker, or several sinks at once (the Sparkplug sink doubles the encode work).
- Latency under a backlog (replay), and CPU limited to 4 cores.
- NFR-04 recovery time. Correctness (nothing acknowledged is lost after `kill -9`) is covered by the chaos tests in CI; the time to the first delivered record after a restart was not measured.
- NFR-05: see [soak.md](soak.md).
