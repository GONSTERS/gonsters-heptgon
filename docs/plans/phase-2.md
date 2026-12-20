# Phase 2 Plan: Reliability and management

**Status:** Approved 2026-12-19, with the recommended defaults for Q-P2-2..6. Tasks 1..20 implemented. STOP GATE 2 approved 2026-12-20; PR #3 merged.
**Branch:** `phase-2/reliability`
**Source of truth:** `docs/PRD.md` v0.4, ADR-0005..0008 (accepted), `docs/plans/phase-1.md`
**Exit (STOP GATE 2):** buffer ADR, API contract (OpenAPI), metrics list, chaos-test results.

---

## 1. Goal

Make the Phase 1 path survive real conditions: slow or dead devices, broker outages, process
kills, bad config edits. Add the management surface an operator needs.

```
connector -> scheduler -> transform -> mapper -> [per-sink durable queue] -> sink -> broker
                                                         ^ ack after broker ack (QoS 1)
management: REST API + heptgonctl + /metrics + health + hot reload
```

Today (end of Phase 1) a sink reads an in-memory channel, stops reading while the broker is
down, and loses anything in flight on a kill. The supervisor polls each point group on a fixed
interval with one read timeout. Phase 2 replaces both.

## 2. Scope by crate

### 2.1 Poll scheduler in `heptgon-connector-sdk` (FR-C03, FR-C05)
- Per-point interval with **start jitter** (spread first reads, avoid thundering herd) and
  per-connection `timeout`.
- **Concurrency limit** per connection (`max_inflight`, default 1) and a **rate limit**
  (`max_reads_per_s`, token bucket).
- **Batching:** points are grouped into one `read()` call when the connector declares `batch`
  capability; block-read grouping is left to each connector (Phase 3), the scheduler only
  passes the group and the limit (`max_batch`).
- **Isolation:** one task per connection. A slow, failing or panicking connector (caught at
  the task boundary, logged, state `degraded`) never delays another connection. Test with a
  sim that blocks forever.
- Backoff already exists (Phase 1); add a cap on retry rate shown in state events.
- Still read-only: no write method is added.

### 2.2 Transforms in `heptgond` pipeline (FR-D05, FR-D06)
New optional point fields (all in the config schema, validated):

| Field | Meaning |
|---|---|
| `scale: {factor, offset}` | `v = raw * factor + offset`, numeric types only; result type is the declared `type` and must fit exactly (else `type_mismatch`, as today). |
| `deadband: {abs}` or `{percent}` | Suppress a sample if the value moved less than the band since the **last published** value. Quality changes and the first sample always pass. |
| `heartbeat_s` | Max silence: republish the unchanged value after N s so consumers can tell "unchanged" from "dead". Marked normally (`good`), new `seq`. |
| `stale_after_s` | If the source delivers nothing for N s while the connection is online, publish `q:"uncertain"`, `qr:"stale"` once, then `good` again on the next update. |
| `bit: N` | Extract bit N from an integer, result `bool`. |

Rules: transforms run after type coercion and before `seq` assignment, so a suppressed sample
does not consume a `seq` (no false gap). Quality propagation: a `bad`/`uncertain` input is
never scaled or deadbanded into `good`. Property tests for each rule.

### 2.3 Durable queue in `heptgon-buffer` (FR-R01..R05, NFR-04)
**First task: ADR-0009 comparing embedded storage**, with a spike that measures each candidate
(append and read throughput at 50k small records/s, recovery time, fsync cost, disk size,
behaviour after `kill -9`):

| Candidate | Licence | Notes |
|---|---|---|
| Own segmented append-only log (CRC32C per record, segment files, index of the read cursor) | ours | No dependency. Full control of fsync policy and torn-write recovery. We own the bugs. |
| `redb` | MIT/Apache-2.0 | Pure Rust, ACID, copy-on-write B-tree. Transaction per batch; delete-from-front cost to measure. |
| `fjall` (LSM) | MIT/Apache-2.0 | Pure Rust. LSM compaction is more machinery than a FIFO needs. |
| SQLite via `rusqlite` | public domain + MIT | Well known, but a C library through FFI; needs an approved FFI crate (CLAUDE.md). |
| `sled` | MIT/Apache-2.0 | Beta, long unmaintained. Excluded. |

My expectation is the own segmented log or `redb`; the spike decides, not this plan.
**Behaviour (independent of the engine):**
- One queue **per sink**, own directory, own limits (FR-S06).
- Bounds: `max_bytes`, `max_age`, policy `drop_oldest` | `drop_newest` (explicit, no default
  silently chosen: the config must say, `drop_oldest` in the example).
