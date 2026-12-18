# Phase 1 Plan: Canonical core and JSON UNS MVP

**Status:** Decisions Q-P1-1..4 recorded. Awaiting approval of the full plan; no Phase 1 code until approved.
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
- **Sequence:** `seq` is a per-point `u64` counter that restarts each daemon epoch. `epoch` is a random 64-bit id generated at start-up (C7, ADR-0007).
- **Asset hierarchy:**
  - fixed level order enterprise/site/area/line/cell/asset
  - the node declares which optional levels it uses (C4)
  - path segments are validated: non-empty, no `+ # /`, no leading `$`, no control characters, max length
  - the point path may contain `/` (FR-D04)
- **`PointId`:** the stable full path, used in topics and as the key for `seq`.

### 2.2 `heptgon-config` (FR-M01, FR-M02)
- **YAML model:** `node`, `connections` (with `points`), `sinks`; Phase 1 supports `connector: sim` and `type: mqtt-json`.
- **Unknown fields are errors** (`deny_unknown_fields`), so typos never pass silently.
- **Secrets:** `${env:NAME}` and `${file:/path}` resolve into `Secret<String>`, whose `Debug`/`Display` print `***`. File secrets are refused if the file is group- or world-readable.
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
- **MQTT client:** chosen by spike (ADR-0004). Supports **both MQTT 3.1.1 and 5** behind one internal client trait (Q-P1-1), which the Sparkplug sink reuses in Phase 2.5. TLS (system roots or a custom CA), username/password, client id, QoS 0/1 (default 1), keep-alive, reconnect with backoff.
- **Topic contract (ADR-0005):**

| Branch | Topic | Retained | Content |
|---|---|---|---|
| data | `{ent}/{site}[/{area}][/{line}][/{cell}]/{asset}/data/{point_path}` | yes, live only (configurable) | value payload |
| meta | `.../{asset}/meta/{point_path}` | yes | name, type, unit, description, range, optional source mapping (redactable), contract version |
| event | `.../{asset}/event/{event_type}` | no | connection state changes and similar events |
| node status | `{ent}/{site}/_heptgon/{node_id}/status` | yes (and set as the LWT) | `online`, `ts`, `version`, `epoch`, `heartbeat_s` |
| connection status | `{ent}/{site}/_heptgon/{node_id}/connections/{conn_id}/status` | yes | state, `since`, last error (redacted), `ts` |

- **Data payload `v1`:**
  `{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","tsrc":"source","ets":"2026-12-12T08:10:01.140Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}`
  - optional `qr` (quality reason) when `q` is not `good`
  - `v` is `null` when there is no trustworthy value
  - bytes are encoded as base64
  - non-finite floats are sent as the strings `"NaN"`, `"Infinity"` and `"-Infinity"`
  - `u64`/`i64` are always JSON numbers; the precision caveat for JavaScript consumers is documented
- **Replay (C6, ADR-0006):**
  - replayed samples are always published **non-retained** with `"replay": true`
  - there's no buffer in Phase 1, so `replay` is always `false` here
  - the rule is tested now, at the encoder level
- **Status and freshness (FR-J06):**
  - the LWT publishes `{"online":false,...}` retained on the node status topic
  - on connect: online status, then per-connection status, then meta, then data
  - `heartbeat_s` in the status payload tells consumers how stale is too stale
- **JSON Schemas:** `schemas/json-uns/v1/{data,meta,event,node-status,connection-status}.schema.json`. Contract tests validate every encoded payload against them.

### 2.6 `heptgon-api` (minimal, FR-M04/FR-M05 subset; Q-P1-2)
- Axum, bound to `127.0.0.1:8080` by default. Binding to a non-loopback address is rejected in Phase 1, because TLS for the API arrives in Phase 2.
- **Endpoints:** only `GET /healthz` (no auth, liveness only) and `GET /v1/status` (token required).
- **Token:** a random token is written at start-up to a `0600` file (default `$STATE_DIRECTORY/api-token`). It's compared in constant time and never logged.
- Phase 2 extends this same crate (OpenAPI, more endpoints, readiness, metrics); nothing is thrown away.

