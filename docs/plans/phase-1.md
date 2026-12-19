# Phase 1 Plan: Canonical core and JSON UNS MVP

**Status:** Approved 2026-12-19. Tasks 1..19 implemented. At STOP GATE 1, awaiting review of the pull request.
**Branch:** `phase-1/core-json-uns`
**Source of truth:** `docs/PRD.md` v0.4
**Exit (STOP GATE 1):** real MQTT messages captured from a running `heptgond`, test logs, the published JSON schemas and passing contract tests.

---

## 1. Goal

A minimal working path from the simulator to the MQTT broker:

```
sim connector -> canonical samples -> mapping (path, type, unit) -> bounded in-memory channel
  -> JSON UNS sink -> Mosquitto -> independent subscriber (mosquitto_sub) + schema check
```

Persistence, scaling, deadband, the poll scheduler, hot reload, the full REST API and
Sparkplug B are **not** in this phase (Phases 2 and 2.5).

## 2. Scope by crate

### 2.1 `heptgon-core` (FR-D01..D04)
- **`Value`:** bool, i8–i64, u8–u64, f32, f64, string, bytes, datetime (UTC), JSON, and arrays of scalars (FR-D01).
- **`DataType`:** declared type per point, with coercion rules from `Value` to the declared type. Failures are typed errors, not panics.
- **`Quality`:** `good | uncertain | bad`, plus `QualityReason` (`comm_failure`, `timeout`, `stale`, `config_error`, `type_mismatch`, `source_reported`, `non_finite`, `simulated_fault`, `unknown`).
- **`Sample`:**
  - fields: `point_id`, `value: Option<Value>`, `quality`, `quality_reason`, `source_ts: Option<UtcTime>`, `edge_ts`, `seq`, `epoch`, `source` (connection id and address); see FR-D02
  - a bad-quality sample never carries a fabricated good value (FR-C05)
- **Timestamps:** all UTC. `ts` is the source time when present, otherwise the edge time, and `tsrc` records which (FR-D03, C8).
- **Sequence:** `seq` is a per-point `u64` counter that starts at 1 in each daemon epoch and counts samples entering a sink queue. `ep` is a random 64-bit id generated at start-up from the OS random source (C7, ADR-0007).
- **Asset hierarchy:**
  - fixed level order enterprise/site/area/line/cell/asset
  - the node declares which optional levels it uses, e.g. `hierarchy: [area, line, cell, asset]` (C4)
  - segment rule (ADR-0005): `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`; no leading `_` or `$`; hierarchy levels may not be named `data`, `meta` or `event`; topic at most 512 bytes
  - the point path has 1 to 8 segments and may contain `/` (FR-D04)
- **Value-to-type coercion** lives here (the rules); applying it to samples happens in the pipeline (2.7).
- **`PointId`:** the stable full path, used in topics and as the key for `seq`.

### 2.2 `heptgon-config` (FR-M01, FR-M02)
- **YAML model:** `node`, `connections` (with `points`), `sinks`; Phase 1 supports `connector: sim` and `type: mqtt-json`.
- **Polling interval:** `interval_ms` per point, defaulting to the connection's `interval_ms` (as in the PRD example). The Phase 1 supervisor reads each point on its own interval, in simple per-point timers; batching and rate limits are Phase 2.
- **Parser (ADR-0008):** `serde-saphyr` with `deserialize` only, plus `serde_path_to_error`. Config files are limited to 1 MiB and one YAML document. Errors are assembled from the YAML path, line, column, snippet and the real underlying cause.
- **Unknown fields are errors** (`deny_unknown_fields`), so typos never pass silently.
- **Secrets:** `${env:NAME}` and `${file:/path}` resolve into `Secret<String>`, whose `Debug`/`Display` print `***`. File secrets are refused if the file is group- or world-readable.
- **Example config:** `examples/sim-demo.yaml` is validated by a test and used by the end-to-end test and the quick start.
- **JSON Schema:** generated with `schemars` and committed to `schemas/config/heptgon.schema.json`. A test fails if the committed file is stale.
- **Validation errors** name the file, line, column and YAML path (for example `connections[1].points[3].path`) and say what was expected. All errors are reported, not just the first.
- **Cross-checks:**
  - unique ids
  - asset segment count matches the declared levels
  - point paths are unique within an asset
  - sink ids are unique
  - write capability is rejected (C11)

