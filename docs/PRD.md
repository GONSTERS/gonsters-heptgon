# Heptgon: Product Requirements Document

**Version:** 0.8 draft | **Status:** Ready for architecture review | **License:** Apache-2.0 | **Platform:** Linux x86_64 / aarch64 | **Project:** Company-owned (GONSTERS) open source | **Repository:** `GONSTERS/gonsters-heptgon` (private until public release)

**Tagline:** Connect Anything. Unify Everything.

## 1. Executive summary
Heptgon is a modular, open-source industrial edge connectivity platform. It acquires data from diverse southbound sources and protocols, transforms values into a canonical model, maps them into an ISA-95-inspired asset hierarchy, and publishes northbound to a Unified Namespace (UNS) over MQTT. Northbound consumers (historians, dashboards, MES, digital twins, analytics and AI) are **separate software** and are not built into Heptgon. Heptgon is a connectivity and UNS publishing product, not a SCADA, historian, or cloud platform.

```
OPC UA | S7 | Modbus | MQTT | future connectors
       -> connector runtime -> canonical samples -> mapping / processing
       -> durable per-sink queue -> JSON UNS and/or Sparkplug B MQTT sinks
       -> external MQTT broker / UNS -> separate consumer products
```

## 2. Product goals
- **G1:** Extensible 'connect protocol anything' design: add new source connectors without changing core data pipeline.
- **G2:** Initial southbound support: OPC UA client, Siemens S7, Modbus TCP/RTU, MQTT ingest; simulator for development.
- **G3:** Two first-class northbound publication modes: JSON UNS and Sparkplug B, selectable independently or simultaneously.
- **G4:** Stable, documented mapping from raw source addresses to semantic asset/point names; source protocol hidden from consumers unless metadata enabled.
- **G5:** Edge-first, offline-capable, reliable store-and-forward and observable 24/7 operation.
- **G6:** Secure, read-only by default, conservative PLC polling, no remote control in v1.0.
- **G7:** Company-owned, community-friendly Apache-2.0 project with a reusable SDK and documentation.

### Non-goals for v1.0
- Built-in historian, analytics/ML, OEE, dashboard, web UI or UNS consumer.
- PLC write-back / UNS commands, closed-loop control, or automated actuation.
- Cloud dependencies, fleet management, Kubernetes requirement.
- Physical hardware validation: use virtual PLCs and protocol simulators for v1.0; clearly disclose fidelity limitations.
- Windows support.

## 3. Users and use cases
| User | Use case | Outcome |
|---|---|---|
| OT engineer | Configure PLC endpoints, browse OPC UA nodes, import tag mappings | Data visible in UNS without writing to devices |
| IT/OT integrator | Deploy as Linux service/container, monitor connections and queue | Stable and diagnosable gateway |
| Application developer | Subscribe to JSON or Sparkplug B namespace | Protocol-independent machine data |
| OT engineer without YAML or CLI habits | Install, connect a device and find a fault from a browser (optional UI) | Same result as with the config file |
| AI agent, on behalf of an engineer | Diagnose a connection, propose a config change over MCP | A person reviews and applies it |
| Open-source contributor | Implement another adapter with SDK/test harness | No core fork required |

## 4. Architecture and boundaries
### 4.1 Runtime components
1. **heptgond**: Rust daemon using Tokio; bounded async channels and supervised per-connection tasks.
2. **Connector SDK**: capability-based interface (`connect`, `disconnect`, `read`, optional `browse`, optional `subscribe`, `health`; `write` reserved but disabled). Adapters may be native Rust or isolated external processes via versioned gRPC plugin API (later phase).
3. **Source manager**: connection state machine, reconnect with exponential backoff and jitter, timeout, polling scheduler, batching, source rate limits.
4. **Canonical model**: typed values, point identity, quality and reason, source timestamp, edge receipt timestamp, sequence, unit and provenance.
5. **Mapping/processing**: ISA-95 hierarchy, type conversion, scaling, deadband, heartbeat, stale detection, optional derived values later.
6. **Durable queue**: per-sink persistent store-and-forward, bounded disk, explicit overflow policy, recovery and replay semantics.
7. **Northbound sinks**: JSON MQTT UNS sink and Sparkplug B sink, separate encoders/lifecycles; broker is external.
8. **Management**: YAML configuration, schema validation, secrets, reload, CLI, localhost REST API, Prometheus metrics, logs and audit.

