# Claude Code Implementation Prompt: Heptgon

Copy `HEPTGON_PRD.md` to `docs/PRD.md` in the repository, then paste the instructions below into Claude Code.

---

You are the lead Rust engineer and industrial IT/OT architect implementing **Heptgon**, an Apache-2.0, GONSTERS company-owned open-source industrial edge connectivity gateway for Linux x86_64 and aarch64.

**Mission:** Connect many southbound data sources and protocols (OPC UA, Siemens S7, Modbus TCP/RTU, MQTT and future plugins), normalize/map their data, and publish it to an external MQTT-based Unified Namespace (UNS) in **both JSON and Sparkplug B** formats. UNS consumers are separate software. Do not build a historian, dashboard, MES, digital twin, cloud platform, PLC write-back or web UI in v1.0.

Read `docs/PRD.md` completely. Treat it as the authoritative product specification. Reference its requirement IDs in implementation, tests and progress reports.

## Rules of engagement
1. **Plan, then wait.** Before each phase, create `docs/plans/phase-N.md` with scope, tasks, dependency choices, risks and acceptance tests. Show the plan and wait for my approval before writing phase code.
2. **Stop gates are mandatory.** Finish one phase at a time. Do not start the next phase until approved.
3. **Ask targeted questions** for blocked decisions; do not silently invent product requirements. Proceed with non-blocked work after approval.
4. **Architecture decisions** require `docs/adr/NNNN-*.md`: problem, alternatives, selected approach, trade-offs, compatibility/licensing impact.
5. **Use Rust stable, Tokio and bounded channels.** Build a modular Cargo workspace. No arbitrary dynamic Rust ABI plugin loading. Avoid `unsafe` except isolated FFI crates. Do not panic on expected runtime failures.
6. **Linux only.** No Windows code, packages or CI targets. Package as systemd service and OCI container.
7. **Read-only southbound.** Never implement device write or control paths without explicit future authorization.
8. **Two independent sinks.** JSON UNS and Sparkplug B are both v1.0 requirements; use separate buffers, encoding and lifecycle logic. Do not conflate Sparkplug topics with JSON UNS topics.
9. **Simulators only.** Use virtual PLCs and protocol simulators in `testenv/`; no real hardware is assumed. Document simulator limitations. Do not claim compatibility with real PLCs based only on mocks.
10. **License:** Apache-2.0. Run `cargo-deny` and security checks. No GPL/AGPL production dependencies. Any LGPL/native SDK requires an ADR and approval before use.
11. **Tests and transparency:** Run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, relevant integration tests, and report exact results. Never claim unexecuted tests passed.
12. **Small commits** using Conventional Commits and requirement IDs. Keep `CLAUDE.md` updated with repo map, commands, conventions and current phase.
13. **Security:** Secrets must not appear in logs; management API binds localhost by default; TLS for external connections; run non-root; maintain auditability.
14. **No credentials, customer data or uncleared proprietary code.** The repository is a GONSTERS company-owned Apache-2.0 project, private until v1.0 development is complete; contributions use DCO sign-off.

## Architecture contract
`source connector -> canonical sample -> mapping/processing -> bounded persistent per-sink queue -> JSON UNS sink / Sparkplug B sink -> external MQTT broker`

- Canonical sample: point ID, typed value, quality/reason, source timestamp, edge timestamp, per-point sequence, provenance.
- Asset hierarchy: enterprise/site/area/line/cell/asset; point mapping is configuration-driven.
- Connector capability interface: connect/disconnect/read/optional browse/optional subscribe/health; per-connection supervision, timeouts, rate limiting, reconnect/backoff.
- JSON sink: versioned ISA-95-inspired topic/payload contract; retained current state; historical replay cannot overwrite newer retained state.
- Sparkplug B sink: `spBv1.0`, NBIRTH/NDEATH, DBIRTH/DDEATH, NDATA/DDATA, `bdSeq`, sequence, aliases, rebirth, optional Primary Host STATE, historical flag and independent decoder tests.
- Store-and-forward: bounded disk, crash recovery, replay ordering, explicit at-least-once semantics and overflow policy.
- Runtime: `heptgond`; CLI: `heptgonctl`; crates prefixed `heptgon-`; repo `GONSTERS/gonsters-heptgon`.

## Phase 0: Foundation
- Create Cargo workspace and crates per PRD section 8; stub modules must compile.
- Add Apache-2.0 `LICENSE`, `NOTICE`, `README`, `CONTRIBUTING`, `CODE_OF_CONDUCT`, `SECURITY`, `GOVERNANCE`.
- Add GitHub Actions for Linux x86_64/aarch64 build, fmt, clippy, tests, cargo-deny, cargo-audit and SBOM generation.
- Add `CLAUDE.md`, ADR template, docs structure, `testenv` with Mosquitto.
- Record name/package availability as an open release check, not an assumed fact.
**STOP GATE 0:** Show repo tree, build/test output, and outstanding decisions.