### 2.3 `heptgon-connector-sdk` (FR-C01, FR-C02, FR-C05)
- **`Connector` trait:** `capabilities()`, `connect()`, `disconnect()`, `read(points)`, optional `browse()` and `subscribe()`, and `health()`. There is **no write method**.
- **`Capabilities`:** browse, read, subscribe, batch, supported data types, and a reserved `write` that is always false.
- **`ConnectorError`:** `Connect`, `Timeout`, `Protocol`, `Config`, `Unsupported`. Each is mapped to a `QualityReason`.
- **Connection states:** `disconnected → connecting → online ↔ degraded → retrying → stopped`. State changes are emitted on a channel.
- **Basic supervisor:** one Tokio task per connection, a fixed-interval read loop, reconnect with exponential backoff and jitter (simple version; the full scheduler is Phase 2). On disconnect, every point of that connection is emitted as `bad/comm_failure` once.
- **Conformance-suite skeleton:** reusable tests for state transitions, bad-on-failure, cancellation and timeout. The `sim` connector is its first user; real connectors join in Phase 3.

### 2.4 `heptgon-connector-sim` (FR-C06, PRD 4.3)
- **Signals:** `sine` (amplitude, period, offset), `ramp` (min, max, period), `counter` (step, wrap), `toggle` (period), `constant`, and `random` (seeded, so tests are deterministic).
- **Fault injection per connection:**
  - disconnect every N s for M s
  - read timeout
  - per-point forced bad/uncertain quality
  - non-finite float output
- **Clock:** source timestamps can be enabled or disabled per connection, to exercise `tsrc`.

### 2.5 `heptgon-sink-json` (FR-J01..J06)
- **MQTT client:** vendored, security-patched `rumqttc` (ADR-0004). Supports **both MQTT 3.1.1 and 5** behind one internal client trait (Q-P1-1), which the Sparkplug sink reuses in Phase 2.5. TLS (system roots or a custom CA), username/password, client id, QoS 0/1 (default 1), keep-alive, reconnect with backoff.
- **Topic contract (ADR-0005):**

| Branch | Topic | Retained | Content |
|---|---|---|---|
| data | `{ent}/{site}[/{area}][/{line}][/{cell}]/{asset}/data/{point_path}` | yes, live samples only (default on) | value payload |
| meta | `.../{asset}/meta/{point_path}` | yes | contract, node, name, type, unit, description, range, optional `source` (off by default) |
| event | `.../{asset}/event/{event_type}` | no | `connection_state` (the only v1 event) |
| node status | `{ent}/{site}/_heptgon/{node_id}/status` | yes (and set as the LWT) | `online`, `node`, `version`, `contract`, `ep`, `started`, `ts`, `heartbeat_s`; the LWT omits `ts` and carries `reason` |
| connection status | `{ent}/{site}/_heptgon/{node_id}/connections/{conn_id}/status` | yes | `state`, `since`, `ts`, `error_code` (a code, never free text) |

- **Data payload `v1`** (full contract in ADR-0005):
  `{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","tsrc":"source","ets":"2026-12-12T08:10:01.140Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}`
  - `qr` (quality reason) is required when `q` is not `good`, absent otherwise
  - `v` is `null` when `q` is `bad`
  - bytes are base64; non-finite floats are the strings `"NaN"`, `"Infinity"`, `"-Infinity"` with `q:"uncertain"`
  - floats keep a decimal point (`12000.0`) and use the shortest round-trip text at their own width
  - `u64`/`i64` are JSON numbers; the precision caveat for JavaScript consumers is documented
  - timestamps are truncated to milliseconds (lossy, documented)
- **Replay (C6, ADR-0006):**
  - replayed samples are always published **non-retained** with `"replay": true`
  - there's no buffer in Phase 1, so `replay` is always `false` here
  - the rule is tested now, at the encoder level
- **Status and freshness (FR-J06):**
  - the LWT publishes `{"online":false,"node":...,"ep":...,"reason":"connection_lost"}` retained on the node status topic. It has no `ts`, because a will is fixed at connect time (ADR-0005)
  - a graceful shutdown publishes `online:false` with `ts` and `reason:"shutdown"`
  - on every (re)connect: online status, then connection statuses, then meta, then the latest sample of every point as retained state. This needs a small per-point "latest sample" cache in the sink (also used by ADR-0006)
  - the node status is republished every `heartbeat_s` (default 30). A consumer treats the node as down if `ts` is older than 3 x `heartbeat_s`. This node-level heartbeat is in Phase 1; the per-point heartbeat (FR-D06) is Phase 2
