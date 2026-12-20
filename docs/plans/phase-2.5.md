# Phase 2.5 Plan: Sparkplug B sink

**Status:** Approved 2026-12-20, with the recommendations for Q-P25-1..6.
**Branch:** `phase-2.5/sparkplug`
**Source of truth:** `docs/PRD.md` v0.4 (FR-S01..S07, FR-R01..R03), Eclipse Sparkplug Specification v3.0, ADR-0006, ADR-0007, ADR-0009, ADR-0010
**Exit (STOP GATE 2.5):** real Sparkplug B messages captured from a running `heptgond` and decoded by an independent decoder, a host-application simulator test of birth, death, rebirth and outage, the encoding and lifecycle ADRs, the type-mapping document, test logs.

---

## 1. Goal

A second, fully separate northbound sink. Same samples, same queue engine, different wire format
and a very different connection lifecycle.

```
connector -> scheduler -> transform -> mapper -+-> [queue A] -> JSON UNS sink ----+
                                               |                                  +-> broker
                                               +-> [queue B] -> Sparkplug B sink -+
```

Both sinks may run at once (FR-S06). Neither knows the other. A problem in one never blocks the
other.

## 2. What is different from the JSON sink

These points shape the whole plan.

1. **Sparkplug has a session lifecycle.** A node announces itself (NBIRTH) with every metric it
   will ever send, each device (here: each asset) announces itself (DBIRTH), data follows
   (NDATA/DDATA), and a death certificate (NDEATH, as MQTT Last Will) tells the host when the
   node vanishes. After every reconnect the whole birth sequence runs again with a new `bdSeq`.
2. **Messages are numbered.** A one byte `seq` (0..255, wraps) numbers every message of a node
   session. A host that sees a gap asks for a rebirth.
3. **Metrics are named once and then sent by alias** (a number) to save bytes.
4. **QoS is 0 by specification** for all data and birth/death messages. The JSON sink removes a
   queue record when the broker acknowledges it (QoS 1). QoS 0 gives no acknowledgement. See Q-P25-1.
5. **No `replay` field and no retained data.** History is marked with `is_historical` on the
   metric. Nothing is retained.
6. **The host can command a rebirth** (`NCMD` with `Node Control/Rebirth`). That is the only command
   we accept (FR-S07).

## 3. Scope by crate

### 3.1 `heptgon-mqtt` (new, small): shared MQTT transport
The MQTT client wrapper now lives inside `heptgon-sink-json` (`client.rs`: TLS, MQTT 3.1.1 and 5,
reconnect, last will, publish tracking, events). Sparkplug needs exactly the same, plus
subscribe. Move it to a transport crate that knows nothing about topics or payloads. `heptgon-sink-json`
and `heptgon-sink-sparkplug` depend on it; neither depends on the other (ADR-0002, FR-S06).
Behaviour of the JSON sink must not change: its whole test suite passes before and after the move.
ADR-0013.

### 3.2 `heptgon-sink-sparkplug`
- **Payload encoding (FR-S01).** Hand-written `prost` message structs for `Payload`, `Metric`,
  `DataSet`, `Template` (needed only to decode in tests), `PropertySet`, `PropertyValue`, written from the
  field numbers in the specification. We do **not** vendor the Eclipse `.proto` file (EPL-2.0). See Q-P25-3.
- **Topics (FR-S02).** `spBv1.0/{group_id}/{NBIRTH|NDEATH|NDATA|NCMD|DBIRTH|DDEATH|DDATA|DCMD}/{edge_node_id}[/{device_id}]`.
  Group id default `{enterprise}-{site}`, edge node id default the node id, both configurable.
  Device id is the asset path with `/` replaced by `.` (a device id may not contain `/`, `+` or `#`),
  see Q-P25-4. One device per mapped asset.
- **Lifecycle (FR-S03).** A state machine per node session:
  `Offline -> Connecting -> Birthing -> Online -> Offline`. On connect: `bdSeq` increments, the will
  (NDEATH with that `bdSeq`) is registered with the CONNECT, NBIRTH is sent with `seq` 0 and the
  `bdSeq` metric, then DBIRTH for every device with all its current metrics and their aliases, then
  data. Rules checked by tests: `seq` runs 0..255 and wraps, every NDATA/DDATA of a session
  continues the sequence, `bdSeq` of NBIRTH equals `bdSeq` of the will, DBIRTH comes after NBIRTH,
  no data before the births are out.
