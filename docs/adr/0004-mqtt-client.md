# ADR-0004: MQTT client library

- **Status:** Accepted (2026-12-18). The provider and API-surface details are confirmed during Phase 1 and reviewed at STOP GATE 1.
- **Date:** 2026-12-18
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-J01 (MQTT 3.1.1/5, QoS 0/1, TLS, auth, reconnect), FR-J06 (LWT), FR-S01..S03 (Sparkplug sink reuses the client), FR-M05 (TLS), NFR-07 (security checks)

## Problem

Both northbound sinks need an async MQTT client for Tokio that supports MQTT 3.1.1 and 5
(decision Q-P1-1), TLS without OpenSSL, last-will messages, QoS 0/1, and reconnect.

The dependency audit on 2026-12-18 found two problems with `rumqttc` 0.25.1, the most widely
used option and the release that is current on crates.io:

- **Vulnerable TLS dependency.** It depends on `rustls-webpki` 0.102.8, which has five RustSec
  advisories in certificate verification (RUSTSEC-2026-0049, -0098, -0099, -0104, -0382).
- **Unmaintained dependency.** It depends on `rustls-pemfile` (RUSTSEC-2025-0134).

In the `rumqttc` source, the old `rustls-webpki` only supplies an error type; certificate
verification goes through `rustls` 0.23, which uses the fixed `rustls-webpki` 0.103.x. The
advisories are therefore probably not reachable. This is not proven, though, and
`cargo audit` fails either way.

Upstream fixes exist but are unmerged: bytebeamio/rumqtt#1037 (webpki bump, open since
2026-10), and #1011 and #1074 (drop `rustls-pemfile`). Upstream activity is low: one commit
to `main` in 2026.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| `rumqttc` from crates.io, unpatched | No maintenance for us | Fails `cargo audit` (5 vulnerabilities, 1 unmaintained). We'd need audit exceptions for TLS code. Rejected. |
| Wait for upstream release | No fork | No timeline. The fix PRs have been open 2–12 months. Blocks Phase 1. |
| Fork `rumqttc` in the GONSTERS org as a git dependency | Easy to sync with upstream | `deny.toml` must allow git sources. CI needs access to a private fork. Two repositories to maintain. |
| **Vendored, patched `rumqttc` via `[patch.crates-io]`** | Fix applied today. Build is reproducible and in-repo. No git sources. Small diff (+16/−28 lines). | We maintain the patch until upstream releases. Upstream maintenance risk remains. |
| Another Rust client (for example `ntex-mqtt`) | Possibly better maintained | `ntex-mqtt` uses the ntex runtime rather than Tokio. Other candidates are not yet evaluated for MQTT 5, LWT and TLS parity. |
| `paho-mqtt` | Mature | C FFI plus EPL-2.0. Rejected under ADR-0003 and prompt rule 5. |

## Decision

- Use **`rumqttc`, vendored in `third_party/rumqttc`** and wired in through `[patch.crates-io]` in
  the root `Cargo.toml`.
- The vendored copy is upstream `main` at `e886a78` with:
  - the `rustls-webpki` bump to 0.103.x (as in upstream PR #1037)
  - PEM parsing switched from `rustls-pemfile` to `rustls::pki_types::pem` (our change)
- Provenance, the full diff and the update procedure are in `third_party/rumqttc/PATCHES.md`.
  Attribution is in `NOTICE`.
- Depend on it with **default features off** (`use-rustls-no-provider`), so the `aws-lc-rs`/`aws-lc-sys`
  C build is not pulled in implicitly. The rustls crypto provider (`ring` is preferred for
  simpler aarch64 cross-builds) is selected explicitly in Phase 1.
- Heptgon code uses the client **only through a small internal trait** in the sink layer. Both the
  JSON and Sparkplug sinks use it, and it covers both MQTT 3.1.1 (`rumqttc`) and MQTT 5
  (`rumqttc::v5`). The library can then be replaced without touching sink logic.
- The vendored directory is excluded from the workspace, so our lints don't apply to upstream
  code. CI runs its upstream unit tests.

## Trade-offs and consequences

- `cargo audit` and `cargo deny` stay clean, and TLS verification uses the maintained rustls stack.
- We own a fork-in-place. Each upstream release must be checked. Once a release contains both
  fixes, delete `third_party/rumqttc` and the patch entry.
- Upstream maintenance is a standing risk. Phase 1 adds a short comparison of maintained
  alternatives to the STOP GATE 1 report. If a better-maintained client with MQTT 3.1.1 and 5
  support, LWT and rustls exists, this ADR is superseded.
- Contributing the PEM change upstream (or supporting PR #1037/#1074) is desirable. It is a
  public action, so it needs maintainer approval first.

## Compatibility and licensing impact

- `rumqttc` is Apache-2.0, the same licence as Heptgon. The modified-file notice is in
  `PATCHES.md`, and `NOTICE` records the inclusion.
- No change to the JSON UNS or Sparkplug wire contracts.

## Evidence

Verified 2026-12-18 in the Linux aarch64 dev container:

| Check | Before | After patch |
|---|---|---|
| `cargo audit` (consumer crate) | 5 vulnerabilities, 1 unmaintained warning | 0 findings (71 crates) |
| `rustls-webpki` version | 0.102.8 | 0.103.17 |
| `rustls-pemfile` | present | removed |
| `cargo test -p rumqttc --lib` | – | 73 passed, 0 failed |
| TLS publish/subscribe against `testenv` Mosquitto (18883), correct CA | – | round-trip ok |
| Same, wrong CA | – | rejected: `invalid peer certificate: UnknownIssuer` |
| `cargo deny check licenses` | ok | ok |
