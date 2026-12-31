# Vendored rumqttc: provenance and patches

| | |
|---|---|
| Upstream | https://github.com/bytebeamio/rumqtt, crate `rumqttc` |
| Upstream licence | Apache-2.0 (`LICENSE`, copied from the upstream repository root) |
| Base | `main` at `e886a788935d1b78a666b45124b9036cd6d14002` (2026-05-01), crate version 0.25.1 |
| Decision | [ADR-0004](../../docs/adr/0004-mqtt-client.md) |
| Full diff vs. base | [`heptgon-security.patch`](heptgon-security.patch) |

Each modified file says so in its first line (Apache-2.0 section 4(b)); those lines are not in
`heptgon-security.patch`.

## Why

Upstream `rumqttc` 0.25.1 (and `main`) depends on `rustls-webpki` 0.102.8, which has five
RustSec advisories (RUSTSEC-2026-0049, -0098, -0099, -0104, -0382), and on the
unmaintained `rustls-pemfile` (RUSTSEC-2025-0134). Fixes are open upstream but unmerged:
bytebeamio/rumqtt#1037 (webpki bump), #1011 and #1074 (drop rustls-pemfile).

## Changes

1. `Cargo.toml`: `rustls-webpki` 0.102.8 -> 0.103.x (same change as upstream PR #1037).
2. `Cargo.toml`, `src/tls.rs`: remove `rustls-pemfile`; parse PEM with
   `rustls::pki_types::pem::PemObject` (`CertificateDer::pem_slice_iter`,
   `PrivateKeyDer::from_pem_slice`). Accepts the same SEC1, PKCS#1 and PKCS#8 keys.
   Adds `tls::Error::Pem`.
3. Packaging only: workspace-inherited fields inlined, `publish = false`, upstream
   `examples/` and `certs/` not vendored (their `[[example]]` entries removed).

4. `src/eventloop.rs`, `src/v5/eventloop.rs`: add `EventLoop::discard_queued()`, which drops all
   queued and carried-over requests. Heptgon calls it right after a new session starts, so a
   request queued during the outage can never be sent late and confuse the match between
   broker acknowledgements and queue records (ADR-0010). Not in `heptgon-security.patch`.

5. `src/state.rs`, `src/v5/state.rs`: `MqttState::clean()` also drops the held back publish
   (`collision`) and the buffered events except received messages, and for MQTT 5 what the last
   CONNACK said (receive maximum, topic aliases). A receive maximum of 0 counts as 1.
6. `src/v5/eventloop.rs`: a keep alive given by the broker holds for that session only, and 0 is
   ignored; each flush has the connection timeout, as with 3.1.1.
7. `src/mqttbytes/v4/codec.rs`, `src/framed.rs`: a received publish over the limit is cut and
   delivered instead of ending the connection. The rest of it is read and thrown away.

8. `src/v5/state.rs`: at most 64 incoming topic aliases are stored; a broker that defines more
   gets a protocol error. Tested in the same file.

Changes 5 to 7 are tested by `crates/heptgon-mqtt/tests/no_ack.rs`.

Also: `#[allow(deprecated)]` on the two `ClientConfig::builder()` calls (`src/tls.rs`, `src/lib.rs`).
CI builds with `RUSTFLAGS=-D warnings`, which applies to path dependencies. Heptgon installs the
`ring` provider process-wide, so `builder()` is the intended call. Not in `heptgon-security.patch`.

`src/` is otherwise byte-identical to upstream `main` at the base commit, apart from changes 4 to 8
and the `#[allow(deprecated)]` lines.

## Verification (2026-12-18, Linux aarch64 dev container)

- Upstream lib tests: `cargo test -p rumqttc --lib`: 73 passed, 0 failed.
- `cargo audit` on a consumer crate using this copy: 0 vulnerabilities, 0 warnings.
- Live TLS against `testenv` Mosquitto (port 18883): correct CA -> publish/subscribe
  round-trip ok; wrong CA -> rejected with `invalid peer certificate: UnknownIssuer`.

## Verification of change 8 (2026-12-29, Linux aarch64 dev container)

- A copy of this directory as its own workspace, with the root `Cargo.lock`:
  `cargo test --lib`: 74 passed, 0 failed.

## Update procedure

1. When upstream releases a version containing both fixes, delete this directory and
   the `[patch.crates-io]` entry in the root `Cargo.toml`, and update ADR-0004.
2. To rebase onto a newer upstream commit: re-apply `heptgon-security.patch`, refresh
   this file (base commit, verification), and run the CI test that exercises this crate.