### 4.2 Process model
Use a modular Rust workspace and one daemon for the MVP. Isolate native/FFI or untrusted connectors in subprocesses when needed. Do not dynamically load arbitrary Rust ABI libraries. Avoid one container per tag or PLC. Each connection has bounded work queues; no failure of one connection should crash unrelated connections.

### 4.3 Source protocol scope
| Connector | v1.0 requirement | Caveats |
|---|---|---|
| OPC UA | Browse, read, monitored subscriptions, endpoint security, trust store, user/cert auth | Validate security and library feature parity in a spike |
| Siemens S7 | S7comm read, DB/M/I/Q areas, basic types, PDU-aware block reads | S7-1200/1500 access settings vary; simulator cannot prove hardware support |
| Modbus | TCP + RTU read coils, discrete inputs, input/holding registers, endianness, contiguous reads | 0/1-based addressing must be explicit |
| MQTT ingest | Subscribe wildcard topics, JSON extraction, map to canonical points | Loop prevention when source and sink share broker |
| Simulator | sine, ramp, counter, toggle, fault injection | Used in CI and demos |
| Later | Sparkplug B ingest, HTTP, SQL, files, EtherNet/IP, BACnet, MTConnect, others | Connector SDK + community roadmap |

## 5. Functional requirements
Priority: P0 = v1.0, P1 = next release, P2 = future.

### 5.1 Connectors and acquisition
- **FR-C01 P0:** Connector interface exposes capabilities (browse, read, subscribe, batch, supported data types) and explicit error types.
- **FR-C02 P0:** Per-connection state: disconnected, connecting, online, degraded, retrying, stopped; emit state changes.
- **FR-C03 P0:** Poll scheduler supports interval, jitter, timeout, concurrency, rate limits, block reads and backoff.
- **FR-C04 P0:** Subscription connectors push changes with source quality/timestamps when available.
- **FR-C05 P0:** Detect disconnects; mark affected points bad/stale without fabricating good data.
- **FR-C06 P0:** Implement OPC UA, S7, Modbus TCP/RTU, MQTT ingest and simulator; each passes common conformance tests.
- **FR-C07 P1:** Versioned out-of-process plugin protocol, plugin manifest, supervision and sample plugin.
- **FR-C08 P1:** Sparkplug B ingest, HTTP polling, SQL polling and file ingestion.
- **FR-C09 P2:** Read-only vendor protocol connectors: Mitsubishi MC/SLMP (also Keyence KV), Omron FINS, EtherNet/IP, Beckhoff ADS; others by demand. No compatibility claim without real-hardware tests.
- **FR-C10 P2:** Alarms and events of a source are published as non-retained, buffered events; OPC UA Alarms and Conditions first. Subscription only: no acknowledge, no method call.

