# Phase 3 Plan: real connectors (Modbus, MQTT ingest, OPC UA, S7)

**Status:** Approved 2026-12-20, with the recommendations for Q-P3-1..7.
**Branch:** `phase-3/connectors`
**Source of truth:** `docs/PRD.md` v0.4 (FR-C01..C06, section 4.3, section 10, NFR-01, NFR-03, NFR-06, NFR-07), ADR-0002, ADR-0003, ADR-0004.
**Exit (STOP GATE 3):** each of the four connectors reads from an automated test server or simulator in CI and passes the common conformance suite; subscriptions push where the protocol allows it; the library and licence decisions are ADRs; one page per connector with its simulator gaps; test logs. **No claim of real PLC or real server compatibility.**

---

## 1. Goal

Replace the four placeholder crates under `crates/connectors/` with working read-only connectors, behind the
connector SDK that already exists (Phase 0, polling `read`). The sinks, queues and API do not change.

```
OPC UA | S7 | Modbus TCP/RTU | MQTT | simulator
   -> connector runtime (supervise, backoff, state) -> scheduler / subscription -> mapper -> queues -> sinks
```

Read-only stays absolute (CLAUDE.md): no write method exists in the SDK, and no connector may add a write
call to its protocol library, a "method call" on OPC UA included.

## 2. What the SDK has and what it lacks

Checked in `crates/heptgon-connector-sdk` and `heptgond`:

| Need | Today | Phase 3 |
|---|---|---|
| Poll read of a list of points, one `Reading` per point | yes (`Connector::read`, `max_inflight`, `max_batch`) | keep |
| Browse | trait method, default `Unsupported`; REST `browse` returns 501 | OPC UA and S7 implement it; REST route wired (see 3.2) |
| **Push (subscription) of changes** (FR-C04) | `Capabilities.subscribe` flag only; **no API** | new, see 3.1 |
| Per-connection settings (host, port, unit id, security, certificates) | connection has `connector`, `asset`, `interval_ms`, points with an opaque `address` string | new typed `options` block per connector, see 3.3 |
| Conformance suite | `check_basic` | extend to the PRD list: reconnect, rate limit, bad quality on failure, cancellation, ordering, timeout |
| Registering a connector in the daemon | `sim` is wired by name in `heptgond/src/pipeline.rs` and `heptgon-config` | a registry, so adding a connector does not touch the scheduler |

### 3.1 Push API (SDK change, ADR-0015)
A connector with `subscribe: true` also implements one more method that starts a subscription for a list of
points and returns a stream of `(point, Reading)` plus lifecycle events. The runtime owns the loop, the
reconnect, the state events and the bad-quality marking when the stream breaks (FR-C05), exactly as it does
for polled connections. Polled connectors are untouched. A point may still carry a heartbeat re-publication
(existing `heartbeat_s`) so a quiet subscription does not look dead.
Rules: bounded channel, a slow pipeline drops the oldest queued change for that point and counts it (never blocks
the protocol task); the first value after a (re)subscribe is always published; source timestamps are kept.

### 3.2 Browse
`browse` exists on the trait and in the API contract (`GET /v1/connections/{id}/browse`) but answers 501. OPC UA
(node tree) and S7 (configured DB layout is not discoverable, so S7 returns `Unsupported`) are the only
candidates. Wire the route for connectors that implement it; the API schema test (`openapi.yaml`) is updated.

### 3.3 Connection options in config (`heptgon-config`)
Add `connections[].options`, a map that each connector validates with its own typed struct, and generate its part
of the JSON Schema. Secrets (passwords, private key passphrases) use the existing secret references
(`env:`/`file:`), never plain text, never logged. Config validation rejects an option that does not belong to
the connector and a point address that does not parse. Draft per connector:

