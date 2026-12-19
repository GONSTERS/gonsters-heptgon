# ADR-0005: JSON UNS topic and payload contract, version 1

- **Status:** Proposed. Frozen at STOP GATE 1 once the Phase 1 pull request is approved.
- **Date:** 2026-12-19
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-J01..FR-J06, FR-D02, FR-D03, FR-D04, FR-C05, G4. Related: ADR-0006 (replay and retained state), ADR-0007 (sequence and epoch)

## Problem

UNS consumers are separate products written by other people. Once they subscribe to our topics
and parse our payloads, changing either breaks them. The contract therefore has to be decided
once, written down, schema-tested, and versioned. PRD section 5.3 fixes the outline
(`{enterprise}/{site}/.../{asset}/data/{point_path}`, separate `meta` and `event` branches,
retained metadata, status topics with LWT) but leaves open: the exact topic grammar, the
payload fields and encodings, how bad data is represented, what the status topics carry, and
how the contract is versioned. The JSON UNS is also independent of Sparkplug B (FR-S06): its
topics and payloads are not shared with the Sparkplug sink.

## Alternatives considered

| Question | Options | Choice |
|---|---|---|
| One message per point vs. one per asset | A per-asset batch message is fewer messages, but one point's change republishes everything, retained state mixes ages, and consumers cannot subscribe to one point | **One message per point** (as in the PRD topic pattern) |
| Where the contract version lives | In every data payload (bytes on each message); in the topic (breaks every subscription on upgrade); in meta and status only | **Meta and node status**; data payloads stay small |
| Timestamps | Unix epoch numbers (compact, but unreadable and ambiguous in unit); RFC 3339 strings | **RFC 3339 UTC strings**, millisecond precision |
| Status and gateway topics | Under each asset; or a reserved branch per site | **Reserved `_heptgon` branch per site** (decision Q-P1-3) |
| Free-text errors in status payloads | Useful for operators, but can leak hostnames, paths or credentials | **Error codes only**; details go to logs |

## Decision

### 1. Topic grammar

```
{enterprise}/{site}[/{area}][/{line}][/{cell}]/{asset}/data/{point_path}      data      (retained)
{enterprise}/{site}[/{area}][/{line}][/{cell}]/{asset}/meta/{point_path}      metadata  (retained)
{enterprise}/{site}[/{area}][/{line}][/{cell}]/{asset}/event/{event_type}     event     (not retained)
{enterprise}/{site}/_heptgon/{node_id}/status                                 node status (retained, LWT)
{enterprise}/{site}/_heptgon/{node_id}/connections/{connection_id}/status     connection status (retained)
```

- `enterprise` and `site` come from the node configuration. The optional levels `area`, `line`
  and `cell` are used only if the node declares them, in the fixed order enterprise, site, area,
  line, cell, asset (C4, FR-D04). The levels in use are declared once in the config (for
  example `hierarchy: [area, line, cell, asset]`), and an asset path with a different number of
  segments is a config error. Levels are never guessed from the path.
- `point_path` has 1 to 8 segments separated by `/` (for example `spindle/speed`).
- **Segment rule** (hierarchy levels, `node_id`, `connection_id`, point path segments): matches
  `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`. This excludes `/`, `+`, `#`, spaces, control characters,
  empty segments and any leading `_` or `$`. Case is significant.
- **Reserved names:** segments starting with `_` are reserved for Heptgon (`_heptgon`).
  The hierarchy levels may not be named `data`, `meta` or `event`.
- Total topic length is at most 512 bytes. Anything that violates these rules is a config
  validation error (`heptgonctl validate`), never a runtime surprise.
- One node is the only writer under an asset subtree. Two nodes publishing the same asset
  is a configuration error that Heptgon cannot detect on its own.

### 2. Data payload (`data` topics)

```json
{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","tsrc":"source","ets":"2026-12-12T08:10:01.140Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}
```