- **Durability policy** (FR-R05): `fsync: always | interval(ms) | never`. The documented loss
  window: `always` none, `interval` up to N ms of acknowledged records on power loss,
  `never` whatever the OS has not flushed. A process kill (not power loss) loses nothing that
  reached the OS.
- **At-least-once:** a record is removed only after the broker acknowledges it (PUBACK for
  QoS 1; QoS 0 acks on write to the socket and is documented as lossy).
- **Replay flag decided by the queue** (ADR-0006 rule 2): records recovered from disk, or that
  waited through an outage, are delivered with `replay:true`, non-retained.
- **Order:** per-point FIFO. Replay rate limit (`replay_max_msgs_per_s`) so a backlog cannot
  starve live data or the broker. Live and replay interleaving follows ADR-0006 rules 4 and 5
  (retained refresh after drain).
- **Memory bounded:** the queue keeps only a read window in RAM.
- **Corruption:** a bad record or segment is skipped, counted, and logged; startup never
  panics. Disk full: queue goes read-only for new records per the drop policy, emits an event
  and a metric (FR-R04).
- Gap detection: drops leave a visible `seq` hole (ADR-0007) and increment a counter.

### 2.4 Sink integration in `heptgon-sink-json`
- The sink consumes from its queue instead of the channel; the Phase 1 "stop reading while
  the broker is down" behaviour goes away (connectors keep running, the queue absorbs).
- Delivery loop: peek batch, publish, wait for ack, commit. Inflight window configurable.
- Rules 5 and 7 of ADR-0006 (retained refresh after drain, republish state on reconnect) get
  end-to-end tests. If measured replay behaviour shows the same-topic design is too hard on
  consumers, that is revisited at STOP GATE 2 (decision recorded in ADR-0006).

### 2.5 Management API in `heptgon-api` (FR-M04, FR-M05, FR-M06)
Stays **loopback-only** with bearer token (Phase 1). OpenAPI 3.1 document `schemas/api/openapi.yaml`
checked in and verified against the router by a test.

| Endpoint | Purpose |
|---|---|
| `GET /healthz` | Liveness, no auth (Phase 1). |
| `GET /readyz` | Readiness: config loaded, every sink either connected or queueing, queue writable. 200 or 503 with reasons. |
| `GET /metrics` | Prometheus text, token required. |
| `GET /v1/status` | Phase 1 summary, extended with queue figures. |
| `GET /v1/connections`, `GET /v1/connections/{id}` | State, since, error code, last read latency, point count, counters. |
| `POST /v1/connections/{id}/test-read` | One read of listed points, **read-only**, rate limited, not published. |
| `GET /v1/connections/{id}/browse` | Returns `501` until a connector declares `browse` (Phase 3). |
| `GET /v1/sinks`, `GET /v1/sinks/{id}` | Connected, queue depth, bytes, oldest age, drops, replaying. |
| `GET /v1/config` | Running config with secrets shown as references only. |
| `POST /v1/reload` | Same as SIGHUP, returns the validation result. |

`heptgonctl` gets `connections`, `sinks`, `test-read`, `reload`, `config`, and `--json`.
Audit (FR-M05): every reload and API-triggered action is logged as a structured audit event
(who = token id, what, result, config hash before and after). A separate tamper-evident audit
file is Phase 4 hardening. **Remote exposure and TLS for the API are Phase 4**: Phase 2
refuses non-loopback binds, as Phase 1 does (decision Q-P2-4).

**Metrics (FR-M06, minimum set):** per connection: state, reads, errors by code, read
latency histogram, points good/bad/uncertain; per sink: published, acked, queue depth/bytes/
oldest age, dropped by reason, replay backlog, reconnects, publish latency histogram; process:
uptime, config reload ok/failed, RSS. Label cardinality is bounded (no per-point labels).
Library chosen in the spike task (candidates: `prometheus-client` Apache-2.0, `metrics`
+ exporter MIT); a hand-written encoder is the fallback.

### 2.6 Hot reload in `heptgond` (FR-M03)
- Triggers: SIGHUP and `POST /v1/reload`.
- Load, parse, validate and **build the full plan first**; only if all of it is valid do we
  touch running parts. Invalid config: keep running with the old one, report the error
  (path, line, column), count `reload_failed`. This is the rollback.
- Diff by identity: connections and sinks compared by id and a hash of their resolved config.
  Unchanged parts are not touched. Changed or removed connection: stop that connection,
  start the new one (its points keep their `seq` only if the point set is unchanged; a new
  epoch is not needed). Changed sink: restart it, **queue is kept**. Changed `node.*`
  identity (`id`, `enterprise`, `site`, `hierarchy`): reload is refused with a clear message
  and a restart is required, because topics and client ids change.
