# Benchmarks

**None of the figures below is evidence for NFR-01 to NFR-03.** Those targets are defined on a
reference machine (PRD, section 9) that these runs did not use. They show what one development
machine did.

## Run of 2026-12-30

| What | Value |
|---|---|
| Machine | Apple M4 (10 cores, 16 GB), Docker Desktop, Linux aarch64 |
| Limit of the container | 4 CPUs, 8 GB |
| Build | release, Rust 1.100.1, the code of 1.3.1 with the changes of phase 10.1 |
| Broker | `eclipse-mosquitto:2` on the same network namespace, no TLS |
| Sink | one `mqtt-json`, QoS 1, queue on the file system of the container |
| Source | the `sim` connector |
| Each run | 10 s warm-up, 60 s measured |
| Disturbance | the machine was not idle: other test containers were running |

Latency is from the edge receipt time of a sample to a subscriber behind the broker, so a little
more than the "edge receipt to publish" of NFR-02.

| Load | Runs | Delivered, samples/s | p50, ms | p95, ms | p99, ms | Peak RSS, MiB | CPU, % of one core |
|---|---|---|---|---|---|---|---|
| 1/s (idle) | 1 | 1 | 2 | 19 | 22 | 11 | 0 |
| 10,000/s, `inflight: 32` | 3 | 9,993 to 9,997 | 4 to 5 | 44 to 61 | 103 to 112 | 17 | 28 to 29 |
| 35,000/s, `inflight: 32` | 3 | 18,850 to 18,964 | about 17,000 | about 31,000 | about 31,000 | 26 | 47 to 57 |
| 35,000/s, `inflight: 256` | 3 | 34,984 to 34,996 | 23 to 31 | 172 to 225 | 311 to 401 | 26 | 59 to 65 |
| 20,000/s, 20,000 points on 100 connections, `inflight: 32` | 2 | 20,013 to 20,022 | 31 to 32 | 427 to 512 | 602 to 615 | 94 to 96 | 47 to 48 |

What this says:

- With the default `queue.inflight: 32`, one output did not keep up with 35,000 samples/s: the
  queue grew to about 1.1 million records and about 50,000 to 60,000 were dropped in a run. With
  `inflight: 256` it kept up and dropped nothing.
- At 10,000 samples/s the p95 latency was above the 50 ms of NFR-02 in two runs of three.
- Memory stayed far below the limits of NFR-03.

## Run it yourself

The benchmark is `crates/heptgond/tests/bench.rs`. It needs a broker on port 11883.

```sh
BENCH_POINTS=1000 BENCH_INTERVAL_MS=100 BENCH_SECONDS=60 HEPTGON_TEST_MQTT_HOST=127.0.0.1 \
  cargo test --release -p heptgond --test bench --locked throughput_latency_and_memory -- --ignored --nocapture
```

`BENCH_INFLIGHT` sets `queue.inflight`, `BENCH_PER_CONNECTION` the points of one connection.

## Not measured

The reference machine, NFR-04 (kill and recovery), a remote broker, TLS, Sparkplug B and the other
outputs, any real device.