| Key | Type | Required | Meaning |
|---|---|---|---|
| `v` | value or `null` | yes | The value, encoded as in 4. `null` when quality is `bad`. |
| `q` | `"good"` \| `"uncertain"` \| `"bad"` | yes | Quality (FR-D02). |
| `qr` | string | when `q` is not `good`; absent when `good` | Quality reason: `comm_failure`, `timeout`, `stale`, `config_error`, `type_mismatch`, `source_reported`, `non_finite`, `simulated_fault`, `unknown`. |
| `ts` | RFC 3339 UTC, ms | yes | The sample time: the source time if the source supplied one, otherwise the edge time. |
| `tsrc` | `"source"` \| `"edge"` | yes | Which of the two `ts` is (C8, FR-D03). |
| `ets` | RFC 3339 UTC, ms | yes | Edge receipt time. Equals `ts` when `tsrc` is `edge`. |
| `seq` | integer, at least 1 | yes | Per-point sequence number (ADR-0007). |
| `ep` | 16 lowercase hex digits | yes | Daemon epoch the sample was created in (ADR-0007). |
| `replay` | boolean | yes | `true` for historical delivery (ADR-0006). Always `false` in Phase 1. |

Rules:
- A `bad` sample never carries a value: `v` is `null`. An `uncertain` sample may carry the last
  known value. A source disconnect produces `q:"bad"`, `qr:"comm_failure"` once per point, and
  a stale value is never published as `good` (FR-C05).
- The payload is UTF-8 JSON, compact (no insignificant whitespace), one object. Unknown keys must be ignored by consumers; this lets v1 add optional keys
  without a new version (see 7).
- On MQTT 5 the publish sets payload format indicator 1 and content type `application/json`.
  MQTT 3.1.1 has no equivalent.
- Timestamps are truncated, not rounded, to milliseconds. Sub-millisecond source precision
  (for example OPC UA 100 ns) is lost in v1. This is a documented lossy mapping.

### 3. Metadata payload (`meta` topics)

Retained. Published for every configured point at start-up, on every reconnect to the broker,
and when the point's configuration changes.

```json
{"contract":"uns-json/1","node":"heptgon-edge-01","name":"spindle/speed","type":"float64","unit":"rpm","description":"Spindle speed","range":{"min":0,"max":24000}}
```

- Required: `contract`, `node`, `name` (the point path), `type`.
- Optional: `unit`, `description`, `range` (`min` and `max`, either may be absent), `items` (the
  element type when `type` is `array`), and `source` (`{"connector":"opcua","address":"..."}`).
- `source` is **off by default** because device addresses can reveal plant internals. A sink
  option enables it per sink. When it is on, secrets are never part of it.
- `type` is one of `bool`, `int8`..`int64`, `uint8`..`uint64`, `float32`, `float64`, `string`,
  `bytes`, `datetime`, `json`, `array`.

### 4. Value encoding in `v`

| Canonical type | JSON | Notes |
|---|---|---|
| `bool` | `true` / `false` | |
| integers | number | `int64` and `uint64` are written in full. JavaScript consumers lose precision above 2^53; documented in the consumer guide. |
| `float32`, `float64` | number | Always written with a decimal point or exponent (`12000.0`), using the shortest text that round-trips **at the source width** (a `float32` 0.1 is `0.1`, not `0.10000000149011612`). `-0.0` is kept. |
| non-finite floats | string `"NaN"`, `"Infinity"`, `"-Infinity"` | JSON has no such numbers. The point also gets `q:"uncertain"`, `qr:"non_finite"`, so a consumer that ignores `q` still sees a string where it expected a number. |
| `string` | string | |
| `bytes` | string, standard base64 with padding | |
| `datetime` | RFC 3339 UTC string, ms | |
| `json` | any JSON value, embedded | |
| `array` | JSON array of the above | |

`type` in the meta payload is the authority for how to read `v`.

### 5. Status and events

**Node status** (`.../_heptgon/{node_id}/status`, retained, QoS 1):

```json
{"online":true,"node":"heptgon-edge-01","version":"0.1.0","contract":"uns-json/1","ep":"9f3c2a1b4d5e6f70","started":"2026-12-12T08:00:00.000Z","ts":"2026-12-12T08:10:00.000Z","heartbeat_s":30}
```

- Republished every `heartbeat_s` (default 30 s). A consumer should treat the node as down if
  `online` is false **or** `ts` is older than 3 x `heartbeat_s`.
- **Last Will:** registered at connect with the same topic, retained, QoS 1 and this payload:
  `{"online":false,"node":"heptgon-edge-01","ep":"9f3c2a1b4d5e6f70","reason":"connection_lost"}`.
  A will payload is fixed when the connection is made, so it carries **no `ts`** (it would show
  the connect time, which is misleading). Consumers must not require `ts` when `online` is false.