### 5.2 Canonical data and mapping
- **FR-D01 P0:** Types: bool, signed/unsigned integers, float32/64, string, bytes, datetime, JSON and arrays where connector supports them.
- **FR-D02 P0:** Sample: `point_id`, typed `value`, `quality` (good/uncertain/bad), optional `quality_reason`, `source_ts`, `edge_ts`, `seq`, `source`.
- **FR-D03 P0:** UTC timestamps; preserve source timestamp and use edge timestamp fallback with explicit provenance.
- **FR-D04 P0:** Hierarchy enterprise/site/area/line/cell/asset; configurable optional levels; stable point path and naming validation.
- **FR-D05 P0:** Configurable point mapping (source address -> asset/point, type, unit, scale, deadband, metadata).
- **FR-D06 P0:** Transform scaling, type coercion, bit extraction, deadband, max-silence heartbeat and stale timeout.
- **FR-D07 P1:** Asset templates, CSV mapping import, aggregation and safe expression rules.
- **FR-D08 P1:** Datasets: a point may name a one-level group, which is put before its path in topics, metric names and expressions.
- **FR-D09 P1:** `heptgonctl import` makes S7 points from a TIA Portal PLC tag export (`.sdf`) and from the source of a data block with standard access. It never guesses an offset.
- **FR-D10 P1:** A derived point publishes the value of a point each time a trigger point of the same connection changes as configured.
- **FR-D11 P1:** An input of a derived point can name a point of another connection.
- **FR-D12 P1:** Aggregates also give standard deviation, RMS, range and change; a filter point gives a low-pass, moving mean, moving median or rate of one point, with bounded state.
- **FR-D13 P1:** A derived point can use a derived point; cycles are refused.
- **FR-D14 P2:** A program of the user, run as a processor plugin, computes points from points of any connection; it cannot write to a device, and its failure affects only its own points (experimental).

### 5.3 JSON UNS publication
- **FR-J01 P0:** MQTT 3.1.1/5 client; QoS 0/1 configurable (default 1); TLS, authentication, reconnect.
- **FR-J02 P0:** Topic pattern `{enterprise}/{site}/{area}/{line}/{cell}/{asset}/data/{point_path}` with omitted optional levels, and separate `/meta/` and `/event/` branches.
- **FR-J03 P0:** Payload contract versioned and schema-tested. Example:
```json
{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","ets":"2026-12-12T08:10:01.140Z","seq":48213,"replay":false}
```
- **FR-J04 P0:** Metadata retained with name, type, unit, description, range, source mapping optionally redacted, contract version.
- **FR-J05 P0:** Current state may be retained; historical replay must never overwrite newer retained state. Define replay topic or non-retained replay policy and test ordering.
- **FR-J06 P0:** Node status LWT and per-connection status topics, with timestamps and freshness guidance.

### 5.4 Sparkplug B publication
- **FR-S01 P0:** First-class Sparkplug B v3.0 MQTT sink using official schema-compatible protobuf encoding, independent from JSON sink.
- **FR-S02 P0:** `spBv1.0/{group_id}/{message_type}/{edge_node_id}[/{device_id}]` topic scheme; configurable group and node; one device per mapped asset.
- **FR-S03 P0:** NBIRTH/NDEATH, DBIRTH/DDEATH, NDATA/DDATA; `bdSeq`, sequence wrap, metric aliases, birth/rebirth handling per specification.
- **FR-S04 P0:** Map canonical types, timestamps, units and quality to Sparkplug metrics/properties; document all lossy mappings and unsupported types.
- **FR-S05 P0:** Optional Primary Host STATE awareness; historical replay marked `is_historical` where appropriate; test rebirth and outage cases against independent decoder/host simulator.
- **FR-S06 P0:** JSON and Sparkplug sinks may run concurrently; each has independent queue and delivery configuration.
- **FR-S07 P0:** No device commands or write-back; reject/log NCMD/DCMD other than permitted rebirth control.

### 5.5 Reliability
- **FR-R01 P0:** Persistent, bounded per-sink queue with max size, age and explicit drop-oldest/drop-newest policy.
- **FR-R02 P0:** Recover after restart and replay original event time; at-least-once delivery with duplicate tolerance, not exactly-once guarantee.
- **FR-R03 P0:** Bound memory and control replay rate; preserve per-point ordering and detect gaps via sequence.
- **FR-R04 P0:** Surface disk full, overflow, corrupt queue and broker outages as metrics/events.
- **FR-R05 P0:** Configurable fsync/durability trade-off, documented loss window.
- **FR-R06 P2:** Warm standby: a gateway reads the devices only while the named active gateway's status on the broker is offline or silent, and stops when it is back. A split network may make both publish; the guide says so.
- **FR-R07 P1:** Under systemd the daemon reports when it is ready, and is restarted when its data path stops moving.
- **FR-R08 P1:** A step of the gateway clock and a clock that was never set are reported as events and metrics. Optionally the clock is compared with an NTP server, and source time stamps that differ from the gateway time are reported. No clock is ever set.

