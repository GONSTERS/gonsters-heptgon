# JSON UNS consumer guide (contract `uns-json/1`)

Normative text: [ADR-0005](adr/0005-json-uns-contract-v1.md) and
[ADR-0006](adr/0006-replay-and-retained-state.md). JSON Schemas:
[`schemas/json-uns/v1/`](../schemas/json-uns/v1/). This page is the short version for
people writing a consumer.

## Topics

```
{ent}/{site}[/{area}][/{line}][/{cell}]/{asset}/data/{point_path}    retained
{ent}/{site}[/...]/{asset}/meta/{point_path}                         retained
{ent}/{site}[/...]/{asset}/event/{event_type}                        not retained
{ent}/{site}/_heptgon/{node_id}/status                               retained, Last Will
{ent}/{site}/_heptgon/{node_id}/connections/{connection_id}/status   retained
```

Subscribe to `{ent}/{site}/+/+/+/data/#` style filters for the levels you use, or to
`{ent}/#` for everything. Topics starting with `_` are Heptgon's own.

## Data payload

```json
{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","tsrc":"source","ets":"2026-12-12T08:10:01.140Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}
```

- Check `q` before using `v`. `bad` means `v` is `null`. `uncertain` may carry a last value.
  `qr` gives the reason when `q` is not `good`.
- NaN and infinities arrive as the strings `"NaN"`, `"Infinity"`, `"-Infinity"` with
  `q:"uncertain"`.
- `int64` and `uint64` are exact in JSON text. JavaScript numbers lose precision above 2^53,
  so parse them as BigInt or from the raw text.
- `ts` is the sample time, `tsrc` says whether the source or the edge produced it, `ets` is
  the edge receipt time. All are UTC with millisecond precision, truncated.
- Ignore unknown keys. v1 may add optional keys.

## Ordering, duplicates and gaps

- `seq` starts at 1 for each point and rises by 1. `ep` is a random id that changes on every
  daemon start. A new `ep` restarts `seq`. Order by `(ep, seq)` only within one `ep`.
- **After a broker reconnect the sink republishes the latest sample of every point as
  retained state. That message repeats the same `ep` and `seq` as one already sent.**
  Deduplicate on `(topic, ep, seq)`. A gap in `seq` within one `ep` means samples were lost
  before delivery: the sink's queue overflowed or was damaged (the daemon counts that, see
  [operations.md](operations.md)).
- `replay:true` marks historical delivery: a sample that was created while the broker link was
  down, or that was queued by an earlier `ep` and delivered after a restart. Replayed samples are
  never retained and never overwrite newer retained state. They carry their original `ts` and
  `ets`, and arrive in per-point order, before the live samples that came later.
  After a backlog the newest replayed value of each point is published once more as retained
  state, unless a live sample did that already.
- Delivery is **at least once**. After a link loss or a crash, a few samples that the broker
  may already have are sent again, as replay. Deduplicate on `(topic, ep, seq)`.
- A consumer that only wants the present can ignore messages with `replay:true`. A consumer
  that builds history needs them.

## Metadata

Retained at `.../meta/{point_path}`, republished on every (re)connect:

```json
{"contract":"uns-json/1","node":"edge-01","name":"spindle/speed","type":"float64","unit":"rpm"}
```

`type` tells you how to read `v`. `meta` is published before the first `data` message.

## Is the node alive?

Read `{ent}/{site}/_heptgon/{node_id}/status`:

- `online:false` means down. `reason:"shutdown"` is a clean stop (has `ts`).
  `reason:"connection_lost"` is the broker's Last Will (has no `ts`).
- `online:true` but `ts` older than 3 x `heartbeat_s` means treat as down.
- `config` holds hashes of the parts of the config that a standby has to share with its active
  gateway, and `standby_of` names that gateway ([operations.md](operations.md#active-and-standby)).
- Per-connection state is under `.../connections/{id}/status`: `state` is one of
  `disconnected`, `connecting`, `online`, `degraded`, `retrying`, `stopped`, and
  `error_code` is a code, never free text. The sink also publishes a `connection_state`
  event under the asset on every change.

## Alarms and events

A connection that is told to (today OPC UA with an [`alarms` block](connectors/opcua.md#alarms-and-events))
publishes each event of its server on `{asset}/event/alarm`, `qos` as configured, never retained
([schema](../schemas/json-uns/v1/alarm-event.schema.json)):

```json
{"type":"alarm","connection":"cnc01","id":"ab01","source":"Press1","condition":"OilTemp","message":"Oil hot","severity":600,"active":true,"acked":false,"ts":"2025-12-12T08:00:00.125Z","ets":"2025-12-12T08:00:01.125Z","replay":false}
```

`severity` runs from 1 to 1000 (higher is worse). `condition`, `active`, `acked` and `ts` are `null`
when the server does not say. Alarms are buffered like samples: after a broker outage they arrive
late with `replay:true`. A consumer must not treat this as the list of active alarms: an alarm that
was active before Heptgon connected is only reported when it changes. The Sparkplug sink does not
carry alarms.

## Versioning

The topic layout and the required fields of `uns-json/1` are frozen once Phase 1 is
approved. Additive optional keys do not change the version. Anything else becomes
`uns-json/2`, announced in `meta` and node status (`contract`).