| Connector | Options | Point `address` |
|---|---|---|
| `modbus` | `transport: tcp|rtu`, `host`, `port` (502) or `device` + `baud`, `parity`, `stop_bits`; `unit_id`; `byte_order` and `word_order` (explicit, no default guess); `timeout_ms`; `max_registers_per_read` (125); `address_base: 0|1` (required, no default, PRD 4.3) | `holding:100`, `input:7`, `coil:0`, `discrete:3` plus `count`, `type` (uint16, int16, uint32, float32 ...) |
| `mqtt` | broker `url`, `client_id`, TLS and auth like the sinks, `qos`, `topics` (wildcards allowed), `payload: json`, `exclude_topics` / loop prevention (3.5) | JSON pointer or path into the payload, e.g. `/temperature` |
| `opcua` | `endpoint`, `security_policy`, `security_mode`, `auth: anonymous|user|certificate`, `trust_store` dir, `client_certificate` and `private_key` files, `sampling_ms`, `publishing_ms`, `queue_size` | NodeId (`ns=2;s=Press1.Speed`) |
| `s7` | `host`, `port` (102), `rack`, `slot`, `timeout_ms`, `pdu_size` | `DB10.DBD4`, `M20.0`, `I0.1`, `Q1.3`, `DB10.DBW2`, with `type` |

## 4. Scope by connector

### 4.1 Modbus TCP and RTU (first: simplest, proves SDK, config and conformance)
- Function codes 1, 2, 3, 4 only (read). No 5, 6, 15, 16 anywhere in the crate; a test greps the source tree for
  write function codes in the request builder.
- Contiguous-read planner: merge neighbouring registers into blocks up to the device limit (125 registers,
  2000 coils), keep a gap tolerance, split on a failed block so one bad point does not make a block bad.
- Types: bool, int16, uint16, int32, uint32, int64, uint64, float32, float64, string; byte and word order explicit.
- Exception responses become a bad reading with a quality reason, not a connection failure; timeout and
  connection loss become a connection failure with backoff.
- RTU: serial device, framing, CRC, inter-frame timing; half-duplex, so one request at a time per bus (`max_inflight` 1).

### 4.2 MQTT ingest
- Uses `heptgon-mqtt` (already has subscribe, binary and JSON payloads, TLS, v3.1.1 and v5).
- Wildcard subscriptions, JSON extraction into points, one reading per matched point and message; source time
  from a configured payload field if present, else the receive time (marked as `edge`).
- **Loop prevention** (PRD risk): messages on the namespaces of Heptgon's own sinks (`{enterprise}/...`
  and `spBv1.0/...` of this node) are dropped by default and counted; a config check rejects a subscription
  that overlaps a sink's namespace on the same broker unless `allow_own_namespace: true` is set explicitly.
- Push connector (uses 3.1).

### 4.3 OPC UA client
- Browse, read, monitored items (push), endpoint security policies, trust store, anonymous / user / certificate auth.
- Library: spike first (Q-P3-1). Whatever is chosen, the call surface used is limited to Read, Browse,
  CreateSubscription, CreateMonitoredItems, Publish and session and secure-channel setup; **no Write, no Call**.
- Quality mapping: OPC UA `StatusCode` severity to good / uncertain / bad with the status code in the reason.
- Keeps the server timestamp separate from the source timestamp.

### 4.4 Siemens S7 (S7comm over ISO-on-TCP)
- Read of DB, M (flags), I and Q areas, basic types, PDU-aware block reads (merge, split by the negotiated PDU size).
- Library: Q-P3-2. Optimised-access DBs of S7-1200/1500 cannot be read by absolute address; documented limit,
  not hidden.
- No write, no PLC control (stop, start), no block upload or download: those requests are not implemented.

### 4.5 Shared
- Each connector is a feature-complete crate behind the same trait; the daemon links all four by default (no
  runtime plugin loading, PRD 4.2). A connector that needs native code or an unvetted dependency is isolated
  (Q-P3-1, Q-P3-2).
- `docs/connectors/<name>.md` per connector: options, addressing, types, quality mapping, tested versions
  (of the *simulator*), and a **Simulator gaps** section. No sentence says "compatible with" a PLC or server product.

## 5. Test environment (`testenv/`, simulators only)

| Connector | Test server (separate container, not linked into our binary) | Notes |
|---|---|---|
| Modbus TCP | `pymodbus` server with a scripted register map | register map in a file next to the test |
| Modbus RTU | the same server behind a `socat` pseudo-terminal pair | proves framing and CRC, **not** RS-485 timing or electrical behaviour |
| MQTT | the existing Mosquitto, plus a scripted publisher | |
| OPC UA | a server built from an open source stack with a scripted address space, with an anonymous endpoint and a secured one (self-signed test certificates generated by a script, throwaway) | interoperability with other vendors' servers is **not** shown |
| S7 | the Snap7 server (or a protocol mock if its licence blocks us, Q-P3-2) | emulates S7comm on a server; says nothing about S7-1200/1500 access settings or firmware |