### 2.7 `heptgond`
- Loads the config, validates it, starts the connector supervisors and the JSON sink.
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
| YAML | `serde-saphyr` 3.x (active, pure Rust) | to verify | `serde_yaml` is **deprecated**; `serde_yml` has had soundness advisories. **ADR-0008.** |
| JSON | `serde`, `serde_json` | MIT/Apache-2.0 | |
| Schema gen | `schemars` 1.x | MIT | |
| Schema validation (tests only) | `jsonschema` | MIT | dev-dependency |
| Time | `time` 0.3 (RFC 3339, UTC) | MIT/Apache-2.0 | `chrono` is the fallback |
| Errors | `thiserror` 2 | MIT/Apache-2.0 | |
| Logging | `tracing`, `tracing-subscriber` | MIT | |
| Management API | `axum` 0.8 | MIT | minimal in Phase 1 (Q-P1-2) |
| Constant-time compare | `subtle` | BSD-3-Clause | API token check |
| TLS | `rustls` (via the MQTT client), `rustls-native-certs` | Apache-2.0/MIT/ISC | No OpenSSL dependency |
| Randomness | `rand` | MIT/Apache-2.0 | epoch id, jitter, seeded sim |
| Testing | `proptest`, `tokio` test utils | MIT/Apache-2.0 | |

## 4. ADRs in this phase
- **ADR-0004:** MQTT client library. **Accepted 2026-12-18:** vendored, security-patched `rumqttc`.
- **ADR-0005:** JSON UNS topic and payload contract v1 (the tables above, including `_heptgon` and number/NaN encoding).
- **ADR-0006:** Replay vs retained state (replay is never retained).
- **ADR-0007:** Per-point sequence and daemon epoch.
- **ADR-0008:** YAML parser.

## 5. Tests and acceptance (STOP GATE 1 evidence)
1. **Unit and property tests:**
   - hierarchy and topic validation (proptest: no generated topic ever contains `+`, `#` or empty levels)
   - type coercion and `Value` round-trips
   - `seq` monotonic per point
   - secret redaction (`Debug`/`Display` and error messages never contain the secret)
2. **Config:**
   - golden-file tests for good and bad configs, with exact error messages
   - the committed config schema must match the generated one
3. **Contract:** every payload type is encoded and validated against `schemas/json-uns/v1`. There are golden examples for each `Value` type, `null`/bad quality and NaN.
4. **Conformance:** the `sim` connector passes the SDK conformance skeleton (state transitions, bad-on-disconnect, cancellation, timeout).
5. **End-to-end (CI, Mosquitto service container):**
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
   - the same run over TLS (18883)
6. **CI quality gate:**
   - `fmt`, `clippy -D warnings`, `test`, `deny` and `audit` pass on x86_64 and on aarch64 (QEMU)
   - coverage for `heptgon-core` and `heptgon-config` is **≥ 80 %** (NFR-07), enforced from this phase
7. **Gate artefacts:** a captured message log from a real run, the schema files, the contract test output, and the exact commands with their results.

## 6. Out of scope (later phases)
- Durable queue and replay: Phase 2
- Poll scheduler, rate limits, scaling, deadband, heartbeat, stale detection: Phase 2
- Full REST API with token auth, Prometheus metrics, hot reload: Phase 2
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
1. `docs: add phase-1 plan`
2. `docs(adr): ADR-0008 YAML parser (spike results)` (ADR-0004 is already done: vendored, patched rumqttc)
3. `docs(adr): ADR-0005 JSON UNS contract, ADR-0006 replay, ADR-0007 seq/epoch`
4. `feat(core): canonical values, quality, timestamps, sample (FR-D01..D03)`
5. `feat(core): asset hierarchy, point ids and topic-safe validation (FR-D04)`
6. `feat(config): YAML model, secrets and validation errors (FR-M01, FR-M02)`
7. `feat(config): JSON Schema export and heptgonctl validate/schema (FR-M01)`
8. `feat(sdk): connector trait, capabilities, states and supervisor (FR-C01, C02, C05)`
9. `feat(connector-sim): signals and fault injection (FR-C06)`
10. `feat(sink-json): MQTT client, topics, payload v1, meta and status/LWT (FR-J01..J06)`
11. `feat(heptgond): wire pipeline, logging and graceful shutdown`
12. `feat(api): minimal localhost API (/healthz, /v1/status) and heptgonctl status (FR-M04)`
13. `test: end-to-end sim -> heptgond -> Mosquitto -> mosquitto_sub (plain + TLS)`
14. `ci: Mosquitto service and E2E job; enforce core/config coverage >= 80%`
15. `docs: JSON UNS contract v1, config reference, quick start; update CLAUDE.md`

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
