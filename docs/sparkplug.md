# Sparkplug B consumer guide

For people who build a Sparkplug host, a SCADA or a data pipeline on what Heptgon publishes with the
`mqtt-sparkplug` sink (FR-S01 to FR-S07). The JSON UNS format has its own guide, `docs/json-uns.md`.
Decisions and reasons: ADR-0013 and ADR-0014.

Tested with simulators, Mosquitto, and an independent decoder built from the official Eclipse Tahu
definition. That is a subset of the Sparkplug B v3.0 rules (`testenv/sparkplug/README.md`). It is not
the Sparkplug TCK, it was not tried with a vendor host, and it says nothing about real PLCs.

## What you get

One MQTT connection per sink is one Sparkplug **edge node**. Every asset that has points is one
**device**. Every point is one **metric** of its device.

```
spBv1.0/{group_id}/{type}/{edge_node_id}[/{device_id}]
```

| Part | Value |
|---|---|
| `group_id` | config `group_id`, default `{enterprise}-{site}` |
| `edge_node_id` | config `edge_node_id`, default the node id |
| `device_id` | the asset path with `/` replaced by `.`, for example `line1/press01` gives `line1.press01` |
| metric name | the point path, for example `spindle/speed` |

Messages the node publishes: `NBIRTH`, `DBIRTH`, `DDATA`, `DDEATH`, `NDEATH`. It never publishes
`NDATA` (there are no node metrics besides the two in the NBIRTH). Nothing is retained.
It listens to `NCMD` (rebirth only), to `DCMD` (ignored), and to `spBv1.0/STATE/{host}` if a primary
host is configured.

## Session

1. **Connect**, clean session, with a Will: `NDEATH`, QoS 1, not retained, one metric `bdSeq`.
2. **Subscribe** to the node's `NCMD`, to `DCMD` of its devices, and to the primary host's `STATE`.
3. **Wait for the primary host** if `primary_host_id` is set (below).
4. **NBIRTH**: `seq` 0, metrics `bdSeq` (Int64) and `Node Control/Rebirth` (Boolean, false).
5. **DBIRTH** for every device: every metric with name, alias, datatype, newest value and properties.
6. **DDATA**: alias only, no name. The backlog first (flagged historical), then live data.
7. On a clean stop: **NDEATH** (same `bdSeq`), then DISCONNECT. After a crash the broker publishes the Will.

Rules a host can rely on (all checked by the decoder in the tests):

- `seq` goes 0, 1, 2 ... 255, 0 across NBIRTH, DBIRTH, NDATA, DDATA and DDEATH of one session.
  NDEATH has no `seq`.
- `bdSeq` is 0 to 255 and wraps. The NDEATH Will and the NBIRTH of one connection carry the same
  number. Every new MQTT connection takes the next number. The first one after a start of the daemon is
  random, so **do not expect a restart to give a higher number**: match the NDEATH to the NBIRTH with
  the same `bdSeq`, as the specification says.
- A rebirth (below) keeps `bdSeq` and restarts `seq` at 0.
- Aliases are numbers per device, from 1, in the order of the DBIRTH. They are valid until the next
  birth of that device. Data messages carry the alias and the datatype, never the name.
- No DDATA is sent for a device before its DBIRTH, and no DBIRTH before the NBIRTH.

## Data types

| Heptgon type | Sparkplug datatype | Field | Note |
|---|---|---|---|
| `bool` | Boolean | `boolean_value` | |
| `int8`, `int16`, `int32` | Int8, Int16, Int32 | `int_value` | sign-extended to 32 bits |
| `int64` | Int64 | `long_value` | two's complement |
| `uint8`, `uint16`, `uint32` | UInt8, UInt16, UInt32 | `int_value` | |
| `uint64` | UInt64 | `long_value` | |
| `float32`, `float64` | Float, Double | `float_value`, `double_value` | NaN and infinity are sent as they are, with quality `uncertain` |
| `string` | String | `string_value` | |
| `json` | String | `string_value` | compact text: the structure is not typed any more |
| `datetime` | DateTime | `long_value` | milliseconds since the Unix epoch. **Finer precision is lost.** |
| `bytes` | Bytes | `bytes_value` | |
| `array<bool, ints, floats, string, datetime>` | the matching `...Array` type | `bytes_value` | packed little endian as in the specification |

**Not supported** (the sink counts such a sample as `unmapped` and drops it): templates, datasets,
metadata blocks and file and UUID types. Arrays of arrays or of JSON do not exist in Heptgon either.

## Timestamps, quality and properties

- `Metric.timestamp` is the time of the value: the source time if the connector gave one, else the time
  the edge read it, in milliseconds since the Unix epoch. `Payload.timestamp` is the time the message was made.
- Every metric in a data message has the property **`Quality`** (Int32): good `192`, uncertain `64`,
  bad `0` (OPC UA style status classes).
- A **bad** sample is sent with `is_null = true` and no value.
- The Heptgon **quality reason** (`reason` in the JSON UNS) is **not** sent: Sparkplug has no place for
  it. Use the JSON sink for diagnostics. This is a lossy mapping.
- The DBIRTH adds, when configured: `engUnit` (unit), `Documentation` (description), `engLow` and
  `engHigh` (range).
