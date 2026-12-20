# STOP GATE 2.5 report: Phase 2.5, Sparkplug B sink

Branch `phase-2.5/sparkplug`, PR #4. Plan: `docs/plans/phase-2.5.md` (approved 2026-12-20).
All 15 tasks of the plan are done, one Conventional Commit each (plus one fix commit found by my own
review), all signed off. Phase 3 is **not** started.

## 1. Gate artefacts

| Artefact | Where |
|---|---|
| Plan, decisions Q-P25-1 to Q-P25-6 | `docs/plans/phase-2.5.md` |
| Transport and protobuf source | `docs/adr/0013-mqtt-transport-and-protobuf-source.md` |
| Lifecycle, delivery, mapping (with amendments from the build) | `docs/adr/0014-sparkplug-lifecycle-and-mapping.md` |
| Consumer guide and mapping table | `docs/sparkplug.md` |
| Config reference, example | `docs/config.md`, `examples/sim-both.yaml` |
| Operations guide | `docs/operations.md` (new Sparkplug section) |
| Test results with exact commands | `docs/testing/phase-2.5/test-summary.txt` |
| Message log decoded by the independent decoder | `docs/testing/phase-2.5/message-capture.txt` |
| Independent decoder and host simulator | `testenv/sparkplug/` |

## 2. What was built

- `heptgon-mqtt`: the MQTT client, moved out of the JSON sink with no behaviour change, now with binary
  payloads, subscriptions and a replaceable will. Both sinks use it; they share no delivery code.
- `heptgon-sink-sparkplug`: protobuf types written by hand from the specification's field numbers
  (the official EPL file is only in `testenv/`), the node session (`bdSeq`, `seq`, aliases, births, will),
  the delivery loop on its own queue, historical replay, rebirth, ignored commands, primary host.
- Config: `type: mqtt-sparkplug` with `group_id`, `edge_node_id`, `primary_host_id`, `rebirth_min_interval_s`.
- Daemon: starts both sink kinds, reload births and kills only the devices that changed, status API,
  `heptgonctl sinks`, `heptgon_sparkplug_*` metrics.
- `testenv/sparkplug`: Python decoder, validator and host simulator built from the official Tahu definition.
- CI: decoder replay of the end-to-end captures, Sparkplug chaos tests, a coverage gate for the crate.

## 3. Results

Exact commands and numbers are in `test-summary.txt`.

- Gate on the final code: fmt, clippy `-D warnings`, 411 tests passed and 0 failed, doc, cargo deny, cargo audit: all OK.
- End-to-end with the real `heptgond`, Mosquitto and `mosquitto_sub`/`mosquitto_pub` (4 tests): JSON and
  Sparkplug at once; a killed daemon leaves an NDEATH with the NBIRTH's `bdSeq` and a restart births again;
  the primary host gates the births; a rebirth keeps `bdSeq` and restarts `seq` at 0; other commands are
  ignored and counted; host offline gives NDEATH; a Sparkplug sink with no broker does not disturb the JSON sink.
- The independent decoder replayed the three captures (7, 13 and 231 messages): **no violations**.
- Chaos for Sparkplug (outage, `kill -9` with `fsync: always`, overflow with both policies, full disk,
  reload under load): the five that need no special disk ran **20 of 20** times without a failure;
  the full-disk test ran 3 of 3 (after one failing run that was a bug in my test, see `test-summary.txt`).
  The `counter` point is the gap detector: no value is missing after an outage, a kill or a reload.
- Coverage of `heptgon-sink-sparkplug`: 92.34 % lines (gate 80 %).

## 4. Behaviour changes and deviations from the plan

Please read these, they are decisions you did not make yet.

1. **QoS 1 by default** (Q-P25-1, as you approved): the specification says QoS 0. `qos: 0` follows it and can
   lose what was in flight. A host that rejects QoS 1 from an edge node needs `qos: 0`.
2. **`bdSeq` is Int64, 0 to 255, and random at the start of the daemon.** I first planned UInt64 that
   increases. A restart can therefore give a lower number than before; hosts must pair NDEATH and NBIRTH by number.
3. **Records made before the first broker connection of a run are live**, not historical (the same rule as
   the JSON sink). Records queued after a connection existed, and records of an earlier run, are historical.
4. **The quality reason is not sent** (ADR-0014 planned a `QualityReason` property). Only `Quality`
   (192, 64, 0) goes out, and a bad value is null. The JSON sink still carries the reason.
5. **DDEATH waits for the queue**: a device dies after the data already queued for it was handed over.
   A device with several connections dies only when all of them stopped.
6. **One stuck sink can no longer stall the others, but it can now lose input.** `broadcast` waits at
   most 2 s per sink and then drops that input for that sink with a warning in the log. Before, the
   whole daemon waited. The drop is logged, not counted in a metric.
7. **Metric names** are `heptgon_sparkplug_*`, not the `sparkplug_*` names of the plan.
8. **No `NDATA`**, no templates or datasets, one primary host, no failover. Documented in `docs/sparkplug.md`.
9. **Not done:** chaos tests for the Sparkplug sink on aarch64 (QEMU, no broker there, as in Phase 2);
   a test with a vendor Sparkplug host. The decoder is a subset of the specification, not the TCK.
10. **CI:** all required checks passed on the last code commit `d7b0b1a` (x86_64 test with the decoder replay 4m38s, aarch64 test, chaos with both chaos files 5 runs each 21m8s, coverage gate for the crate, deny, audit, signoff). The commit that adds this report changes only documents; its CI result is in the PR.

## 5. Findings from my own review that are not fixed

I reviewed the task 10 commit and audited the repo. Fixed in `b11f26d`: the broadcast stall, the feeder that
hid a failed sink, the device that died when one of two connections stopped. Not fixed, your call:

- Queue file I/O (`append`, `read`, fsync) runs on async worker threads. With `fsync: always` or a slow disk it
  holds a worker. Fine at the assumed load, worth a `spawn_blocking` wrapper before Phase 4.
- The connection forwarder returns without a log line if the mapper lock is poisoned (only after a panic).
- The JSON sink's `on_ack` may count a rejected token that is not in flight, as the Sparkplug sink did until the
  lifecycle test found it. I fixed the Sparkplug sink only and did not check the JSON sink.
- `opcua`, `s7`, `modbus` and `mqtt` connector crates are still empty placeholders (Phase 3).

## 6. Decisions and questions for you

1. **Accept ADR-0013 and ADR-0014 with their amendments?** Approving the PR moves them on.
2. **QoS default 1 stays?** (item 1 above.) The alternative is strict QoS 0 with no at-least-once for Sparkplug.
3. **Item 6 (2 s limit per sink).** Do you prefer a counted drop with a metric, or a per-sink queue in front of the
   sink so that nothing is lost? The second one is more work.
4. **Phase 3 (real connectors)** needs its own plan first. I will write it after this gate and not before.

## 7. Open items on your side

- Remove org owners `elaif9` and `lilgibs-gtr` (needs `gh auth refresh -h github.com -s admin:org` or the web UI) and
  require 2FA for the org (web UI).
- Permission to contribute the `rumqttc` fix upstream.
- Release checks R1 to R15 (`docs/release-checks.md`) are still open.
- Optional on `main`: require one review, and `enforce_admins`.
- A throwaway demo API token from Phase 1 stays in the git history of the now public repository.
