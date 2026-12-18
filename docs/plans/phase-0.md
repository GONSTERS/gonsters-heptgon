# Phase 0 Plan: Foundation

**Status:** Approved 2026-12-17, in progress (STOP GATE 0 is *after* this phase; this plan is the gate *before* it)
**Source of truth:** `docs/PRD.md` v0.3 draft
**Scope rule:** No product logic in Phase 0. Every crate is a compiling stub. No connector, sink, buffer or API behaviour.

---

## 1. Architecture summary (from PRD)

1. One Rust/Tokio daemon (`heptgond`) plus a CLI (`heptgonctl`) in a modular Cargo workspace; Linux x86_64/aarch64 only.
2. Pipeline: `connector -> canonical sample -> mapping/processing -> per-sink durable queue -> sink -> external MQTT broker`.
3. Connectors implement a capability interface (connect, disconnect, read, optional browse/subscribe, health). They are read-only; there is no write path in v1.0.
4. Each connection is supervised in isolation with bounded queues, timeouts, backoff with jitter and rate limits. One failing PLC cannot take down the rest.
5. The canonical sample has a point ID, typed value, quality (good/uncertain/bad plus a reason), source and edge UTC timestamps, a per-point sequence number and provenance.
6. Mapping is driven by configuration and places points into an enterprise/site/area/line/cell/asset hierarchy. Scaling, deadband, heartbeat and stale detection happen in processing.
7. Two independent northbound sinks, each with its own queue, encoder and lifecycle:
   - **JSON UNS:** ISA-95-style topics, retained current state, separate meta/event/status branches.
   - **Sparkplug B v3.0:** birth/death messages, `bdSeq`, sequence numbers, aliases, rebirth.
8. Store-and-forward uses bounded disk, gives at-least-once delivery and recovers after a crash. Replay must never overwrite newer retained state.
9. Management is YAML config with a generated JSON Schema, plus hot reload, a localhost REST API with token auth, Prometheus metrics, structured logs and an audit log.
10. Validation uses simulators only (Mosquitto, an OPC UA test server, Modbus/S7 simulators). No real-PLC compatibility claims.

## 2. Contradictions and gaps found

| # | Issue | Where | Proposed resolution |
|---|---|---|---|
| C1 | **Ownership/IP** (decided: company project). The PRD and prompt both say "personal/community, no employer data", but the repo is `GONSTERS/gonsters-heptgon`, a private repo in a company org. | PRD §12, rule 14 | **Blocking, needs your decision.** It sets the copyright holder in `NOTICE`, the governance model and where CI runs. |
| C2 | Phase numbering differs. PRD M0 includes config, simulator and the JSON sink; the prompt's Phase 0 is scaffolding only. | PRD §11 vs prompt | Follow the **prompt's** phases (stricter gates). Mapping: Phase 1 ≈ end of M0; Phase 2 = M1; Phase 2.5 = M1.5; Phase 3 = M2; Phase 4 = M3. |
| C3 | Repo name. The prompt says the repo is `heptgon`, but it's now `gonsters-heptgon`. | Rule "repo `heptgon`" | Crate and binary names stay `heptgon-*`. Repo name follows the C1 decision. |
| C4 | The config example has `asset: mech/line1/cell2/cnc01` (4 segments), but the hierarchy has 6 levels with optional levels. Which segment is which level is ambiguous. | §6 vs FR-D04 | Phase 1: declare levels explicitly in config (`node.hierarchy: [area, line, cell, asset]`) and validate segment count. Never infer. |
| C5 | Where `/meta/`, `/event/` and status topics sit relative to `data/` isn't defined. | FR-J02, FR-J06 | Phase 1 ADR on the JSON topic contract. |
| C6 | Replay vs retained: the PRD says "define replay topic or non-retained policy" without picking one. | FR-J05 | Recommend: replayed samples are **always published non-retained** with `"replay": true`. Only live samples newer than the last retained one may retain. ADR in Phase 1/2. |
| C7 | Per-point `seq` must allow gap detection (FR-R03), but nothing says whether it survives restarts. | FR-D02, FR-R03 | Recommend: `seq` is per point per daemon *epoch*, with `epoch` (boot id) in metadata. Persisting counters per point costs a write per sample. ADR in Phase 1. |
| C8 | When the source timestamp is missing, the JSON payload has no way to show that `ts` is an edge fallback. | FR-D03 vs FR-J03 | Add an optional `tsrc: "source" \| "edge"` field, or omit `ts`. Phase 1 contract decision. |
| C9 | Sparkplug has no native quality field. | FR-S04 | Map to a metric property (`Quality`, OPC-UA-style status code) and document it as lossy. Phase 2.5 ADR. |
| C10 | Licences outside the rules: Eclipse Tahu `sparkplug_b.proto` is **EPL-2.0**, and the main Rust OPC UA crate and open62541 are **MPL-2.0**. Rule 10 only covers GPL/AGPL/LGPL. | Rule 10, §7 | Treat EPL/MPL as "ADR + approval" like LGPL. Phase 0 `deny.toml` will **not** allow them yet. |
| C11 | "`write` reserved but disabled" vs rule 7 ("never implement write paths"). | §4.1 vs rule 7 | The SDK has **no write method**, only a reserved `Capability::Write` that config validation rejects. |
| C12 | NFR-07 asks for ≥80% coverage, but Phase 0 CI doesn't list a coverage tool. | NFR-07 | Add `cargo-llvm-cov` to CI, reporting only (no gate) until Phase 1. |
| C13 | aarch64 CI: GitHub's native `ubuntu-24.04-arm` runners are free only for **public** repos, and the repo is private. | NFR-06 | Depends on C1 and repo visibility. Options are in Q3. |
| C14 | Your dev machine is macOS arm64 and the target is Linux only. Rust isn't installed locally. | Rule 6 | Options are in Q2. |
| C15 | Secret reference syntax isn't defined. | FR-M02 | Phase 1: `${env:NAME}` and `${file:/path}`, resolved at load and redacted by a `Secret<T>` type. |

