# Throughput sanity check (Phase 2)

Not evidence for NFR-01. The reference-hardware benchmark is Phase 4. These numbers only show
that the queue and the whole path are not an obvious bottleneck at the sizes of the plan.

Machine: Apple M4 laptop, Docker Desktop, dev container is an aarch64 Linux VM with 10 CPUs and
8 GB. Mosquitto runs in another container on the same host. Debug build for the tests, release
build for the whole path.

## Queue alone

`cargo test -p heptgon-buffer --release --test throughput -- --ignored --nocapture`
(records of 230 bytes, container file system):

| Policy | Append | Read and ack |
|---|---|---|
| `fsync: never` | 2,373,502 rec/s | 3,624,040 rec/s |
| `fsync: interval 1000 ms` | 1,619,774 rec/s | 5,251,139 rec/s |
| `fsync: always` | 3,337 rec/s | 2,398,082 rec/s |

## Whole path

`heptgond` (release) with the sim connector, N points of `counter`, interval 100 ms, one JSON UNS
sink with QoS 1 to Mosquitto. Published messages counted over 20 s through the API
(`heptgonctl sinks --json`) after 8 s of warm-up:

| Points | Offered | Published | Resident memory | Queue after 28 s |
|---|---|---|---|---|
| 500 | 5,000/s | 5,002/s | 8.4 MiB | depth 136, oldest 13 ms |
| 2,000 | 20,000/s | 20,015/s | 13.3 MiB | depth 1,240, oldest 29 ms |
| 5,000 | 50,000/s | 39,621/s | 21.5 MiB | depth 296,006, oldest 5.9 s, 63.6 MB |

At 50,000 samples/s the path saturates at about 40,000/s. The surplus is kept in the queue (nothing
is dropped at 256 MiB), memory stays flat, and the queue drains when the load drops. Where the
limit sits (client, broker, container network or the daemon) was not investigated.