Fault injection for every connector: the existing TCP fault proxy (`chaos.rs`) for cuts and delays, server restart,
malformed responses (a scripted bad-frame server), slow server (timeout), and server that refuses a point.
Test certificates and keys are generated at test time and never committed (`*.pem`, `*.key` are ignored).

## 6. Tests and acceptance (STOP GATE 3 evidence)

1. **Conformance suite** (`heptgon-connector-sdk`), run for `sim` and the four connectors against their test servers:
   connect and read; reconnect after a cut; rate limit and `max_inflight` respected; bad quality, never a fabricated
   good value, while the source is down (FR-C05); cancellation within a deadline; ordering of readings; timeout; permanent
   configuration errors are not retried (existing `is_permanent`).
2. **Per connector, against its server:** every supported type round-trips; addressing and byte-order cases;
   block planner (property tests: the merged plan reads exactly the requested points); malformed input never panics
   (fuzz-style property tests on every frame decoder).
3. **Push:** subscription delivers changes, resubscribes after a cut, bad quality on loss, first value after resubscribe.
4. **End to end** (real `heptgond`, Mosquitto, independent `mosquitto_sub`): each connector's points appear in the JSON UNS and in
   Sparkplug B, with the right type, quality and timestamps; a server restart gives bad then good; an outage of the
   *broker* still replays (Phase 2 behaviour, one run per connector).
5. **Read-only proof:** a test per connector that records every request sent to the server and fails on any write,
   method-call or control request (the test servers log them), plus the source grep for Modbus.
6. **Resource checks:** NFR-03 sampling (idle RSS, and RSS at 100 simulated connections / 20,000 points on the Modbus server),
   NFR-01 sanity at the Modbus rate, reported as measured, not as pass or fail claims beyond what was measured.
7. **Security checks:** OPC UA with a wrong or untrusted certificate fails closed; credentials never appear in logs, status,
   config dump or API (a test greps the daemon log and `/v1/config` for the test secret).
8. Gate as before: fmt, clippy `-D warnings`, test, doc, `cargo deny`, `cargo audit`, coverage >= 80 % lines per connector crate,
   chaos repeated 20x for the connector chaos file, CI green on the final commit.

## 7. Out of scope

Write-back or any control; the gRPC plugin protocol (FR-C07, P1); Sparkplug B ingest, HTTP, SQL, file connectors
(FR-C08, P1); EtherNet/IP, BACnet, MTConnect; OPC UA methods, events and history; OPC UA PubSub; S7 optimised-access
symbolic addressing; Modbus ASCII; asset templates; packaging (Phase 4); real hardware or vendor server testing.

## 8. Risks

| Risk | Mitigation |
|---|---|
| No suitable maintained OPC UA or S7 crate with an acceptable licence | Spike first with a time box; fallback is an isolated subprocess bridge (PRD 4.2), decided by ADR before any connector code |
| Library licence (MPL, LGPL) | `cargo deny` plus ADR; MPL needs an ADR, LGPL linked code is avoided, GPL/AGPL never (CLAUDE.md). Licences named in this plan are from memory and are checked by the spike |
| Simulator is not the device | Per-connector "Simulator gaps" page, no compatibility claim, release check for hardware tests stays open |
| Push path floods the pipeline | Bounded channel with counted drop-oldest per point (3.1), tested with a fast server |
| Loop between MQTT ingest and our own sinks | Default drop of own namespaces, config check, test with both on one broker |
| Test servers and their dependencies leak into the product | They live in `testenv/` containers only, not in `Cargo.lock` of the product |
| A protocol parser panics on hostile input | `unwrap`/`panic` already denied by lint; property tests on every decoder; fuzz targets are a stretch goal |
| Scope: four protocols in one phase | Order below, a STOP at each connector's last commit is possible; the gate needs all four, or an explicit decision to defer one |

## 9. Task list (one Conventional Commit each, roughly in order)