- **Rebirth.** The sink subscribes to `NCMD` of its node. `Node Control/Rebirth = true` triggers a
  new NBIRTH and DBIRTHs (with the same `bdSeq` as the rule says for a rebirth on the same
  connection, new `seq` start). Rebirth requests are rate limited (one per 5 s) so a host cannot
  loop the node. Any other metric in an NCMD, and any DCMD, is ignored, logged without payload
  values and counted (FR-S07). There is no code path that forwards a command to a connector.
- **Device birth and death.** A connection that goes down for good (`stopped`) sends DDEATH for
  its assets, and DBIRTH again when it is back (the metrics keep their aliases inside one
  session). Hot reload adding or removing points or assets triggers DBIRTH/DDEATH for the affected
  device, never a full node rebirth (ADR-0011 `Update` input is reused).
- **Metric mapping (FR-S04).** One metric per point, name = point path, alias per device.
  The mapping table goes into `docs/sparkplug.md`, with every lossy case:

  | Canonical | Sparkplug datatype | Note |
  |---|---|---|
  | bool | Boolean | |
  | i8 i16 i32 i64 | Int8 Int16 Int32 Int64 | |
  | u8 u16 u32 u64 | UInt8 UInt16 UInt32 UInt64 | |
  | f32 f64 | Float Double | NaN and infinity allowed on the wire, quality `uncertain` |
  | string | String | |
  | datetime | DateTime | milliseconds since epoch, sub millisecond precision is lost |
  | bytes | Bytes | |
  | arrays of scalars | the Sparkplug array types | where the specification has one |
  | JSON | String | serialised, lossy for consumers that expect structure |

  Timestamps: `Metric.timestamp` is the source time when there is one, otherwise the edge time
  (same rule as `ts` in JSON, ADR-0005). Quality goes into the metric property `Quality` (the
  OPC UA style code Ignition and other hosts understand: 192 good, 64 uncertain, 0 bad). A bad
  sample has `is_null = true` and no value (FR-C05). Unit and description go into `engUnit` and
  `Documentation`, range into `engLow` and `engHigh`. All details in ADR-0014.
- **Queue and delivery.** The sink has its own queue (`heptgon-buffer`, unchanged). The queue
  stores the canonical sample record, **not encoded protobuf**, because `seq` and aliases belong to
  the connection session and exist only at delivery time. Delivery reads from the head, encodes,
  publishes. After a reconnect the order is: NBIRTH, DBIRTH with the *latest known* values (not
  historical), then the backlog as DDATA with `is_historical = true` and the original timestamps,
  then live data. Rate limit for replay as in the JSON sink. A record leaves the queue per Q-P25-1.
