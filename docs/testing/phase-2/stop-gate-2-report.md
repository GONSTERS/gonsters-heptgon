# STOP GATE 2 report: Phase 2, reliability and management

Branch `phase-2/reliability`, draft PR #3. Plan: `docs/plans/phase-2.md` (approved 2026-12-19).
All 20 tasks of the plan are done, one Conventional Commit each, all signed off. Phase 2.5
(Sparkplug B) is **not** started.

## 1. Gate artefacts

| Artefact | Where |
|---|---|
| Buffer decision, with spike numbers | `docs/adr/0009-queue-storage.md` (own segmented append-only log, `redb`, `fjall` and SQLite measured and rejected) |
| Queue semantics | `docs/adr/0010-queue-semantics.md` |
| Hot reload | `docs/adr/0011-hot-reload.md` |
| API contract and metrics | `docs/adr/0012-api-contract-and-metrics.md`, `schemas/api/openapi.yaml` (a test compares it with the router) |
| Operations guide | `docs/operations.md` |
| Test results with exact commands | `docs/testing/phase-2/test-summary.txt` |
| Replay message log | `docs/testing/phase-2/message-capture.txt` |
| Throughput sanity check | `docs/testing/phase-2/performance-sanity.md` |

ADR-0009 to ADR-0012 are still **Proposed**. They become Accepted when you approve the PR.

## 2. What was built

- `heptgon-buffer`: durable per-sink queue (own log, CRC per record, cursor file, segment files),
  bounds by bytes and age, `drop_oldest` and `drop_newest`, fsync policies, recovery of a torn
  tail, skipping of damaged records, directory lock. In-memory model for property tests.
- `heptgon-sink-json`: reads its own queue, window of in-flight records, removes a record only
  after the broker acknowledged it, marks records created while disconnected or by an earlier
  epoch as `replay:true` and publishes them non-retained, rate limits replay only, refreshes
  retained state after a backlog unless a live sample already did.
- `heptgon-connector-sdk` and `heptgond`: poll scheduler (jitter, concurrency, rate limit,
  batching, a panic in a read is a failure and not a crash), transforms (scale, deadband,
  heartbeat, stale, bit extraction), hot reload (SIGHUP and API), per-sink queue wiring.
- `heptgon-obs` and `heptgon-api`: `/metrics`, `/healthz`, `/readyz`, `/v1/status`, connections,
  sinks, config (secrets as references), `test-read`, `reload`, `browse` (501). Audit log events.
- `heptgonctl`: `status`, `connections`, `sinks`, `test-read`, `reload`, `config`, all with `--json`.

## 3. Chaos and outage results

Real `heptgond`, real Mosquitto, a test-only TCP fault proxy, an independent `mosquitto_sub`.
File: `crates/heptgond/tests/chaos.rs`, 10 tests:

| Test | What it shows |
|---|---|
| broker outage | backlog arrives as `replay:true`, no `seq` gap, live data follows, retained state is live |
| `kill -9` with a backlog, `fsync: always` | nothing lost, old epoch's records arrive as replay under the old `ep` |
| `kill -9` in the middle of a rate limited replay | everything delivered, duplicates allowed |
| overflow `drop_oldest` and `drop_newest` | size bound holds, the right end of the backlog survives, drops counted |
| full disk (1 MiB tmpfs) | daemon survives, `/readyz` false, `io_error` counted, recovers, live data resumes |
| damaged and deleted queue directory | daemon starts, delivers what was before the damage, recreates the queue |
| reload under load | add, sink restart, remove: no `seq` gap on the untouched connection |
| slow broker (acks held 1.5 s) | queue stays under its limit, memory growth under 40 MiB, drains afterwards |
| subscriber joins during a replay | retained state is only ever a live message |

**Result:** the file was run 20 times in a row on the final code, 200 test runs, 0 failures
(`docs/testing/phase-2/test-summary.txt`). Command and environment are in that file. CI runs it
5 times per push in a separate `chaos` job on x86_64. CI on commit `828404c` (the last one
before the final three commits) was green: lint, test x86_64 and aarch64, chaos, coverage
(`heptgon-buffer` gate added, measured 94.95 %). **CI for the last three commits is checked
below in section 7.**

Local gate on the final tree: `cargo fmt --check`, `clippy -D warnings`, `cargo test --workspace
--locked` 309 passed 0 failed, `cargo doc`, `cargo deny check`, `cargo audit --deny warnings`.

Bugs the chaos tests found, all fixed and covered by tests:

1. **A full disk stopped the sink** (`No space left on device` from a sync, a cursor write or a
   file removal). Now these mark the queue degraded and the sink keeps running.
2. **A consumed queue could not give its space back** when the cursor could not be written, so
   the queue never recovered from a full disk. The segment is now removed anyway.
3. **Two daemons on one state directory corrupted each other.** The directory is now locked.
4. Test-side: the recorder cannot see the retain flag of forwarded messages, so my first
   "replayed messages are not retained" check was vacuous. It is replaced by a fresh
   `--retained-only` subscriber.

## 4. Behaviour changes and deviations from the plan

Please read these, they are decisions you did not make yet.

1. **Live samples wait behind a backlog.** The queue is strictly FIFO per sink, so after an
   outage new samples are delivered after the replay. Retained state stays at the last value
   from before the outage until the backlog is through. The replay rate limit
   (default 1000 msg/s) sets how long that takes: 100,000 queued records need 100 s.
2. **First run, early records count as live.** Records created before the first connect after a
   start are live (`replay:false`). Replay starts only after a disconnect or for an earlier epoch.
3. **Connection state events before the first broker connect:** only the newest state is
   published, not every `connecting` transition.
4. **Delivery is at least once.** After a cut or a crash the records that were handed over but
   not acknowledged are sent again, so per-point order breaks once per disruption (checked
   in the chaos tests: at most one descent per cut or kill).
5. **SDK change:** `Connector::read` takes `&self` and `Connector` is `Send + Sync`, so
   `max_inflight` can run reads in parallel.
6. **Only panics in `read` are caught.** A panic in connect or disconnect is not.
7. **Not done:** the backoff cap in state events; a metrics library (hand-written
   `heptgon-obs`, ADR-0012 explains); longer `#[ignore]` chaos variants and a manual workflow
   (plan 5.4); chaos on aarch64 (QEMU, no broker there).
8. **`test-read`** uses a separate temporary connector instance, at most 1 call per second per
   connection. A source with a strict session limit may refuse it. `browse` returns 501.
9. **Reload** refuses changes of `node.id`, `enterprise`, `site`, `hierarchy` and `api`
   (409 `reload_refused`). Retained messages of removed points stay on the broker.
10. **Power loss** is modelled (fault-injecting storage that drops unsynced writes and tears the
    last write), not a real power cut. Passing these tests is not a power-loss test.
11. **Throughput:** the whole path saturates at about 40,000 samples/s on this machine with the
    surplus held in the queue. Not NFR-01 evidence, the cause of the limit was not investigated.
12. **Queue segment size is 16 MiB and not configurable.** On a disk smaller than that the queue
    recovers from a full disk only because of fix 2 above.

## 5. Decisions and questions for you

1. **ADR-0006, replay on the same topic.** The plan asked to re-measure at this gate. The chaos
   tests show the flag works: replay is marked, never retained, and a late subscriber only sees
   live retained state. I recommend **keeping replay on the same topic**. Consumers that must not
   see history can drop `replay:true` (see `docs/json-uns.md`). The separate-branch option
   stays documented. Do you accept?
2. **Accept ADR-0009 to ADR-0012?** Approval of the PR moves them to Accepted.
3. **Behaviour change 1 (FIFO behind a backlog).** An alternative is a second, live-first path
   with the backlog replayed in the background. It breaks per-point order and doubles the queue
   logic. I recommend keeping FIFO for now. Do you agree?
4. **Disk-full recovery:** do you want `segment_bytes` as a config key before Phase 4?

## 6. Proposal for Phase 2.5 (Sparkplug B sink)

Own plan first, then your approval, as always. Scope as in the PRD: a separate sink with its own
queue, encoder and lifecycle, using the queue from this phase unchanged. Open points for that
plan: rebirth and `bdSeq` handling when a queue holds old data (Sparkplug has no `replay`
field, so history needs `is_historical` metrics), the sequence and alias rules, and the test
broker's Sparkplug host application. I will write that plan after this gate and not before.

## 7. Open items on your side

- Branch protection for `main` (GitHub Free private repository, API returns 403).
- Remove org owners `elaif9` and `lilgibs-gtr` (needs `gh auth refresh -h github.com -s admin:org`
  or the web UI) and require 2FA for the org (web UI).
- Contributing the `rumqttc` fix upstream: I need your permission first.
- Release checks R1 to R15 (`docs/release-checks.md`) are still open.
- A throwaway demo API token from Phase 1 stays in git history.