- The Heptgon `seq` and `ep` of the JSON UNS are **not** part of a Sparkplug payload. The Sparkplug
  `seq` is a different counter.

## History after an outage

The sink has its own durable queue (`docs/operations.md`). Records that wait in it after a reconnect
are sent as DDATA **after** the births, in order, with their original timestamps and
`is_historical = true`. Live data follows without the flag. A DBIRTH always carries the newest value, so
a host sees the present first and the history after. Replay is rate limited (`replay_max_msgs_per_s`).

Records of an earlier run of the daemon are history too. Records made before the first connection of a
run are live (the same rule as the JSON sink).

**Delivery is at least once.** After a reconnect, records that the broker did not acknowledge are sent
again inside the new session, so the same sample can arrive twice (once in the old session, once as
history). Match on metric name and `Metric.timestamp` if duplicates matter.

**QoS.** The specification fixes QoS 0 for births, data and death messages. Heptgon's default is **QoS 1**
(config `qos`), because the queue removes a record only after the broker acknowledged it. This is a
documented deviation. A host that cannot accept QoS 1 from an edge node needs `qos: 0`; then a record
leaves the queue when the client wrote it, and an outage can lose what was in flight. The Will is QoS 1
either way.

**Nothing is retained.** A subscriber that connects late sees nothing until the next birth. Ask for a
rebirth (below).

## Commands: read only

The southbound side is read only. There is no code path that writes to a machine.

- `NCMD` with the Boolean metric **`Node Control/Rebirth` = true** is the only command that is
  carried out: the node sends NBIRTH (same `bdSeq`, `seq` 0) and every DBIRTH again. At most one rebirth
  every `rebirth_min_interval_s` (default 5); more requests are counted and ignored. A request before
  the node has sent its births is ignored.
- Every other metric in an `NCMD`, every `DCMD` and every command that does not decode is **ignored,
  counted and logged by name** (never with the value). No answer is sent.

## Primary host

With `primary_host_id` set, the node subscribes to `spBv1.0/STATE/{id}` and sends no birth until the host
is online. The 3.0 payload is JSON `{"online": true, "timestamp": ms}`; the older strings `ONLINE` and
`OFFLINE` are accepted. If the host goes offline during a session, the node sends NDEATH, disconnects and
starts a new session (new `bdSeq`) when the host is online again. The data waits in the queue.
One host id only. There is no failover between hosts or brokers.

## Devices and reload

- A connection that stops sends DDEATH for its device, after the data already queued for it.
  When it runs again the device is born again.
- A reload that changes the points of an asset sends DDEATH and DBIRTH for **that device only**; the
  aliases of other devices stay. A new asset is born, a removed asset dies. The node is **not** reborn.
- A device with several connections dies only when all of them stopped.
- While a source is down its metrics are sent with quality bad and `is_null`. The device stays born.
- Config validation rejects two assets whose device id is equal (`a.b/c` and `a/b.c`), and two
  Sparkplug sinks with the same broker, group and node id.

## Limits

- One edge node per sink, one primary host, no templates, no datasets, no `NDATA`.
- Sparkplug payloads are not retained and not signed or encrypted beyond what TLS to the broker gives.
- Only the `Node Control/Rebirth` command does anything.
- Metric names are point paths, which can differ in form from names your host used before.
- Packet size: with MQTT 3.1.1 the client sends and accepts packets up to 1 MiB (about 25,000 metrics in one birth). A broker with a smaller limit refuses a larger birth and the sink shows the error in `last_error`. Before 1.0.0-rc.2 the limit was 10 KiB (about 250 metrics), which stopped larger births from being sent at all.

## Monitoring

`GET /v1/sinks/{id}` has a `sparkplug` object (`bd_seq`, `births`, `host_online`, `awaiting_host`,
`rebirths_accepted`, `rebirths_rate_limited`, `rebirths_not_ready`, `ignored_commands`, `unmapped`) next
to the queue. `heptgonctl sinks` prints it. In `/metrics`:

| Metric | Meaning |
|---|---|
| `heptgon_sparkplug_births_total` | NBIRTH messages sent (first birth and rebirths) |
| `heptgon_sparkplug_rebirth_requests_total{sink,result}` | `accepted`, `rate_limited`, `not_ready` |
| `heptgon_sparkplug_ignored_commands_total` | commands that were ignored |
| `heptgon_sparkplug_unmapped_total` | samples dropped because they have no Sparkplug mapping |
| `heptgon_sparkplug_bdseq` | `bdSeq` of the current connection |
| `heptgon_sparkplug_host_state` | 1 online, 0 offline; absent if no host is configured or none was seen |
| `heptgon_sparkplug_awaiting_host` | 1 while the node waits for the primary host |

## Check it yourself

```
docker compose -f testenv/compose/docker-compose.yml --profile tools run --rm sparkplug-tools \
    decode --host mosquitto --seconds 15
```

`decode` prints every message as one JSON line and checks the rules above; `host` also acts as primary
host and can send a rebirth or commands that the node must ignore. `testenv/sparkplug/run-e2e.sh` runs the
end-to-end tests and replays what the broker saw through the same decoder.