## 3. Phase 0 scope

### 3.1 Workspace (PRD §8)
- Root `Cargo.toml` workspace with `resolver = "3"`, **edition 2024**, pinned `rust-toolchain.toml` (stable, plus the MSRV recorded in an ADR), shared `[workspace.dependencies]` and `[workspace.lints]` (`unsafe_code = "forbid"` everywhere except future FFI crates, plus clippy pedantic opt-ins).
- Crates, each a compiling stub with a crate doc comment and one smoke test:
  - Libraries: `heptgon-core`, `heptgon-config`, `heptgon-connector-sdk`, `heptgon-buffer`, `heptgon-sink-json`, `heptgon-sink-sparkplug`, `heptgon-api`
  - Binaries: `heptgond` (prints its version, exits 0), `heptgonctl` (clap skeleton with `--version` only)
  - Connectors: `crates/connectors/{sim,opcua,s7,modbus,mqtt}` → `heptgon-connector-{sim,opcua,s7,modbus,mqtt}`
- Folders: `schemas/{json-uns,sparkplug,config}/`, `testenv/{compose,simulators}/`, `docs/{adr,plans,connectors,testing}/`, `deploy/{systemd,containers}/`, `benches/`. Each gets a `README.md` saying what goes there.
- Dependencies allowed in Phase 0: `clap` (CLI skeleton) and `tokio` (only so the runtime builds). Nothing else until the phase that needs it.

### 3.2 Governance and docs
- `LICENSE` (Apache-2.0 text), `NOTICE` ("Copyright 2026 GONSTERS", placeholder per Q8), `README.md` (scope, non-goals, status: pre-alpha), `CONTRIBUTING.md` (DCO sign-off per Q7, Conventional Commits, requirement IDs), `CODE_OF_CONDUCT.md` (Contributor Covenant 2.1), `SECURITY.md` (private reporting, supported versions), `GOVERNANCE.md` (single maintainer to start, decisions via ADR).
- `CLAUDE.md`: repo map, commands, conventions, current phase, stop-gate rules.
- `docs/adr/0000-template.md`, plus:
  - `ADR-0001` Rust toolchain, edition and MSRV policy
  - `ADR-0002` Workspace layout and crate boundaries
  - `ADR-0003` Dependency licence policy (allow/deny list; EPL/MPL/LGPL need approval)
- `docs/release-checks.md`: name availability as an **open** check. As of 2026-12-13, crates.io returned 404 for `heptgon`, `heptgond`, `heptgonctl` and `heptgon-core`, and GitHub has no `heptgon` user or org. That doesn't mean the names are available to register; no trademark or domain search has been done.
- `.github/ISSUE_TEMPLATE/` (bug, feature, connector request) and a PR template with a requirement-ID checklist.