- Meta is republished for changed points (ADR-0005).

### 2.7 Chaos and outage tests (STOP GATE 2 evidence)
Real broker (Mosquitto testenv) plus a fault proxy (a small test-only TCP proxy we control,
so we can cut and delay connections without root).
1. Broker outage and reconnect: stop broker for N s, assert backlog is delivered
   `replay:true`, non-retained, in per-point order, no loss, then retained state is the
   newest live value.
2. `kill -9` of the daemon with a backlog, restart, assert recovery, `ep` differs, duplicates
   tolerated, no loss of records acknowledged under the configured fsync policy.
3. **Kill in the middle of a replay**, restart, assert no gap beyond the documented window and
   no out-of-order delivery per point.
4. Overflow with each drop policy: counters, `seq` holes, event.
5. Disk full (tmpfs of small size), corrupt segment (flip bytes, truncate), empty and missing
   queue directory.
6. Retained safety: a model-broker property test already exists; add a live test that a
   subscriber joining mid-drain only ever sees live state retained.
7. Slow broker (delayed ACKs), inflight window respected, memory bounded (RSS sample).
8. Reload under load: valid, invalid, node-identity change, sink change keeps the queue.
9. Power loss: a real one cannot be run here. A **fault-injecting storage layer** drops
   un-synced writes and tears the last write, to test recovery logic for each fsync policy.
   The report says plainly that this is a model of power loss, not a power cut.

## 3. Dependency choices (each must pass `cargo deny`; checked at spike time)

| Need | Candidate(s) | Notes |
|---|---|---|
| Queue storage | see 2.3 | ADR-0009 |
| OpenAPI | hand-written `openapi.yaml` verified by test; `utoipa` (MIT/Apache-2.0) if it keeps them in sync cheaply | decided in task 14 |
| Metrics | `prometheus-client` or `metrics` | decided in task 13 |
| Checksums | `crc32fast` (MIT/Apache-2.0) | if own log |
| Fault proxy, tmpfs tests | std + `tokio`; tmpfs only on Linux CI | test-only |
| Signals | `tokio::signal` (SIGHUP added) | already used |

No new C dependency, no GPL/LGPL/MPL/EPL.

## 4. ADRs in this phase
- **ADR-0009:** Durable queue storage (spike and decision). Written first, before queue code.
- **ADR-0010:** Queue semantics: ack and commit rules, durability policies and loss windows,
  overflow policies, corruption handling.
- **ADR-0011:** Hot reload: identity diff, rollback, what needs a restart.
- **ADR-0012:** Management API contract v1 and metrics naming.
- ADR-0006 re-checked against chaos results at the gate (status note, edits only if needed).

## 5. Tests and acceptance (STOP GATE 2 evidence)
1. Unit and property tests: scheduler (jitter bounds, rate limit, isolation), each transform,
   queue ordering and bounds (proptest model: queue behaves like a bounded FIFO under random
   push, ack, crash and recover), config golden files for new fields.
2. Queue crash tests at the engine level: crash at every write offset of a recorded operation
   sequence (fault-injecting storage), recovery never panics, no record both lost and acked.
3. API: OpenAPI document matches the router; auth tests (no token, wrong token, 401 vs 403);
   `/metrics` output parses with a Prometheus text parser; secrets never in any response or log.
4. Chaos tests from 2.7 in CI on x86_64 against Mosquitto (`HEPTGON_REQUIRE_BROKER=1`).
   Longer variants are marked `#[ignore]` and run in a manual workflow; their results are
   reported separately and never counted as CI evidence.
5. Quality gate unchanged: fmt, clippy, tests, deny, audit on x86_64 and aarch64; coverage
   of `heptgon-core`, `heptgon-config` and now `heptgon-buffer` at least 80 %.
6. A short **throughput sanity check** of the queue and the whole path on the dev machine
   (not NFR-01 evidence: the reference-hardware benchmark is Phase 4, and the report says so).
7. Gate artefacts: ADR-0009..0012, `openapi.yaml`, metrics list, chaos-test logs with exact
   commands and results, captured replay message log showing `replay:true` and retained refresh.

## 6. Out of scope
Sparkplug B (Phase 2.5, uses this queue), real connectors and block-read logic (Phase 3),
API TLS and remote exposure, audit file, packaging, formal NFR benchmarks and soak (Phase 4),
any write or control path, any UI.