- **Graceful shutdown** publishes `{"online":false,...,"ts":"...","reason":"shutdown"}`, then
  disconnects cleanly (so the will is not sent).

**Connection status** (`.../connections/{connection_id}/status`, retained):

```json
{"connection":"cnc01","state":"online","since":"2026-12-12T08:00:05.000Z","ts":"2026-12-12T08:00:05.000Z","error_code":null}
```

- `state` is one of `disconnected`, `connecting`, `online`, `degraded`, `retrying`, `stopped`
  (FR-C02). `error_code` is `null` or one of `connect_failed`, `timeout`, `protocol`, `auth`,
  `config`, `unknown`. No free text, so hostnames, paths and credentials cannot leak.
- Published on every state change.

**Events** (`.../{asset}/event/{event_type}`, not retained, QoS 1). Version 1 defines one
event type, `connection_state`, published to the asset the connection is mapped to:
`{"type":"connection_state","connection":"cnc01","from":"online","to":"retrying","ts":"...","error_code":"timeout"}`.

### 6. Publication behaviour

- **QoS** is configurable per sink, 0 or 1, default 1, for all branches. **Retain:** `data`
  yes (configurable, default on), `meta` yes, node and connection status yes, `event` no.
- **Order on every (re)connect to the broker:** node status, connection statuses, meta for all
  points, then the latest sample of each point as retained state. The broker may have lost
  its retained messages, so all of it is republished. This needs a small in-memory
  "latest sample per point" cache in the sink, which ADR-0006 also uses.
- **Session:** clean session (3.1.1) or clean start (5). Client id `heptgon-{node_id}`, so a
  second process with the same node id evicts the first and cannot silently double-publish.
- **No store-and-forward in Phase 1.** If the broker is unreachable, the bounded channel to the
  sink fills and connectors pause reading. Samples are not buffered or replayed, and
  `replay` is always `false`. Durable buffering arrives in Phase 2 (ADR-0006).
- **Not covered:** removing a point from the config does not remove its retained `data` and
  `meta` messages from the broker. This is a known limitation of v1; a cleanup command is a
  later feature.

### 7. Versioning and compatibility

- The contract is identified by `contract: "uns-json/1"`, announced in `meta` and in the node
  status. JSON Schemas live in `schemas/json-uns/v1/`: `data`, `meta`, `event`,
  `node-status` and `connection-status`, each with a stable `$id`.
- Within `uns-json/1`, only **optional keys can be added**. Consumers must ignore unknown keys.
  Removing or renaming a key, changing a type or meaning, or changing the topic grammar
  requires `uns-json/2`.
- A node publishes one contract version at a time. Moving to `/2` is a config switch,
  announced in the node status; the topic tree itself is unchanged.
- Every payload Heptgon emits is validated against these schemas in contract tests.

## Trade-offs and consequences

- **Message volume:** one retained `data` and one retained `meta` message per point. A node with
  20,000 points holds 40,000 retained messages on the broker. This is normal for a UNS but
  has to be sized.
- **Small payloads** (a typical data message is 156 bytes), because the contract version and units live in `meta`.
  A consumer that wants the unit has to read `meta` first, which is why `meta` is published
  before `data`.
- **Stale retained topics** remain after a point is removed (see 6).
- **Millisecond truncation** loses source precision finer than 1 ms.
- **Strict names** reject some existing tag naming schemes (spaces, leading underscores, long
  names). Operators have to map them to valid point paths, which also keeps topics safe.
- Changing any of this after consumers exist costs a new contract version.

## Compatibility and licensing impact

- Independent of Sparkplug B: no topic or payload is shared (FR-S06).
- Config schema: adds `hierarchy`, sink options for `qos`, `retain`, `heartbeat_s` and
  `include_source_mapping`.
- No new dependencies. JSON encoding is done with `serde_json`; base64 with the `base64` crate.

## Evidence

To be produced in Phase 1 and recorded in the STOP GATE 1 report: the five JSON Schemas,
contract tests that validate every encoded payload type (golden files per value type, bad quality,
non-finite numbers, bytes, arrays, LWT and shutdown status), property tests that no generated
topic contains `+`, `#`, an empty level or a reserved name, and an end-to-end capture from
`mosquitto_sub` over MQTT 3.1.1 and 5, plain and TLS.
