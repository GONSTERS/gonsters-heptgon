# ADR-0014: Sparkplug B lifecycle, delivery and mapping

- **Status:** Accepted 2026-12-20 (Phase 2.5 plan approved; Q-P25-1, Q-P25-4, Q-P25-5, Q-P25-6).
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-S01..FR-S07, FR-R01..FR-R03. Related: ADR-0006, ADR-0007, ADR-0010, ADR-0011

## Problem

Sparkplug B 3.0 is a session protocol with numbered messages, birth and death certificates and
metric aliases. Our queue is a FIFO of samples that must survive outages and restarts, and removes a
record after an acknowledgement. The two have to be reconciled, and every lossy mapping has to be written down (FR-S04).

## Decision

### Identity
- Topic: `spBv1.0/{group_id}/{type}/{edge_node_id}[/{device_id}]`.
- `group_id` default `{enterprise}-{site}`, `edge_node_id` default the node id. Both must be
  valid MQTT topic segments without `+`, `#`, `/`.
- One device per mapped asset. `device_id` is the asset path with `/` replaced by `.`. Config
  validation rejects two assets whose `device_id` is equal (`a.b/c` and `a/b.c`).
- Metric name is the point path. Metric names are unique per device.

### Session (one per MQTT connection)
1. Connect with clean session, the Will set to **NDEATH** (QoS 1, not retained) carrying one
   metric `bdSeq` (Int64, see the amendments) with the value for this connection.
2. After CONNACK: subscribe to `NCMD` of the node (QoS 1), and to `spBv1.0/STATE/{host}` if a
   primary host is configured.
3. If a primary host is configured, wait for its STATE to be online (see below).
4. Publish **NBIRTH**: `seq` 0, metrics `bdSeq` (same value as the will), `Node Control/Rebirth`
   (Boolean false). Then a **DBIRTH** for every device, with every metric of the device, its alias,
   datatype, its latest known value, quality and properties. `seq` goes up by one for each message.
5. Only then data: **NDATA** (node metrics, if any) and **DDATA** (device metrics), alias only, no names.
- `bdSeq` increases by one on every new MQTT connection (starting at a random value, kept in
  memory: a restart picks a new random start). It does not change on a rebirth on the same connection.
- `seq` is 0..255 and wraps from 255 to 0. NBIRTH has 0. NDEATH has no `seq`.
- Aliases are assigned per device in birth order, starting at 1, and are valid for the session.
- A clean shutdown sends NDEATH itself (same `bdSeq`) before the DISCONNECT, so a host is not
  left waiting for the will.

### Rebirth
- The node accepts one command: `NCMD` with the metric `Node Control/Rebirth` = true. It answers
  with NBIRTH (same `bdSeq`, `seq` restarts at 0) and every DBIRTH. At most one rebirth every
  `rebirth_min_interval_s` (default 5); extra requests are counted and ignored.
- Any other metric in an NCMD, and every DCMD, is ignored, counted and logged without values
  (FR-S07). No code path hands a command to a connector.

### Devices and reload
- A connection that stops sends **DDEATH** for its devices. When it runs again it sends DBIRTH.
  A hot reload that adds points to an asset, removes points, or adds or removes an asset sends
  DDEATH and DBIRTH for that device only (aliases of other devices stay). The node is not reborn.
- While a connection is `bad` (source down), its metrics are sent with quality bad and `is_null`, as
  the JSON sink sends bad samples. The device stays born.

### Delivery and the queue
- The sink has its own `heptgon-buffer` queue. A record holds the **canonical sample**
  (point, value, quality, reason, source and edge time, `seq` and `ep` of ADR-0007), not protobuf,
  because Sparkplug `seq` and aliases exist only inside a session.
- Delivery reads from the head. After the births the backlog is sent as DDATA with
  `is_historical = true` and the original timestamps, in queue order, with the replay rate limit.
  Records that were created while the session was up are not historical.
  A DBIRTH always carries the newest known value, never a historical one.
- **QoS (Q-P25-1).** The specification fixes QoS 0 for birth, data and death messages.
  Config `qos` defaults to **1** so that a record leaves the queue only after the broker
  acknowledged it, which keeps FR-R02. This deviates from the specification. `qos: 0` follows
  it: the record leaves the queue when the client wrote it, and an outage can lose what was in flight. The
  Will is QoS 1 in both cases. Hosts that cannot take QoS 1 from an edge node need `qos: 0`.
- At least once: after a reconnect the unacknowledged records are sent again inside the new
  session, after the births. The same sample can therefore reach the broker twice (once in the old
  session, once as historical). `Metric.timestamp` plus the metric name identify it.