- **Primary Host (FR-S05, optional).** With `primary_host_id` set, the sink subscribes to
  `spBv1.0/STATE/{host_id}` and publishes nothing until the host is `ONLINE`. Data accumulates in
  the queue. If the host goes `OFFLINE`, the node sends NDEATH, disconnects, and starts the
  session again when the host is back (the specification's "wait for primary host" behaviour). The
  node does not claim to do host failover between several brokers.
- **Status and metrics.** Same shape as the JSON sink in `/v1/sinks` and `/metrics` (`sink_*`,
  `queue_*`) plus `heptgon_sparkplug_births_total`, `heptgon_sparkplug_rebirth_requests_total{sink,result}`,
  `heptgon_sparkplug_ignored_commands_total`, `heptgon_sparkplug_host_state` (as built; see ADR-0014 amendments).

### 3.3 `heptgon-config`
Sink `type: mqtt-sparkplug` with `url`, `username`, `password`, `ca_file`, `client_id`,
`mqtt_version` (as the JSON sink), `group_id`, `edge_node_id`, `primary_host_id`, `rebirth_min_interval_s`,
`qos` (see Q-P25-1), `queue` (same block, same required `overflow`). Unknown keys are errors. Schema
regenerated, `docs/config.md` extended, `examples/sim-both.yaml` runs both sinks.

### 3.4 `heptgond`
Starts a sink by type. Fan-out, reload, status and metrics treat both sink types the same way.
One shared `Update` for points and connections reaches whichever sinks run.

### 3.5 Test environment
- **Independent decoder.** A small Python program in `testenv/sparkplug/` that subscribes, decodes
  every payload with the official protobuf definition and checks the lifecycle rules (births before
  data, `seq`, `bdSeq`, aliases). It runs in the test container only and is never shipped. Because
  the `.proto` file is EPL-2.0, it stays inside `testenv/` with its licence header and gets an
  ADR (ADR-0013 section "test-only EPL-2.0 file"). See Q-P25-3.
- **Host simulator.** The same program can act as a primary host: publish `STATE`, send
  `NCMD Rebirth`, send a forbidden `NCMD`/`DCMD`, and go offline.

## 4. ADRs in this phase
- **ADR-0013:** Shared MQTT transport crate, and the source of the Sparkplug protobuf definitions.
- **ADR-0014:** Sparkplug lifecycle and mapping: birth order, `seq` and `bdSeq` rules, aliases,
  rebirth, DDEATH, historical data, quality properties, QoS and acknowledgement, primary host.
- ADR-0006 gets a short Sparkplug section: replay is `is_historical`, never retained.

## 5. Tests and acceptance (STOP GATE 2.5 evidence)
1. **Unit and property tests:** `seq` wraps correctly over any number of messages, alias tables are
   stable inside a session and rebuilt on rebirth, `bdSeq` equals between will and birth, mapping of
   every canonical type, quality and null handling, protobuf round trip against the independent decoder.
2. **Lifecycle tests with a scripted broker** (as the JSON sink's `lifecycle.rs`): connect order,
   reconnect makes a new `bdSeq` and a full birth, rebirth request, rebirth flood is limited,
   forbidden commands are ignored, primary host offline and online.
3. **Independent decoder and host simulator against Mosquitto** (`HEPTGON_REQUIRE_BROKER=1`):
   the decoder passes on a normal run, on a broker outage, on `kill -9` (the will fires, the
   restart births again with a larger `bdSeq`), on a rebirth command, and with a primary host that
   goes away and comes back.
4. **Dual sink test:** JSON and Sparkplug at once on one broker, same samples, separate queues.
   Cutting only one of them (fault proxy) leaves the other untouched. This is the proof for FR-S06.
5. **Chaos tests from Phase 2 repeated for Sparkplug** where they apply: outage backlog (historical
   metrics, order), `kill -9` with backlog, overflow with both policies, full disk, reload under
   load (device births for added assets). Each repeated 20 times before the commit that adds it.
6. **Quality gate unchanged:** fmt, clippy, tests, deny, audit on x86_64 and aarch64; coverage gate for
   `heptgon-sink-sparkplug` at least 80 % lines added.
7. **Gate artefacts:** ADR-0013, ADR-0014, `docs/sparkplug.md` (consumer guide and mapping table),
   a captured and decoded message log of birth, data, outage, historical data and rebirth, test logs
   with exact commands.

## 6. Out of scope
Sparkplug host application features beyond the simulator, Sparkplug templates and UDTs on the
wire (metrics are flat), multiple brokers and host failover, `DCMD` and any write path (FR-S07),
Sparkplug ingest as a connector (later, FR-C08), TLS client certificates for the sink (Phase 4),
packaging (Phase 4), and the reference-hardware benchmark (Phase 4).

## 7. Risks
| Risk | Mitigation |
|---|---|
| QoS 0 means a record is "done" before the broker has it, so the queue cannot give at-least-once | Q-P25-1: default QoS 1 with a documented deviation, strict QoS 0 selectable and documented as best effort |
| Rebirth loops or storms | Rate limit, counter, test with a flooding host simulator |
| Aliases or `seq` drift between node and host after hot reload | Reload changes only the affected device, tested with the decoder after every reload |
| Protobuf encoding wrong in a way only a real host notices | Independent decoder from the official definitions; we claim only what it checks and say that no real host was tested |
| EPL-2.0 proto file in the repository | Not shipped, in `testenv/` only, ADR, licence header. Alternative in Q-P25-3 |
| Historical metrics are handled differently by hosts | Documented in `docs/sparkplug.md`, `is_historical` is spec behaviour, no claim about specific hosts |
| Moving the MQTT client breaks the JSON sink | Move in one commit with no change, full JSON suite and the e2e and chaos tests before and after |

## 8. Task list (one Conventional Commit each, roughly in order)

1. ✅ `docs: add phase-2.5 plan`
2. ✅ `docs(adr): ADR-0013 shared MQTT transport and protobuf source, ADR-0014 Sparkplug lifecycle and mapping`
3. ✅ `refactor(mqtt): move the MQTT client into heptgon-mqtt, no behaviour change (FR-S06)`
4. ✅ `feat(sparkplug): protobuf payload types and encoding of canonical samples (FR-S01, FR-S04)`
5. ✅ `test(testenv): independent Sparkplug decoder and host simulator`
6. ✅ `feat(sparkplug): topics, node session state machine, bdSeq, seq, aliases, births and will (FR-S02, FR-S03)`
7. ✅ `feat(sparkplug): queue consumption, historical replay and acknowledgement rule (FR-R01, FR-R02, FR-S05)`
8. ✅ `feat(sparkplug): rebirth command, ignored commands, primary host state (FR-S05, FR-S07)`
9. ✅ `feat(config): mqtt-sparkplug sink, schema, docs and example (FR-S06)`
10. ✅ `feat(heptgond): start Sparkplug sinks, reload with device births and deaths, status and metrics`
11. ✅ `test(sparkplug): lifecycle tests with a scripted broker`
12. ✅ `test(e2e): decoder and host simulator against Mosquitto, dual sink isolation`
13. ✅ `test(chaos): outage, kill -9, overflow, full disk and reload under load for Sparkplug`
14. ✅ `ci: Sparkplug decoder in the broker jobs, coverage gate for heptgon-sink-sparkplug`
15. ✅ `docs: sparkplug consumer guide and mapping table, operations guide, update CLAUDE.md and README`

Then: green CI on the final commit, message log, STOP GATE 2.5 report, mark the PR ready,
**wait for approval**. No Phase 3 work before that.

## 9. Decisions needed (recommendation first)

- **Q-P25-1 QoS and acknowledgement.** The specification fixes QoS 0 for births, deaths and data.
  Our queue removes a record only after an acknowledgement.
  *Recommend:* config key `qos`, default **1**, so the queue keeps at-least-once delivery, with the
  deviation from the specification written down in ADR-0014 and `docs/sparkplug.md`. `qos: 0` is
  allowed, then a record leaves the queue when the client wrote it, and the docs say that an outage
  can lose what was in flight. Mosquitto and the major brokers accept QoS 1. Some hosts may
  not expect it. (Alternative: strict QoS 0 only, which means no at-least-once for Sparkplug.)
- **Q-P25-2 Shared MQTT code.** Move the client into `heptgon-mqtt`, no shared delivery loop.
  *Recommend:* yes. The delivery semantics differ (births first, `seq`, QoS), so a shared loop
  would be full of exceptions. Revisit if a third sink appears.
- **Q-P25-3 Protobuf definitions.** *Recommend:* hand-written `prost` structs from the
  specification for the product, and the official EPL-2.0 `.proto` only in `testenv/` for the
  independent decoder, with an ADR. (Alternative: no EPL file anywhere, and the decoder is
  our own Rust test code. That is less independent.)
- **Q-P25-4 Device id.** The asset path with `/` replaced by `.`, for example `line1.press01`.
  *Recommend:* as written, matching the PRD default "normalized asset path". Collisions are impossible
  because segments may not contain `/` and asset paths are unique, but two paths such as `a.b/c` and
  `a/b.c` would collide, so config validation rejects that case.
- **Q-P25-5 Primary host.** Optional, one host id, wait-for-host only, no failover.
  *Recommend:* as written.
- **Q-P25-6 Historical data after outages.** Send the backlog as `is_historical` DDATA after the
  rebirth, with original timestamps, at the replay rate limit.
  *Recommend:* as written. Hosts that ignore historical data lose nothing they would have had.

## 10. Approval record
Approved by the maintainer on 2026-12-20 ("yes go ahead"). Q-P25-1..6 accepted as recommended.
STOP GATE 2.5 approved by the maintainer on 2026-12-20 ("yes approve, merge PR"): ADR-0013 and ADR-0014 with their amendments, QoS 1 default, and the 2 s per-sink input limit accepted as built.
