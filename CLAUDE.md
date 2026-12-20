# CLAUDE.md

Guidance for Claude Code (and humans) working in this repository.

## Current phase

**Phase 2.5: Sparkplug B sink** (plan approved 2026-12-20, built, waiting at STOP GATE 2.5). Branch `phase-2.5/sparkplug`, PR #4, plan `docs/plans/phase-2.5.md`. Do not start Phase 3 until the gate is approved. Phases 0 (PR #1), 1 (PR #2) and 2 (PR #3, STOP GATE 2 approved 2026-12-20) are merged.
`main` is protected (required checks, PR only); merge via PR with green CI. The repository is public.

## Source of truth

- Product spec: `docs/PRD.md` (v0.4). Reference its requirement IDs (FR-*, NFR-*) in
  commits, tests and reports.
- Working rules: `HEPTGON_CLAUDE_CODE_PROMPT.md`.
- Decisions: `docs/adr/` and the "Decisions" section of each `docs/plans/phase-N.md`.

## Non-negotiables

- Plan, then wait. Every phase has a plan and a STOP GATE; never start the next phase without approval.
- Linux only (x86_64, aarch64). No Windows code. Develop in the dev container.
- Southbound is **read-only**. No write or control path anywhere; the SDK has no write method.
- JSON UNS and Sparkplug B are **separate sinks** with separate queues, encoders and lifecycles.
- Replayed samples are published **non-retained** and never overwrite newer retained state.
- No `unsafe` (workspace `forbid`) outside an approved, isolated FFI crate. No panics on expected failures.
- Dependencies must pass `cargo deny`. MPL/EPL/LGPL need an approved ADR; GPL/AGPL never.
- Never log secrets. Never commit credentials, customer data or uncleared proprietary code.
- Simulators only. Never claim real-PLC compatibility.
- Report exact commands and results. Never claim a test passed that was not run.

## Repo map

| Path | What |
|---|---|
| `crates/heptgon-core` | Canonical sample, types, quality, timestamps, hierarchy |
| `crates/heptgon-config` | YAML config, secrets, JSON Schema |
| `crates/heptgon-connector-sdk` | Connector trait, lifecycle, conformance harness |
| `crates/heptgon-buffer` | Per-sink durable queue |
| `crates/heptgon-sink-json` | JSON UNS sink |
| `crates/heptgon-mqtt` | MQTT client shared by both sinks (JSON or binary payloads, will, subscribe) |
| `crates/heptgon-sink-sparkplug` | Sparkplug B sink (`docs/sparkplug.md`, ADR-0013, ADR-0014) |
| `crates/heptgon-api` | Localhost REST management API |
| `crates/heptgon-obs` | Counters, histograms and the Prometheus text encoder |
| `crates/heptgond` | Daemon |
| `crates/heptgonctl` | CLI |
| `crates/connectors/{sim,opcua,s7,modbus,mqtt}` | Connectors (`heptgon-connector-*`) |
| `third_party/rumqttc` | Vendored, security-patched MQTT client (ADR-0004). Don't edit without updating `PATCHES.md` |
| `schemas/` | Config schema (generated, `UPDATE_SCHEMA=1`), JSON UNS v1 schemas, Sparkplug field numbers (`schemas/sparkplug/`) |
| `testenv/sparkplug` | Independent Sparkplug decoder and host simulator (Python, official Tahu definition), `run-e2e.sh` |
| `examples/` | Example configs (`sim-demo.yaml`) |
| `testenv/` | Docker Compose test environment and simulators |
| `deploy/` | systemd and container packaging (Phase 4) |
| `docs/` | PRD, ADRs, plans, quick start, config reference, operations guide, JSON UNS consumer guide, release checks |

Dependency direction is towards `heptgon-core`; see ADR-0002.

## Commands

Dev container (all Rust commands run here):

```
docker compose -f .devcontainer/compose.yml build
docker compose -f .devcontainer/compose.yml run --rm dev bash
```

Inside the container:

```
just lint      # cargo fmt --check + clippy -D warnings
just test      # cargo test --workspace
just deny      # cargo deny check
just audit     # cargo audit
just ci        # all of the above
HEPTGON_REQUIRE_BROKER=1 cargo test -p heptgond --test e2e    # needs the test broker
HEPTGON_REQUIRE_BROKER=1 cargo test -p heptgond --test chaos  # fault proxy, kill -9, overflow ... (docs/operations.md)
HEPTGON_REQUIRE_BROKER=1 cargo test -p heptgond --test chaos_sparkplug  # the same for the Sparkplug sink
HEPTGON_REQUIRE_BROKER=1 cargo test -p heptgond --test sparkplug        # e2e; on the host: testenv/sparkplug/run-e2e.sh (decoder replay)
heptgonctl validate --config examples/sim-demo.yaml
```

On the host:

```
just testenv-up     # broker on 127.0.0.1:11883 (plain) and :18883 (TLS); or: testenv/compose/gen-certs.sh && docker compose -f testenv/compose/docker-compose.yml up -d
just testenv-down
```

## Troubleshooting

- **`docker pull` hangs with no output (macOS Docker Desktop).** The `desktop` credential
  helper can block on Keychain. Pull public images with a config that has no helper:
  `mkdir -p /tmp/dockercfg && echo '{}' > /tmp/dockercfg/config.json && ln -sfn ~/.docker/cli-plugins /tmp/dockercfg/cli-plugins`,
  then prefix commands with `DOCKER_CONFIG=/tmp/dockercfg`.
- **Port clash on 1883/8883.** The test broker deliberately uses host ports 11883/18883.

## Conventions

- Rust 1.100.1 pinned (`rust-toolchain.toml`), edition 2024, resolver 3, MSRV 1.100 (ADR-0001).
- Conventional Commits with requirement IDs, small commits, every commit signed off (`git commit -s`).
- One branch per phase (`phase-N/<name>`), PR opened at the STOP GATE.
- New architecture or dependency decisions get an ADR from `docs/adr/0000-template.md`.
- Workspace lints forbid `unsafe` and deny `unwrap`/`panic!`/`todo!` in non-test code.
