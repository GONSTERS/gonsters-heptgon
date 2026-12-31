# ADR-0003: Dependency licence policy

- **Status:** Accepted
- **Date:** 2026-12-17
- **Deciders:** Heptgon maintainers
- **Requirements:** G7, PRD section 12; prompt rule 10

## Problem

Heptgon is Apache-2.0 and will be published as open source by GONSTERS. Every dependency
in the shipped binaries must be compatible with that, and the policy must be enforced
automatically rather than by memory.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Manual review | No tooling | Drifts; misses transitive dependencies |
| `cargo-deny` allow-list in CI | Enforced on every PR, including transitive deps | Occasional exceptions need config changes |

## Decision

`cargo-deny` runs in CI (`deny.toml`) on every pull request and weekly.

| Class | Examples | Policy |
|---|---|---|
| Permissive | Apache-2.0, MIT, BSD-2/3-Clause, ISC, Zlib, Unicode-3.0, CC0-1.0, BSL-1.0 | Allowed |
| Weak copyleft, file-level | **MPL-2.0, EPL-2.0** | **Blocked until an ADR is approved for the specific crate or file** |
| Weak copyleft, library-level | LGPL-2.1/3.0 (e.g. Snap7) | Blocked; needs an ADR and approval, and must be isolated (separate process or FFI crate) |
| Strong copyleft | GPL, AGPL, SSPL | Never in production dependencies |
| Unknown or no licence | | Blocked |

Known upcoming cases, each needing its own ADR before use:
- Eclipse Tahu `sparkplug_b.proto`: **EPL-2.0** (Phase 2.5).
- Rust OPC UA crates and open62541: **MPL-2.0** (Phase 3).
- Snap7: **LGPL-3.0** (Phase 3, only if no native S7 option is viable).

Other `cargo-deny` checks:
- **advisories:** RustSec vulnerabilities fail the build; unmaintained crates warn.
- **bans:** duplicate versions warn; wildcard version requirements are denied.
- **sources:** crates.io only; git dependencies are denied unless listed.

## Trade-offs and consequences

Some good libraries need an ADR before use, which slows Phase 2.5 and Phase 3 slightly
but keeps licence decisions explicit and reviewable.

**Attribution.** MIT, BSD, ISC and Apache-2.0 require their texts in a binary distribution. The
repository file `THIRD-PARTY-LICENSES` holds them; `crates/heptgon-ui/web/scripts/third-party.mjs`
writes it, CI fails when it is out of date, and every package, archive and image carries it. Until
1.4.1 the releases listed the components in the SBOM but did not carry these texts.

## Compatibility and licensing impact

Defines it. Release SBOMs (CycloneDX) list every component and licence.

## Evidence

`cargo deny check` output in the STOP GATE 0 report.