### 5.6 Configuration, API and security
- **FR-M01 P0:** YAML files for node, connections, mappings and sinks; generated JSON Schema; `heptgonctl validate`.
- **FR-M02 P0:** Secrets via environment or protected files; never print credentials in logs/errors.
- **FR-M03 P0:** Hot reload validates new config atomically and restarts only affected connections/sinks; rollback on invalid config.
- **FR-M04 P0:** Localhost-bound management REST API (OpenAPI) and `heptgonctl` commands for status, connections, browse, test-read and reload.
- **FR-M05 P0:** API token authentication, TLS when exposed remotely, least privilege, non-root service, audit of configuration changes.
- **FR-M06 P0:** Structured logs, Prometheus metrics, liveness/readiness, per-connection error/latency, queue utilization and dropped samples.
- **FR-M07 P0:** No PLC writes in v1.0; all connectors operate read-only by default.
- **FR-M08 P1:** Write-back is not authorized for development until explicitly reprioritized. The web UI was authorized by the maintainer on 2026-12-23 as an optional, separate component (sections 5.7 and 5.8).
- **FR-M09 P1:** `heptgonctl support-bundle` writes the state of a gateway to one file without secrets or point values. The operations guide says what to back up.

### 5.7 Web UI (optional component `heptgon-ui`)
- **FR-U01 P1:** Separate, optional service and package. A fault or crash of it never interrupts acquisition or delivery. The daemon needs no write access to its config.
- **FR-U02 P1:** Login with local accounts, Viewer and Engineer roles; any non-loopback address requires TLS.
- **FR-U03 P1:** Live status, last values with quality and age, queues, asset tree with topics, recent events. Old values are never shown as current. No historian.
- **FR-U04 P1:** Create, edit and delete connections, points and sinks, with a read-only test read and browse before saving; bulk editing and CSV import of points; raw YAML editor.
- **FR-U05 P1:** Every change is validated by the daemon, shown as a diff with the affected connections, applied atomically and restored if refused. Version history and rollback. An outside edit of the file is never overwritten silently.
- **FR-U06 P1:** Secrets can be set and replaced, never read back.
- **FR-U07 P1:** Create the first config on a new installation.
- **FR-U08 P1:** English and Indonesian; light and dark; WCAG 2.2 AA; usable offline without external resources.
- **FR-U09 P1:** Audit entry with the user name for logins, tests, changes and secret updates.
- **FR-U10 P2:** A change of `node.enterprise`, `site` or `hierarchy` can be saved from the UI. It takes effect when an administrator restarts `heptgond`; the UI says so and shows the command.
- **FR-U11 P2:** The UI can check for a newer release and tell. It is off by default, sends nothing about the gateway, and installs nothing.
- **FR-U12 P2:** One screen shows many gateways from their retained status topics on a broker: state, version and connections. It is off by default and only subscribes.

### 5.8 AI agent access (MCP, part of `heptgon-ui`)
- **FR-A01 P1:** MCP server, off by default, with read-only tools for status, values, events, config and diagnosis.
- **FR-A02 P1:** Agents can check and propose config changes with a reason.
- **FR-A03 P1:** Only a signed-in Engineer can apply a proposal. No MCP tool applies a change, stores a secret or writes to a device.
- **FR-A04 P1:** One revocable, expiring token per agent, with a scope; every call that reads a source or proposes a change is audited.