## 7. Risks
| Risk | Mitigation |
|---|---|
| Queue engine chosen on feel | ADR-0009 spike with numbers before any queue code |
| Replay on the same topic confuses consumers | Re-measure at gate, ADR-0006 keeps the separate-branch option |
| Ack semantics wrong, silent loss or endless duplicates | Model-based property test, `kill -9` tests, commit only after broker ack |
| Reload leaves a half-applied config | Build the full plan before touching anything; test rollback |
| Chaos tests flaky on Docker Desktop (seen in Phase 1) | Own fault proxy, wait on state not on time, repeat each test 20 times before commit |
| Metrics label explosion | No per-point labels, bounded label sets, test |
| Disk wear on edge devices | fsync policy documented and configurable; default is `interval(1000)` |

## 8. Task list (one Conventional Commit each, roughly in order)

1. ✅ `docs: add phase-2 plan`
2. ✅ `docs(adr): ADR-0009 queue storage, with spike results` (spike code under `spikes/`, not in the workspace build)
3. ✅ `docs(adr): ADR-0010 queue semantics, ADR-0011 hot reload`
4. ✅ `feat(buffer): queue API, bounds, policies and in-memory model (FR-R01)`
5. ✅ `feat(buffer): durable engine, fsync policies, recovery and corruption handling (FR-R02, R04, R05)`
6. ✅ `test(buffer): crash-at-every-offset and model-based property tests (NFR-04)`
7a. ✅ `feat(sink-json): report broker acknowledgements per publish (FR-R02)`
7b. ✅ `feat(sink-json): consume from the queue, ack after broker ack, replay flag, rate limit (FR-R02, R03, FR-J05)`
8. ✅ `feat(config): queue, scheduler and transform fields, schema and validation (FR-C03, FR-D05, FR-D06, FR-R01)`
9. ✅ `feat(sdk): poll scheduler with jitter, concurrency, rate limit, batching and isolation (FR-C03)`
10. ✅ `feat(heptgond): transforms: scale, deadband, heartbeat, stale, bit extraction (FR-D05, FR-D06)`
11. ✅ `feat(heptgond): wire queues per sink and replay-aware retained refresh (ADR-0006)`
12. ✅ `feat(obs): metrics registry and Prometheus endpoint (FR-M06)`
13. ✅ `docs(adr): ADR-0012 API contract and metrics; add openapi.yaml`
14. ✅ `feat(api): readyz, connections, sinks, config, test-read, reload endpoints, audit events (FR-M04, FR-M05)`
15. ✅ `feat(heptgond): hot reload with atomic validation, selective restart and rollback (FR-M03)`
16. ✅ `feat(ctl): connections, sinks, test-read, reload, config commands (FR-M04)`
17. ✅ `test(chaos): fault proxy and broker-outage, kill and mid-replay recovery tests`
18. ✅ `test(chaos): overflow, disk full, corruption, reload under load, slow broker`
19. ✅ `ci: chaos job on x86_64, coverage gate extended to heptgon-buffer`
20. ✅ `docs: operations guide (queue sizing, durability, metrics, reload), update CLAUDE.md and README`

## 9. Decisions needed (recommendation first)

- **Q-P2-1 Storage engine:** decided by ADR-0009 after the spike. No answer needed now; you
  approve the ADR with its numbers.
- **Q-P2-2 Default overflow policy:** none in code. Config must choose; the example uses
  `drop_oldest` (keeps the newest state, which is what a UNS consumer wants). *Recommend: as written.*
- **Q-P2-3 Default durability:** `fsync: interval(1000)`, so a power loss can lose up to 1 s of
  acknowledged records, and a process kill loses none. `always` is available and slower.
  *Recommend: as written.*
- **Q-P2-4 API exposure:** loopback only in Phase 2, remote and TLS in Phase 4 hardening.
  *Recommend: as written.*
- **Q-P2-5 Default queue limits:** 256 MiB and 24 h per sink. *Recommend: as written, and size
  guidance goes into the operations guide.*
- **Q-P2-6 `browse` and `test-read`:** `test-read` ships now (read-only). `browse` returns 501
  until a Phase 3 connector supports it. *Recommend: as written.*

## 10. Approval record
Approved by the maintainer on 2026-12-19. Q-P2-2..6 accepted as recommended. Q-P2-1 is
decided by ADR-0009.

STOP GATE 2 approved by the maintainer on 2026-12-20 ("approve PR"). The recommendations of the
gate report, section 5, stand: strict FIFO behind a backlog, replay on the same topic
(ADR-0006), `segment_bytes` stays internal until Phase 4. ADR-0009..0012 Accepted.

## 11. Repository note
`main` still has no branch protection (GitHub Free, private repo). Every change goes through a
PR with green CI before merge.