- **JSON Schemas:** `schemas/json-uns/v1/{data,meta,event,node-status,connection-status}.schema.json`. Contract tests validate every encoded payload against them.

### 2.6 `heptgon-api` (minimal, FR-M04/FR-M05 subset; Q-P1-2)
- Axum, bound to `127.0.0.1:8080` by default. Binding to a non-loopback address is rejected in Phase 1, because TLS for the API arrives in Phase 2.
- **Endpoints:** only `GET /healthz` (no auth, liveness only) and `GET /v1/status` (token required).
- **Token:** a random token is written at start-up to a `0600` file. The path is `api.token_file` in the config; the default is `$STATE_DIRECTORY/api-token` when systemd sets it, otherwise `./heptgon-api-token` in the working directory. It's compared in constant time and never logged.
- Phase 2 extends this same crate (OpenAPI, more endpoints, readiness, metrics); nothing is thrown away.

### 2.7 `heptgond`
- Loads the config, validates it, starts the connector supervisors and the JSON sink.
- **Pipeline module (mapping):** turns raw connector reads into canonical samples: looks up the point's asset path, type, unit and metadata from the config, applies type coercion (rules from `heptgon-core`), assigns `seq` and `ep`, and hands the sample to the sink channel. Scaling, deadband and stale detection are added here in Phase 2.
- Connects them with **bounded** Tokio channels. Phase 1 overflow behaviour is backpressure to the connector; durable buffering arrives in Phase 2.
- Structured logs via `tracing` (JSON or pretty), with secrets redacted.
- Graceful shutdown on SIGTERM/SIGINT, publishing an explicit offline status before disconnecting.
- Exit codes: 0 for a clean stop, 2 for a config error, 1 for a runtime failure.

### 2.8 `heptgonctl` (FR-M01, FR-M04 subset)
- `heptgonctl validate <config.yaml>` works offline, prints every error, and exits non-zero on failure.
- `heptgonctl schema` prints the config JSON Schema.
- `heptgonctl status` calls `GET /v1/status` on the minimal localhost API (Q-P1-2) and prints daemon, connection and sink state. It exits non-zero if the daemon is unreachable or unhealthy.

## 3. Dependency choices (each passes `cargo deny`; licences checked at spike time)

| Need | Candidate(s) | Licence | Notes |
|---|---|---|---|
| MQTT client | **`rumqttc` 0.25, vendored and security-patched** (`third_party/rumqttc`) | Apache-2.0 | **Decided in ADR-0004 (2026-12-18).** Upstream 0.25.1 pulls `rustls-webpki` 0.102.8 (5 RustSec advisories) and the unmaintained `rustls-pemfile`; the patch fixes both. Default features are off, and the rustls provider (`ring` preferred) is chosen in Phase 1. A short comparison of maintained alternatives goes into the STOP GATE 1 report. `paho-mqtt` is excluded (C FFI, EPL-2.0). |
| YAML | `serde-saphyr` 3.x, `deserialize` feature only; `serde_path_to_error` for the YAML path | MIT OR Apache-2.0 | **Decided in ADR-0008 (2026-12-19).** `serde_yaml` is deprecated; `serde_yml` and the `unsafe-libyaml` forks have advisories. |
| JSON | `serde`, `serde_json` | MIT/Apache-2.0 | |
| Schema gen | `schemars` 1.x | MIT | |
| Schema validation (tests only) | `jsonschema` | MIT | dev-dependency |
| Time | `time` 0.3 (RFC 3339, UTC) | MIT/Apache-2.0 | `chrono` is the fallback |
| Errors | `thiserror` 2 | MIT/Apache-2.0 | |
| Logging | `tracing`, `tracing-subscriber` | MIT | |
| Management API | `axum` 0.8 | MIT | minimal in Phase 1 (Q-P1-2) |
| HTTP client for `heptgonctl status` | `ureq` (blocking, rustls) | MIT/Apache-2.0 | to be checked with `cargo audit` and `cargo deny` before adoption; fallback: `reqwest` |
| Base64 | `base64` | MIT/Apache-2.0 | `bytes` values |
| Constant-time compare | `subtle` | BSD-3-Clause | API token check |
| TLS | `rustls` with the `ring` provider (via the MQTT client), `rustls-native-certs` | Apache-2.0/MIT/ISC | No OpenSSL, no `aws-lc` C build (ADR-0004) |
| Randomness | `rand`, `getrandom` | MIT/Apache-2.0 | epoch id from the OS source (ADR-0007), jitter, seeded sim |
| Signals | `tokio` features `signal`, `time`, `sync`, `net` | MIT | graceful shutdown |
| Testing | `proptest`, `tokio` test utils | MIT/Apache-2.0 | |