## 6. Configuration example (illustrative, final schema generated from code)
```yaml
node:
  id: heptgon-edge-01
  enterprise: example
  site: duisburg
  api: { bind: '127.0.0.1:8080' }
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtts://broker.local:8883
    qos: 1
    buffer: { max_size_mb: 2048, max_age: '72h', overflow: drop_oldest }
  - id: sparkplug-uns
    type: mqtt-sparkplug
    url: mqtts://broker.local:8883
    group_id: example-duisburg
    buffer: { max_size_mb: 2048, max_age: '72h', overflow: drop_oldest }
connections:
  - id: cnc01
    connector: opcua
    endpoint: opc.tcp://127.0.0.1:4840
    asset: mech/line1/cell2/cnc01
    points:
      - { path: spindle/speed, address: 'ns=2;s=SpindleSpeed', type: float64, unit: rpm, mode: subscribe }
  - id: plc01
    connector: s7
    host: 127.0.0.1
    rack: 0
    slot: 1
    asset: mech/line1/cell3/plc01
    points:
      - { path: counter/parts, address: DB10.DBD4, type: int32, interval_ms: 1000 }
```

## 7. Proposed implementation stack
| Layer | Choice | Decision notes |
|---|---|---|
| Core | Rust stable + Tokio | Memory safety, efficient async IO |
| API | Axum | Local management API |
| Config | Serde + maintained YAML parser + schemars | Validate schema, avoid unsafe secret handling |
| MQTT | rumqttc or other maintained Rust client | Spike for MQTT 5 and LWT support |
| Sparkplug | prost + official compatible protobuf definitions | Check licensing and conformance |
| Modbus | tokio-modbus | TCP/RTU support spike |
| OPC UA | maintained Rust OPC UA crate or open62541 via isolated FFI | ADR before selection |
| S7 | maintained S7 implementation or isolated Snap7 bridge | ADR and dependency license review |
| Plugin protocol | tonic/prost gRPC | P1, process isolation |
| Buffer | embedded durable log or embedded DB | Benchmark and crash test before selection |
| Observability | tracing + Prometheus | |
| CLI | clap | |
| Packaging | systemd, OCI container, Linux packages | No Windows |

## 8. Repository layout
```
heptgon/
  Cargo.toml
  CLAUDE.md
  crates/
    heptgon-core/
    heptgon-config/
    heptgon-connector-sdk/
    heptgon-buffer/
    heptgon-sink-json/
    heptgon-sink-sparkplug/
    heptgon-api/
    heptgond/
    heptgonctl/
    connectors/{sim,opcua,s7,modbus,mqtt}/
  schemas/{json-uns,sparkplug,config}/
  testenv/{compose,simulators}/
  docs/{adr,plans,connectors,testing}/
  deploy/{systemd,containers}/
  .github/workflows/
```

## 9. Nonfunctional acceptance targets
*Targets are provisional, not measured results.*
| ID | Target | Validation |
|---|---|---|
| NFR-01 | 35,000 samples/s with simulator on the reference Linux IPC (Intel i3-10300T, 4 cores/8 threads, SATA SSD; run limited to 4 CPUs and 8 GB; decision of the maintainer, 2026-12-22), durable queue on disk (lowered from 50,000 in v0.5, decision of the maintainer, 2026-12-21) | Benchmark, report hardware/config |
| NFR-02 | p95 edge receipt to local MQTT publish <50 ms at 10,000 samples/s without backlog | Latency benchmark |
| NFR-03 | Idle RSS <50 MB; <300 MB at 100 connections/20,000 points | Profiling |
| NFR-04 | Recover queue after forced process termination; no loss of acknowledged durable records within configured durability policy | Chaos tests |
| NFR-05 | 30-day soak without crash or unbounded memory growth; does not block the v1.0 release and is not claimed until a run completes (decision of the maintainer, 2026-12-22) | Soak test |
| NFR-06 | Linux x86_64/aarch64 builds, offline runtime, non-root deployment | CI/package smoke tests |
| NFR-07 | Core crate test coverage target >=80%; formatting, clippy, tests, license/security checks | CI |