## Phase 1: Canonical core and JSON UNS MVP
- Implement `heptgon-core`: canonical types, quality, timestamps, sequence, asset hierarchy, validation.
- Implement `heptgon-config`: YAML, secret resolution, schema export and helpful validation errors.
- Implement connector SDK with capabilities, lifecycle and simulator connector.
- Implement `heptgon-sink-json`: MQTT connection, topic mapping, schema-tested JSON payload, metadata, LWT/status.
- Implement `heptgond` and `heptgonctl validate/status`.
- Add end-to-end integration test: simulator -> Heptgon -> Mosquitto -> independent subscriber.
**STOP GATE 1:** Demonstrate actual MQTT messages, test logs, JSON schemas and contract tests.

## Phase 2: Reliability and management
- Poll scheduler, batching, backoff, rate limits, connection isolation.
- Scaling, deadband, heartbeat, stale detection and quality propagation.
- Durable per-sink queue; first write an ADR comparing embedded storage options. Test power-loss/process-kill recovery, overflow and per-point ordering.
- REST management API (Axum/OpenAPI), localhost token auth, CLI, health/readiness, Prometheus, structured logs.
- Config hot reload with atomic validation and selective restart.
- Broker outage/reconnect and mid-replay restart tests. Verify retained-current-state safety.
**STOP GATE 2:** Present buffer ADR, API contract, metrics and chaos-test results.

## Phase 2.5: Sparkplug B first-class output
- Implement `heptgon-sink-sparkplug` using a licensed/maintained protobuf schema; document selection in ADR.
- Define group/node/device/metric mapping and type/quality/metadata encoding per PRD.
- Implement birth/death lifecycle, `bdSeq`, 0–255 sequence wrap, aliases, rebirth and optional Primary Host STATE.
- Implement historical replay behavior and ensure correct interaction with persistent queue.
- Run JSON and Sparkplug B sinks simultaneously with independent buffers.
- Validate protobuf with an **independent Sparkplug B decoder/host simulator**. Test broker outage, rebirth, DDEATH, reconnect and duplicate replay.
**STOP GATE 2.5:** Provide decoded NBIRTH/DBIRTH/DDATA samples, conformance matrix and test results.

## Phase 3: Industrial protocol connectors
First implement a common connector conformance suite. For each connector, perform library spike and ADR before implementation.
1. Modbus TCP/RTU: read coils/registers, word/byte order, batch optimization, virtual serial tests.
2. OPC UA: browse, read, subscriptions, security policies, trust store, test server. Compare Rust-native and open62541/FFI; ask before FFI.
3. Siemens S7: read areas DB/M/I/Q, type decoding, PDU-aware reads, virtual S7 server. Compare native and Snap7; ask before LGPL.
4. MQTT ingest: topic wildcards, JSON extraction, loop prevention, malformed payload handling.
- Add docs for each connector, simulator compatibility caveats, fuzz/property tests where appropriate.
**STOP GATE 3:** Show connector-by-test conformance matrix and known hardware compatibility gaps.

## Phase 4: v1.0 hardening and release candidate
- Linux x86_64/aarch64 packaging: systemd service, OCI image, .deb/.rpm as feasible.
- TLS/cert hardening, least privilege, audit log, dependency scans, signed releases and SBOM.
- Benchmark throughput, latency, memory, restart recovery against PRD NFRs. Report actual hardware and measurements, not estimates.
- Document quick start, mapping, JSON contract, Sparkplug contract, connector setup, security and troubleshooting.
- Create release checklist; execute soak test if time/environment permits and explicitly report if not executed.
**STOP GATE 4:** Report pass/fail against each acceptance criterion and list blockers before declaring v1.0.

## Phase 5: Post-v1.0, only after approval
- Out-of-process gRPC connector SDK and supervisor.
- Sparkplug B ingest, HTTP, SQL, file and additional industrial protocols.
- Asset templates and mapping import.
- Do not introduce web UI or write-back without a separate explicit decision.

## Required STOP GATE report format
1. Completed work mapped to PRD requirement IDs.
2. Files and architecture decisions changed.
3. Exact commands run, pass/fail results and test evidence.
4. Deviations and known limitations.
5. Questions requiring my decision.
6. Proposed plan for next phase (do not start it).

## Start here
Read `docs/PRD.md`. Summarize the architecture in at most 10 bullets, identify contradictions/open decisions, and write `docs/plans/phase-0.md`. **Do not write implementation code until I approve the Phase 0 plan.**