## 4. ADRs in this phase
- **ADR-0004:** MQTT client library. **Accepted 2026-12-18:** vendored, security-patched `rumqttc`.
- **ADR-0005:** JSON UNS topic and payload contract v1. Written 2026-12-19, status Proposed; frozen at STOP GATE 1.
- **ADR-0006:** Replay vs retained state. Written 2026-12-19, status Proposed; queue behaviour is checked at STOP GATE 2.
- **ADR-0007:** Per-point sequence and daemon epoch. Written 2026-12-19, status Proposed.
- **ADR-0008:** YAML parser (`serde-saphyr`). Written 2026-12-19 after a spike, status Proposed.

## 5. Tests and acceptance (STOP GATE 1 evidence)
1. **Unit and property tests:**
   - hierarchy and topic validation (proptest: no generated topic ever contains `+`, `#` or empty levels)
   - type coercion and `Value` round-trips
   - `seq` monotonic per point
   - secret redaction (`Debug`/`Display` and error messages never contain the secret)
2. **Config:**
   - golden-file tests for good and bad configs, with exact error messages
   - the committed config schema must match the generated one
3. **Contract:** every payload type is encoded and validated against `schemas/json-uns/v1`. There are golden examples for each `Value` type, `null`/bad quality, NaN, bytes, arrays, the LWT (no `ts`) and the shutdown status. A model-broker property test checks that a replayed sample is never retained (ADR-0006).
4. **Conformance:** the `sim` connector passes the SDK conformance skeleton (state transitions, bad-on-disconnect, cancellation, timeout).
5. **End-to-end (CI; Mosquitto started by the workflow with `gen-certs.sh` and `docker compose`, because a service container starts before checkout and cannot see our config files):**
   - start `heptgond` with a sim config
   - an independent `mosquitto_sub` (C client, not our code) captures `#` for N seconds
   - assertions:
     - every message validates against its schema
     - data topics match the hierarchy
     - meta is retained and arrives before data
     - `seq` increases per point within one epoch
     - fault injection produces `q:"bad"` with `v:null` and never a stale good value
     - killing the daemon produces the LWT offline status
     - a graceful stop produces an explicit offline status
   - the run is repeated for each of the four combinations: MQTT 3.1.1 and 5, each on plain (11883) and TLS (18883)
6. **CI quality gate:**
   - `fmt`, `clippy -D warnings`, `test`, `deny` and `audit` pass on x86_64 and on aarch64 (QEMU)
   - coverage for `heptgon-core` and `heptgon-config` is **≥ 80 %** (NFR-07), enforced from this phase
7. **Gate artefacts:** a captured message log from a real run, the schema files, the contract test output, and the exact commands with their results.

## 6. Out of scope (later phases)
- Durable queue and replay: Phase 2
- Poll scheduler (batching, concurrency, rate limits), scaling, deadband, per-point heartbeat, stale detection: Phase 2
- OpenAPI, the remaining API endpoints, readiness, Prometheus metrics, TLS for the API, hot reload: Phase 2
- Sparkplug B: Phase 2.5
- Real protocol connectors: Phase 3

## 7. Risks

| Risk | Mitigation |
|---|---|
| `rumqttc` upstream is slow (fix PRs unmerged for months); we now carry a security patch | Vendored patch with an update procedure (`third_party/rumqttc/PATCHES.md`). The client sits behind an internal trait so it can be swapped. Upstream tests run in CI. Drop the patch when upstream releases. |
| YAML crate churn | Isolate parsing in `heptgon-config`; golden error-message tests catch regressions. |
| Retained-topic design is hard to change after consumers depend on it | Version the contract (`v1`) and freeze it with ADR-0005 at this gate. |
| E2E flakiness from timing | Deterministic seeded sim, explicit waits on messages instead of sleeps, generous CI timeouts. |
| QEMU slowness for aarch64 integration tests | Run E2E on x86_64 only. aarch64 runs unit, contract and conformance tests. |