- Nothing is retained.

### Primary host (FR-S05)
Optional `primary_host_id`. The sink subscribes to `spBv1.0/STATE/{id}`. The 3.0 payload is JSON
`{"online": true|false, "timestamp": ms}`; the older strings `ONLINE` and `OFFLINE` are accepted. With a host configured, the sink publishes no birth
until the host is online. If the host goes offline during a session, the sink sends NDEATH,
disconnects, and starts a new session (new `bdSeq`) when the host is online again. Data waits in the queue.
One host id, no failover between hosts or brokers.

### Mapping (FR-S04)
| Canonical | Sparkplug | Encoding |
|---|---|---|
| bool | Boolean | `boolean_value` |
| i8, i16, i32 | Int8, Int16, Int32 | `int_value`, two's complement of the width |
| i64 | Int64 | `long_value`, two's complement |
| u8, u16, u32 | UInt8, UInt16, UInt32 | `int_value` |
| u64 | UInt64 | `long_value` |
| f32, f64 | Float, Double | `float_value`, `double_value` (NaN and infinity are sent, quality uncertain) |
| string | String | `string_value` |
| datetime | DateTime | `long_value`, milliseconds since epoch; finer precision is lost |
| bytes | Bytes | `bytes_value` |
| arrays of bool, ints, floats, strings, datetimes | the matching `...Array` type | `bytes_value`, little endian packed (strings are zero terminated, bools bit packed after a 4 byte count) |
| JSON | String | serialised text; consumers lose the structure |

- `Metric.timestamp`: source time if present, else edge time (as `ts` in ADR-0005).
- Quality is the metric property `Quality` (Int32): good 192, uncertain 64, bad 0 (the OPC UA
  status code classes that Sparkplug hosts expect). A bad sample has `is_null = true` and no value.
  The quality reason is a metric property `QualityReason` (String), only when quality is not good.
- Unit is the property `engUnit`, description the property `Documentation`, range the
  properties `engLow` and `engHigh`, all only in DBIRTH.
- No templates, no datasets, no metadata blocks, no file or UUID types.
- `ep` and `seq` of ADR-0007 are not part of a Sparkplug payload. The Sparkplug `seq` is a different counter.

## Trade-offs and consequences

- Default QoS 1 deviates from the specification to keep at-least-once delivery. The deviation is
  in the docs, in the config reference and in the sink's startup log line.
- A long outage means a long historical replay after the births. The births carry the newest
  value, so a host sees the present first and the history after.
- A rebirth flood is limited, so a misbehaving host cannot make the node busy.
- No retained messages: a late subscriber sees nothing until the next birth. That is how
  Sparkplug works; hosts ask for a rebirth.

## Compatibility and licensing impact

New config sink type `mqtt-sparkplug` (additive). No change to JSON UNS. No on-disk format change:
the queue stores opaque records, the Sparkplug sink has its own record format (version byte).

## Amendments from the implementation (2026-12-20)

The plan was approved first; building it showed these corrections. They replace the text above where they differ.

- **`bdSeq` is Int64 and is 0 to 255.** It wraps from 255 to 0, as the specification says. The first value
  after a start of the daemon is random, so a restart does **not** give a higher number than before.
  A host pairs NDEATH and NBIRTH by the number, not by order.
- **Records made before the first connection of a run are live**, like in the JSON sink. Records made
  while disconnected after a connection existed, and records of an earlier epoch, are historical.
- **DDEATH waits for the queue.** A stop or a removal of a device is carried out after the records queued
  for it have been handed to the client, so no data of a device follows its DDEATH. A reload that gives
  the device a new definition cancels a waiting DDEATH, and a returning connection cancels it too.
- **A device with several connections dies only when all of them stopped.**
- **The quality reason is not sent.** There is no `QualityReason` property; Sparkplug has no place for it.
  The `Quality` property carries good, uncertain or bad.
- **Metric names in `/metrics` are `heptgon_sparkplug_*`** (births, rebirth requests by result, ignored
  commands, unmapped samples, `bdseq`, `host_state`, `awaiting_host`), not the `sparkplug_*` names of the plan.
- **Limits that stay:** one primary host, no failover, no templates or datasets, only the rebirth command
  is carried out, nothing is retained.

## Evidence

Independent decoder and host simulator tests (`crates/heptgond/tests/sparkplug.rs`,
`testenv/sparkplug/run-e2e.sh`), lifecycle tests with a scripted broker
(`crates/heptgon-sink-sparkplug/tests/`), chaos tests (`crates/heptgond/tests/chaos_sparkplug.rs`).
