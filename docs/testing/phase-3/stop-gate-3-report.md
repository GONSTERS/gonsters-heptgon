# STOP GATE 3 report: Phase 3, real connectors

Branch `phase-3/connectors`, PR #5. Plan: `docs/plans/phase-3.md` (approved 2026-12-20, Q-P3-1 to Q-P3-7 as
recommended). All 18 tasks are done, one Conventional Commit each, all signed off. Phase 4 is **not** started.

## 1. Gate artefacts

| Artefact | Where |
|---|---|
| Plan and decisions | `docs/plans/phase-3.md` |
| Push API, config blocks | `docs/adr/0015-*.md`, `docs/adr/0016-*.md` |
| OPC UA library (MPL-2.0 exception) | `docs/adr/0017-opc-ua-library.md` |
| S7 client (own, read-only) | `docs/adr/0018-s7-client.md` |
| Connector pages with simulator gaps | `docs/connectors/{modbus,mqtt,opcua,s7}.md` |
| Config reference, quick start, operations | `docs/config.md`, `docs/quickstart.md`, `docs/operations.md` |
| Test results with exact commands | `docs/testing/phase-3/test-summary.txt` |
| Message log of the real connectors (JSON UNS) | `docs/testing/phase-3/message-capture.txt` |
| Resource sampling | `docs/testing/phase-3/performance-sanity.md` |
| Test servers, read-only check, resource script | `testenv/simulators/`, `testenv/check-no-writes.sh`, `testenv/measure-resources.sh` |

## 2. What was built

- SDK: push (subscription) API with a bounded, replace-newest channel, an outage-cycle conformance check.
- Config: one typed option block per connector, secrets as references, files checked at start, schema regenerated.
- **Modbus** TCP and RTU: function codes 1 to 4 only, explicit byte, word order and address base, block planner.
- **MQTT ingest**: topic filters with `+` and `#`, JSON pointer extraction, loop prevention against our own namespaces.
- **OPC UA** (`async-opcua` 0.20): anonymous, user, certificate; Basic256Sha256 and AES policies; pinned server
  certificate fingerprints (fail closed); read, browse, monitored items; source timestamps.
- **S7**: own client with two request kinds (setup communication, read variable); DB, M, I, Q; PDU-aware planner.
- Daemon: all connectors wired, `GET /v1/connections/{id}/browse`, `heptgonctl browse`.
- Test servers (pymodbus, asyncua, Snap7, scripted publisher) in containers only, never in `Cargo.lock`.

## 3. Results

Exact commands and numbers are in `test-summary.txt`.

- Gate on the final code: fmt, clippy `-D warnings`, doc, cargo deny, cargo audit OK; full workspace with broker and all
  test servers: **539 passed, 0 failed**, 1 ignored (a throughput test that is run by hand).
- End to end (real `heptgond`, both sinks, Mosquitto, `mosquitto_sub`), 4 tests: Modbus, OPC UA, S7 and MQTT ingest points
  arrive with the right value, good quality, timestamps and Sparkplug datatype; a cut server gives bad then good again.
  A planted wrong value makes the test time out (checked).
- Connector chaos (9 tests: broker outage replay per connector with no `seq` gap and nothing replayed retained; 20 server
  outages per connector; secrets out of log and API): 6 local runs, 9 of 9 passed each time; CI ran it 20 times in a row: all passed.
- Read-only: source greps for Modbus and S7 (planted literal makes them fail, checked); the Modbus, S7 and OPC UA servers
  log write and control requests and `testenv/check-no-writes.sh` found **0** after all runs. The OPC UA logger was proven
  by a deliberate write, which it caught.
- Coverage (lines): modbus 96.5 %, mqtt 92.3 %, opcua 84.5 %, s7 94.2 % (gate 80 %, new CI steps).
- Resources (NFR-03): idle 8.2 MiB; 62.6 MiB at 100 Modbus connections and 20,000 points (limits 50 and 300).
- CI on the last code commit: see section 7.

## 4. Deviations from the plan

1. **MQTT ingest has no timestamp from a payload field**; the sample time is the time of receipt.
2. **OPC UA status code is not carried** in the reason (the reason list has no payload); only good, uncertain, bad plus `source_reported`.
3. **OPC UA private key passphrase was dropped** (the library reads unencrypted PEM only) and `application_uri` was added. ADR-0016/0017 amended.
4. **RTU was tested against our own in-process server over a pseudo-terminal only**, not against pymodbus on a serial line.
5. **OPC UA user/password login is untested against a server** (the test server only accepts certificate users); certificate
   login and anonymous are tested. Only Basic256Sha256 was exercised among the secure policies.
6. **Broker outage per connector is in the chaos tests**, not the end-to-end file (same behaviour, one run per connector).
7. **Config files are limited to 1 MiB**, which 20,000 points in normal style exceed; the measurement writes them compactly.
8. **A flaky run seen once each** (not caused by connector code, both passed on rerun): `heptgond --test sparkplug`
   (`the_primary_host_gates_the_births_and_commands_are_handled_as_specified`, "mosquitto_pub failed") and
   `heptgond --test e2e mqtt5_plain` in a loaded full-workspace run (3 reruns passed). Pre-existing tests, cause not investigated.

## 5. Decisions needed from you

1. **Accept the MPL-2.0 exception for the `async-opcua` crates** (ADR-0017, `deny.toml`)? MPL is file-level copyleft: changes to those
   files must stay MPL; we link them unmodified. Alternative: an isolated subprocess bridge.
2. **Accept ignoring RUSTSEC-2026-0543** (`chrono` unmaintained, pulled in by `async-opcua`; `.cargo/audit.toml`; no fix exists)?
3. **Accept ADR-0015, 0016, 0017, 0018.**
4. S7-1200/1500 with optimised blocks or PUT/GET off cannot be read by absolute address (documented). Is that enough for v1.0,
   or should a symbolic (S7CommPlus) reader be planned?

## 6. Open items on your side

- Require 2FA for the org; permission to contribute the `rumqttc` fix upstream; release checks R1 to R15
  (`docs/release-checks.md`, hardware tests included: nothing here shows compatibility with a real PLC); optional
  require-1-review and `enforce_admins` on `main`; the throwaway demo API token in the git history of the public repo.

## 7. CI

All required checks passed on the last code commit `98a5c9d`: fmt + clippy, test x86_64 (6m24s, with all test servers),
test aarch64, chaos (43m10s: the Phase 2 and 2.5 chaos files 5 runs each, the connector chaos file **20 runs**, and the
no-write check on the three servers), coverage with the new per-connector gates, cargo-audit, both cargo-deny jobs,
cyclonedx, signoff. The commit that adds this report changes only documents; its result is in the PR.