## 8. Task list (one Conventional Commit each, roughly in order)

1. ✅ `docs: add phase-1 plan` (`24d4bae`)
2. ✅ `build: vendor security-patched rumqttc as MQTT client (ADR-0004)` (`394ac60`)
3. ✅ `docs(adr): ADR-0008 YAML parser (serde-saphyr)` (`48a212b`)
4. ✅ `docs(adr): ADR-0005 JSON UNS contract, ADR-0006 replay, ADR-0007 seq/epoch`

5. ✅ `feat(core): validated names, asset hierarchy, point ids and topics (FR-D04)` (`7685cb7`; done before the values because `Sample` needs `PointId`)
6. ✅ `feat(core): typed values, exact coercion, quality, UTC time, epoch/seq, canonical sample (FR-D01..D03, ADR-0007)`
7. ✅ `feat(config): YAML model, secrets and validation errors (FR-M01, FR-M02, ADR-0008)`
8. ✅ `feat(config): JSON Schema export, example config and heptgonctl validate/schema (FR-M01)`
9. ✅ `feat(sdk): connector trait, capabilities, states and supervisor (FR-C01, C02, C05)`
10. ✅ `feat(connector-sim): signals and fault injection (FR-C06)`
11. ✅ `feat(heptgond): pipeline module: mapping, coercion, seq/epoch assignment`
12. ✅ `feat(sink-json): MQTT client trait over rumqttc, 3.1.1 and 5, TLS with ring (FR-J01)`
13. ✅ `feat(sink-json): payload v1 encoder, JSON Schemas and contract tests (FR-J02..J05, ADR-0005, ADR-0006)`
14. ✅ `feat(sink-json): sink lifecycle: status, LWT, meta, latest-sample cache, reconnect (FR-J04..J06)`
15. ✅ `feat(heptgond): wire pipeline, logging and graceful shutdown`
16. ✅ `feat(api): minimal localhost API (/healthz, /v1/status) and heptgonctl status (FR-M04)`
17. ✅ `test: end-to-end sim -> heptgond -> Mosquitto -> mosquitto_sub, MQTT 3.1.1 and 5, plain and TLS`
18. ✅ `ci: Mosquitto via compose in the workflow, E2E job, coverage gate >= 80% for core and config`
19. ✅ `docs: JSON UNS contract guide, config reference, quick start; update CLAUDE.md`

Deviations from the plan, found while implementing:
- `heptgonctl status` speaks HTTP with `std` only (no `ureq`); the API is loopback and plain HTTP.
- The `Connector` trait has a capability flag for subscriptions but no `subscribe()` method yet, and no write method at all.
- Config `qos` is 0 or 1 only. The default client id is `heptgon-{node}-{sink}` (ADR-0005 text says `heptgon-{node_id}`), so two sinks on one node do not evict each other.
- Sink behaviour while the broker is down: the sink stops reading its input (backpressure to connectors). Phase 2 replaces this with the durable queue.
- The simulator gained a `sim:` config block (`seed`, `source_timestamps`, disconnect and read-timeout windows) and sinks and points gained `retain`, `heartbeat_s`, `include_source_mapping`, `description`, `range`.
- After every broker reconnect the latest sample per point is republished as retained state, so consumers see a repeated `(ep, seq)`. Documented in `docs/json-uns.md`.
- CI runs the broker and end-to-end tests on x86_64 only, with `HEPTGON_REQUIRE_BROKER=1`.

## 9. Decisions (2026-12-18)
- **Q-P1-1:** The JSON sink supports **both MQTT 3.1.1 and 5** in Phase 1, behind one internal client trait.
- **Q-P1-2:** `heptgonctl status` uses a **minimal localhost API** brought forward from Phase 2: `GET /healthz` and `GET /v1/status`, with a token from a `0600` file.
- **Q-P1-3:** Node and connection status topics live under **`{ent}/{site}/_heptgon/{node_id}/...`**.
- **Q-P1-4:** Every data payload carries **`ep`** (the daemon epoch) next to `seq`.

## 10. Repository note
`main` has **no branch protection**. GitHub refuses both branch protection and rulesets on
private repositories on the Free plan (HTTP 403, checked 2026-12-18). Until the plan is
upgraded or the repo goes public, the process rule stands: every change goes through a
PR with green CI before merge.
