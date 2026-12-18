# ADR-0002: Workspace layout and crate boundaries

- **Status:** Accepted
- **Date:** 2026-12-17
- **Deciders:** Heptgon maintainers
- **Requirements:** G1, PRD sections 4.1, 4.2 and 8

## Problem

Heptgon must let new connectors and sinks be added without changing the core pipeline
(G1), keep the JSON and Sparkplug B sinks independent (FR-S06), and keep FFI or
copyleft-licensed code isolated if it is ever needed.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| One crate with modules | Simple | No enforced boundaries; every dependency (including FFI) reaches everything |
| Workspace of focused crates (PRD section 8) | Enforced dependency direction; per-crate licence and `unsafe` policy; parallel builds | More `Cargo.toml` files |
| Dynamically loaded plugins | Third-party binaries | Rust has no stable ABI; prohibited by prompt rule 5 |

## Decision

A single Cargo workspace following PRD section 8:

| Crate | Role | May depend on |
|---|---|---|
| `heptgon-core` | Canonical types, quality, timestamps, hierarchy | std plus small utility crates only |
| `heptgon-config` | YAML model, secrets, schema | core |
| `heptgon-connector-sdk` | Connector trait, lifecycle, conformance harness | core |
| `heptgon-buffer` | Per-sink durable queue | core |
| `heptgon-sink-json` | JSON UNS sink | core, buffer |
| `heptgon-sink-sparkplug` | Sparkplug B sink | core, buffer |
| `heptgon-api` | REST management API | core, config |
| `heptgon-connector-*` (`crates/connectors/*`) | One connector each | core, connector-sdk |
| `heptgond` | Daemon wiring everything together | all of the above |
| `heptgonctl` | CLI talking to the API | config (for offline validate) |

Rules:
- Dependencies point **towards** `heptgon-core`. Sinks never depend on connectors, and
  connectors never depend on sinks; the two sinks never depend on each other.
- `unsafe_code = "forbid"` workspace-wide. A future FFI crate needs its own ADR and
  overrides the lint locally.
- The connector SDK has **no write method** (prompt rule 7, FR-M07). `write` exists only
  as a reserved capability flag that configuration validation rejects.
- Out-of-process connectors (FR-C07, P1) will use a versioned gRPC protocol, not
  dynamic library loading.
- All crates have `publish = false` until a crates.io publishing decision is made.

## Trade-offs and consequences

More crates to maintain, but enforced boundaries keep licences and `unsafe` isolated and
let a sink or connector be replaced without touching the others.

## Compatibility and licensing impact

Crate names are prefixed `heptgon-`. Name availability on crates.io is an open release
check (`docs/release-checks.md`).

## Evidence

`cargo build --workspace` of the Phase 0 stubs, recorded in the STOP GATE 0 report.