1. `docs: add phase-3 plan`
2. ✅ `docs(adr): ADR-0015 push (subscription) API, ADR-0016 connection options in config`
3. ✅ `feat(sdk): push subscription API, connector registry, extended conformance suite`
4. ✅ `feat(config): connections[].options with per-connector validation, secrets, schema`
5. ✅ `test(testenv): Modbus TCP and RTU simulators, OPC UA test server, S7 server, scripted MQTT publisher, test certificates script`
6. ✅ `feat(modbus): TCP connector, block planner, types, byte order, conformance`
7. ✅ `feat(modbus): RTU transport (serial), virtual serial test`
8. ✅ `test(modbus): fault injection, malformed frames, read-only proof, property tests`
9. ✅ `feat(mqtt-ingest): subscribe, JSON extraction, loop prevention, push conformance`
10. ✅ `docs(adr): ADR-0017 OPC UA library (spike result), ADR-0018 S7 library (spike result)` (after the two spikes, before connector code)
11. `feat(opcua): session, security, read, browse, conformance`
12. `feat(opcua): monitored items (push), reconnect, quality mapping, trust store tests`
13. `feat(s7): connection, PDU negotiation, DB/M/I/Q reads, block planner, conformance`
14. `feat(api): browse route for connectors that support it`
15. `test(e2e): every connector through heptgond to JSON UNS and Sparkplug B, server restart, broker outage`
16. `test(chaos): connector fault injection repeated 20x, read-only proofs, secrets in logs, resource sampling`
17. `ci: connector test servers in the broker jobs, per-crate coverage gates`
18. `docs: one page per connector with simulator gaps, quick start and config reference, CLAUDE.md and README`

Then: green CI on the final commit, message log under `docs/testing/phase-3/`, STOP GATE 3 report, mark the PR ready,
**wait for approval**. No Phase 4 work before that.

## 10. Decisions needed (recommendation first)

- **Q-P3-1 OPC UA library.** *Recommend:* spike two options in a time box and decide by ADR: a pure Rust client crate
  (no FFI, no `unsafe` of ours; if its licence is MPL-2.0 it needs the ADR the rules require) against `open62541`
  through an isolated FFI crate or subprocess bridge (FFI needs an approved isolated crate, CLAUDE.md). Pure Rust first
  unless the spike shows missing security policies or monitored items. Do you accept the spike-then-ADR approach, and
  that I may not start OPC UA code before the ADR is accepted?
- **Q-P3-2 S7 library.** *Recommend:* write a small own S7comm read-only client (COTP/ISO-on-TCP, setup communication,
  read variable), because the best known C library (Snap7) is LGPL and needs FFI, and a read-only client is small.
  The Snap7 *server* is used only as a test server in `testenv/` (a separate process, not linked). *Alternative:* an
  existing Rust S7 crate if the spike finds a maintained one with a permissive licence. Accept?
- **Q-P3-3 Push API shape.** *Recommend:* section 3.1, a stream per connection with a bounded channel and counted drop-oldest.
  *Alternative:* a callback trait. The stream fits the existing supervisor better.
- **Q-P3-4 Modbus RTU in this phase.** *Recommend:* yes, with `socat` virtual ports in CI (PRD 4.3 says TCP + RTU).
  The serial crate may be MPL-2.0 (ADR). *Alternative:* TCP now, RTU in Phase 4. RTU in CI proves framing only, never RS-485 behaviour.
- **Q-P3-5 Order.** *Recommend:* Modbus, MQTT ingest, OPC UA, S7 as in section 9, because the first two need no new
  library decision. *Alternative:* OPC UA first, to find library problems early. The spike for OPC UA and S7 runs
  early either way (tasks 5 and 10 can overlap).
- **Q-P3-6 Config shape.** *Recommend:* `options` per connection (3.3) with a generated schema per connector, over
  one flat shared struct, so that a typo in one connector's option is a config error.
- **Q-P3-7 Defer rule.** *Recommend:* if a library spike fails for one connector, the gate may close with three
  connectors and an ADR that records the deferral, only with your explicit approval at that point.

## 11. Approval record
Approved by the maintainer on 2026-12-20 ("go ahead"). Q-P3-1..7 accepted as recommended. Q-P3-1 and Q-P3-2: no OPC UA or S7 connector code before the library ADR is accepted.
