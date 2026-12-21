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

## Linux IPC run (2026-12-21)

Same test (`crates/heptgond/tests/bench.rs`), 500 points per connection, QoS 1 JSON UNS sink, `fsync: interval`, 10 s warm-up and 60 s window. **Not the 4-core/8-GB reference machine**, so it does not close NFR-01 on its own.

| | |
|---|---|
| Machine | Intel Core i3-10300T (4 cores, 8 threads), 14 GB RAM, SATA SSD (ext4 on LVM), Ubuntu 26.04, x86_64, bare metal |
| Run | Mosquitto 2 and the test on the same host over loopback. The first four rows: one container limited to 4 CPUs (`--cpus 4`), broker not pinned, queue in the container overlay. All later rows: daemon and probe pinned to cores 0 to 2 (CPUs 0,1,2,4,5,6), Mosquitto on core 3 (CPUs 3,7); the queue directory is named in the table |
| Other load | `my-sde` was stopped for all rows except the first 10,000/s run, which was repeated without it |

| Offered (samples/s) | `inflight` | Queue storage | Delivered (samples/s) | p50 / p95 / p99 (ms) | RSS |
|---|---|---|---|---|---|
| 10,000 | 32 | overlay | 9,951 | 5 / 28 / 50 | 13.5 MiB |
| 20,000 | 32 | overlay | 19,991 | 2 / 11 / 50 | 13.4 MiB |
| 50,000 | 32 | overlay | 38,941 | 15 / 156 / 229 | 13.4 MiB |
| 50,000 | 256 | overlay (first run `--cpus 4`, then pinned) | 33,300 to 35,600 | 14 / 18 to 20 / 41 to 44 | 13.4 to 13.9 MiB |
| 50,000 | 256 | host ext4 (3 runs) | 38,185 / 37,865 / 36,997 | 13 / 18 to 20 / 44 to 46 | n/a |
| 50,000 | 256 | host ext4, `fsync: never` | 39,370 | 13 / 17 / 42 | n/a |
| 50,000 | 256 | tmpfs (3 runs, **no durability**) | 48,843 / 47,937 / 44,147 | 2 to 12 / 14 to 26 / 16 to 39 | n/a |

- NFR-02 holds on this IPC (p95 28 ms at 10,000/s). NFR-03 idle RSS holds (13 to 14 MiB).
- **NFR-01 (35,000/s after the PRD v0.5 change):** 37,000 to 39,000/s with the durable queue on ext4. 50,000/s was not reached on this machine. Single runs vary by 1,000 to 2,000/s.
- The tmpfs rows show that the queue's storage limits throughput. They are not durable and are not a claim for any NFR.
- **Cause of the 20 % gap between ext4 and tmpfs: not found.** Ruled out: `fsync` policy (same with `fsync: never`), SSD bandwidth (379 MB/s sequential write, the queue needs about 15 MB/s), CPU (no thread at 100 %), per-call cost of `openat`, `pread64` and `write` (the same on both), the cursor `rename` (an in-place write gained about 3 %), CPU contention with the broker. `strace` on ext4 shows `fsync` and `rename` stalls of 90 to 190 ms in bursts; the call that blocks the write path was not identified. Not tested: `perf` or `bpftrace`, mount options, other disks.
- A Mosquitto with `max_inflight_messages 0` and `max_queued_messages 0` made probe latency grow to seconds (the broker queues faster than the probe reads) and is not a valid setup for this benchmark.
- Side finding, not changed: `read_at` in `crates/heptgon-buffer/src/storage.rs` opens the segment file on every read (about 10,000 `openat` per second at 50,000 samples/s). Cheap on both storages here.
- Not measured on the IPC: throughput with a remote or TLS broker, several sinks, NFR-04 recovery time, NFR-05 soak.