### 3.3 CI (`.github/workflows/`)
- `ci.yml` on PR and push to `main`:
  - Matrix `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (how aarch64 runs depends on Q3)
  - `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`
  - `cargo-llvm-cov` report (no gate yet)
- `supply-chain.yml`: `cargo-deny` (licences, bans, advisories, sources) and `cargo-audit`, also on a weekly schedule.
- `sbom.yml`: CycloneDX SBOM via `cargo-cyclonedx`, uploaded as an artifact.
- Actions pinned by commit SHA, minimal `permissions:`, Dependabot for cargo and actions.

### 3.4 Test environment
- `testenv/compose/docker-compose.yml` with **Mosquitto 2.x**: a plain listener on host port `127.0.0.1:11883` and a TLS listener on `127.0.0.1:18883`, with a throwaway CA generated by a script (never committed). The host ports avoid 1883/8883, which other local brokers on the dev machine already use.
- `testenv/README.md`: how to start it, simulator limitations (placeholder for each connector).
- `scripts/` or a `justfile`: `fmt`, `lint`, `test`, `deny`, `testenv-up`, `testenv-down`.

## 4. Out of scope for Phase 0
Any canonical types, config parsing, MQTT clients, protocol libraries, buffer engine, REST API, packaging (systemd/OCI comes in Phase 4) and benchmarks.

## 5. Risks

| Risk | Mitigation |
|---|---|
| Company-owned open source: the legal name and any outside-contribution policy aren't final | Keep the repo private. Add a legal-name check and a DCO check to `docs/release-checks.md`. |
| macOS dev vs Linux-only target | Linux dev container is the canonical environment. Linux CI is the source of truth. |
| aarch64 CI cost or speed in a private repo | Cross-compile with `cross` or `cargo-zigbuild` for build, and QEMU only for tests (slower). |
| Choosing deps too early | Phase 0 adds only clap and tokio. Each real dependency gets an ADR in the phase that needs it. |
| Licence drift | `cargo-deny` runs in CI from day one, so failing it blocks merge. |

## 6. Acceptance tests (STOP GATE 0 evidence)
1. On Linux: `cargo build --workspace` succeeds for x86_64 and aarch64 (CI logs).
2. `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass, with exact output reported.
3. `cargo deny check` and `cargo audit` pass. The SBOM artifact is produced.
4. `heptgond --version` and `heptgonctl --version` print the workspace version.
5. `docker compose -f testenv/compose/docker-compose.yml up -d` starts. `mosquitto_sub`/`mosquitto_pub` round-trip on 11883 and 18883 (TLS) is shown.
6. Repo tree matches PRD §8. All governance files are present.
7. The report uses the required STOP GATE format.

## 7. Task list (one Conventional Commit each)
1. `chore: add docs/PRD.md and phase-0 plan` (this file)
2. `docs: add Apache-2.0 LICENSE, NOTICE and governance files`
3. `build: create Cargo workspace, toolchain pin and lint config`
4. `feat(core..connectors): add compiling crate stubs`
5. `docs(adr): ADR template and ADR-0001..0003`
6. `ci: add build/fmt/clippy/test matrix for x86_64 and aarch64`
7. `ci: add cargo-deny, cargo-audit, SBOM and Dependabot`
8. `test(testenv): add Mosquitto compose with plain and TLS listeners`
9. `docs: add CLAUDE.md, release checks, issue and PR templates`

## 8. Decisions
**Decided (2026-12-14):**
- **Q1 (C1):** Heptgon is a **GONSTERS company project**. The company is the copyright holder. The PRD's "personal/community" wording must be amended (see open follow-ups).
- **Q2 (C14):** Local development runs in a **Linux arm64 Docker dev container** (`.devcontainer/`, added in task 3). Linux CI is the source of truth.
- **Q3 (C13):** aarch64 CI uses a **cross-compiled build plus tests under QEMU**. The repo stays private for now.
- **Q4:** **One branch per phase** (`phase-0/foundation`), with small commits pushed as I go and a PR opened at the stop gate.
- **Q5:** It stays **open source under Apache-2.0**, company-owned, and will be made public at a gate you choose. When it goes public, CI can switch to the free native ARM runners.
- **Q6:** The PRD is amended to **v0.4** to reflect company ownership (done in `docs/PRD.md`, task 1).
- **Q7:** Contributions use **DCO sign-off**. `CONTRIBUTING.md` explains it, and a DCO check runs on PRs.
- **Q8:** `NOTICE` and copyright headers use **"GONSTERS"** as a placeholder. The exact registered legal name is a release check before going public.

- **Q9:** The repo goes **public once v1.0 development is complete**, not earlier. Community files stay, but they're not exercised until then.
- **Q10:** **Real-PLC testing happens after development is complete.** v1.0 still makes no hardware compatibility claims until that testing is done and documented.
- **Q11:** Reference hardware for the NFRs is a **4-core/8-GB IPC or lower spec**. The NFR-01..03 targets will be re-baselined in Phase 4 against the actual test machine.
- **Accepted recommendations:** C6 (replay always non-retained), C7 (per-point `seq` per daemon epoch), C8 (`tsrc` field), C9 (Sparkplug quality as a metric property), C10 (EPL/MPL need an ADR and approval), C11 (no write method in the SDK). They'll be formalised as ADRs in the phases that implement them.

**Open follow-ups:**
- Later phases, with recommendations already noted above: C6 replay policy, C7 seq/epoch, C8 `tsrc`, C9 Sparkplug quality, C10 EPL/MPL licences.