## 10. Test strategy
- Unit/property tests for canonical types, mapping, sequence, topic validation and serialization.
- JSON contract schema tests; independent Sparkplug B protobuf decoder and lifecycle tests.
- Integration with Mosquitto, OPC UA test server, Modbus TCP/RTU simulator with virtual serial ports, S7 simulator/protocol mock, MQTT publisher simulator.
- Fault injection: broker disconnect, source timeout, malformed payload, slow consumer, disk full, process kill mid-replay, reload under load.
- Conformance suite for each connector: reconnect, rate limit, bad quality on failure, cancellation, ordering, timeout.
- Explicitly document simulation gaps for Siemens S7 hardware/firmware and OPC UA security interoperability. No claim of real PLC compatibility until hardware tested.

## 11. Delivery milestones
| Phase | Scope | Exit criteria |
|---|---|---|
| M0 Foundation | Workspace, Apache-2.0 files, CI, config model, simulator, JSON UNS sink | Simulator -> broker -> JSON contract test |
| M1 Reliability | Scheduler, mapping, durable buffer, API/CLI, health, hot reload | Outage/restart tests pass |
| M1.5 Sparkplug | First-class Sparkplug B sink, lifecycle, dual sinks | Independent host/decoder tests pass |
| M2 Connectors | Modbus, OPC UA, S7, MQTT ingest, conformance suite | Simulator integrations pass; limitations documented |
| M3 v1.0 | Linux packaging, hardening, documentation, performance/soak tests | Release checklist, SBOM, signed artifacts |
| M4 Later | gRPC plugins, more protocols, asset templates | Separate approval |
| M5 UI and agents | `heptgon-ui`: monitoring, then management, then MCP | A stop gate per step |

## 12. Open-source governance
Apache-2.0 `LICENSE`, `NOTICE`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `GOVERNANCE.md`; SemVer; issue templates; dependency license scanning; SBOM; reproducible release documentation; ADRs. Heptgon is a GONSTERS company project released as open source: GONSTERS is the copyright holder (exact legal entity name to be confirmed before public release). Contributions use DCO sign-off. Do not commit credentials, customer data, customer configurations, or proprietary code or assets that are not cleared for Apache-2.0 release.

## 13. Risks and mitigations
- **Name:** Heptgon is a chosen product name, but GitHub/crates.io/domain/trademark availability is not yet legally cleared. Validate before public release.
- **Library maturity:** OPC UA/S7 support may require FFI or out-of-process bridge; spike first, document limitations and license obligations.
- **Simulator mismatch:** Virtual devices may not emulate production PLC access, security or timing; publish compatibility caveats.
- **Retained state vs replay:** Historical replay must not replace newer current state; explicit contract and tests.
- **MQTT loops:** Ingest and publishing on same broker must use loop prevention (topic separation, source id).
- **Scope creep:** No UNS consumer, historian, UI or device control in v1.0. The later UI manages the gateway only; it is not a plant dashboard.
- **Management exposure:** the UI makes config changes reachable over the network; login, TLS, roles, audit and a separate process limit it. A stolen Engineer session can still redirect published data.

## 14. Decisions and remaining questions
**Confirmed:** Heptgon; GONSTERS company-owned open source; Apache-2.0; DCO contributions; private repository until a chosen public release gate; Linux; JSON and Sparkplug B output; no write-back/UI in v1.0; simulator-only validation. After v1.0: optional web UI and MCP access (2026-12-23).

**Implementation defaults to confirm during Phase 0/ADRs:**
1. Reference broker(s): Mosquitto baseline, optionally EMQX for interoperability.
2. Sparkplug group ID: `{enterprise}-{site}`; device ID: normalized asset path.
3. JSON UNS hierarchy: ISA-95-inspired topic convention above, not a mandatory external UNS standard.
4. Disk queue max age/size and fsync policy: configurable with conservative defaults.
5. Name availability: perform independent repository/package/trademark checks before publishing.
6. Copyright holder legal name: placeholder "GONSTERS"; confirm the exact registered entity before public release.

## 15. Definition of done
A feature is complete only when its requirement ID has code, tests, documentation, security considerations and evidence of passing checks. Release v1.0 requires both JSON and Sparkplug B publication, simulator-backed connectors, outage recovery, Linux packages and a documented UNS contract. Consumers remain separate.
