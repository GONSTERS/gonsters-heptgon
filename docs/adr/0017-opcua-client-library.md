# ADR-0017: OPC UA client library

- **Status:** Accepted 2026-12-20 under Q-P3-1 (Phase 3 plan approved; the MPL-2.0 licence exception below is called out in the STOP GATE 3 report for the maintainer to confirm or reverse)
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C06 (OPC UA), FR-C04 (push), FR-C05, FR-M07 (read-only), NFR-06. Related: ADR-0003 (licences), ADR-0015

## Problem

The OPC UA connector needs a client with secure channels (Basic256Sha256, sign and sign-and-encrypt), a trust store,
anonymous, user name and certificate login, Read, Browse and monitored items. Writing an OPC UA stack ourselves is out of
scope. The rules: no `unsafe` of ours outside an approved isolated FFI crate; MPL-2.0 needs an approved ADR; the call surface
must stay Read, Browse, CreateSubscription, CreateMonitoredItems, Publish and session setup, with **no Write and no Call**.

## Alternatives considered

| Option | Licence | Pure Rust | Notes |
|---|---|---|---|
| A. `async-opcua` 0.20 (client crates only) | MPL-2.0 | yes | Async (tokio), maintained by the FreeOpcUa organisation, fork of the older `opcua` crate. 0.20.0 is current. |
| B. `opcua` 0.12 | MPL-2.0 | yes | The original crate, synchronous, superseded by A. Not evaluated further. |
| C. `open62541` 0.12 (bindings to the C library) | MPL-2.0 (crate and C library) | no | Needs the C library, `bindgen` and an `unsafe` FFI crate that CLAUDE.md requires to be approved and isolated. Not built in the spike: option A met every criterion, which was the condition in Q-P3-1 for stopping at pure Rust. |
| D. Write our own client | ours | yes | Months of work for secure channels and subscriptions; the cryptography is the risky part. Rejected. |

## Spike (what was run)

A throwaway program (not committed; `~/scratchpad/spike-opcua`) used `async-opcua` 0.20.0 with `default-features = false,
features = ["client"]` against the project's `asyncua` test server (`testenv/simulators/opcua`), anonymous endpoint on 14840
and the secure endpoint on 14841, with throwaway certificates from `testenv/simulators/gen-opcua-certs.sh`.

| Check | Result |
|---|---|
| Anonymous, security None: connect, Read, Browse, monitored item | OK. Read gave `Float(3.5)`, status Good, source and server timestamp both present. Browse of `Plant` returned `Temp, Counter, Flag, Name, Array, Fixed`. Monitored item `Temp` gave 4 data changes in 3 s at 200 ms publishing. |
| Basic256Sha256 + SignAndEncrypt, trusted certificates both ways | OK (same read, browse, 4 data changes) |
| Basic256Sha256 + Sign | OK |
| Client certificate not trusted by the server | Session refused: `BadCertificateUntrusted`. Fails closed. |
| Server certificate not in the client trust store | Session refused: `BadCertificateUntrusted`. Fails closed. |
| Server certificate whose application URI does not match | Refused: `BadCertificateUriInvalid` (found because the first test server did not set its URI; the client checks it) |

Dependency check on the spike's lock file (190 crates; client-only):

- `cargo deny check licenses` with the repository's `deny.toml`: only the seven `async-opcua*` crates are rejected, all
  MPL-2.0. Every other crate is Apache-2.0, MIT, BSD, Unicode-3.0, Zlib, BSL-1.0 or Unlicense (already allowed or alternative-licensed).
  `cargo deny check advisories bans sources`: ok.
- `cargo audit`: one warning, `RUSTSEC-2026-0543`, `chrono` is unmaintained (no vulnerability; `chrono` is a transitive
  dependency of `async-opcua-types`). `chrono` is not in our lock file today.
- Source check: none of `async-opcua-client`, `-core`, `-types`, `-nodes`, `-crypto` contains `unsafe` code (the two grep hits
  in `-crypto` are a log message). The cryptography is the pure Rust RustCrypto family (`rsa`, `sha2`, `aes`), no OpenSSL.
- A release build of the spike (with tokio and a logger) is 15 MB.

Prototype limits found: the library's own trust store is a directory layout (`own/cert.der`, `private/private.pem`,
`trusted/CN_<name> [<sha1 thumbprint>].der`), and a trusted server certificate must be stored under that exact file name.
Our config has `client_certificate`, `private_key` and `trust_store` (certificates in PEM or DER). The connector therefore
does not use the library's directory store. It reads the files at start, gives the library the client identity in memory
and installs its own certificate validator that accepts only server certificates whose SHA-256 fingerprint is in
`trust_store` (and checks validity time, host name and application URI). `trust_server_certs` stays `false`. The private key
must be an unencrypted PEM file (the library reads no other form), so there is no passphrase option; protect the file with
file permissions.

## Decision

Option A: `async-opcua` 0.20 with only the client feature, pinned to a minor version (`0.20`), and used by the
`heptgon-connector-opcua` crate only. Consequences of that decision:

1. **MPL-2.0 exception.** `deny.toml` gets a `licenses.exceptions` entry for the `async-opcua*` crates (and only those), with a
   comment pointing here. MPL-2.0 is file-level copyleft: we use the crates unmodified from crates.io, so the obligation is to
   keep their licence text and make their source available (their source is public and the release notes link it). If we ever
   modify one of those files, that file's changes are published under MPL-2.0. No Heptgon source file becomes MPL.
2. **Advisory.** `.cargo/audit.toml` ignores `RUSTSEC-2026-0543` (chrono unmaintained, transitive). It is reviewed when
   `async-opcua` updates or at the next Phase review, whichever is first, and removed as soon as the dependency moves off chrono.
   Nothing else is ignored; `cargo audit --deny warnings` stays on in CI.
3. **Read-only by construction.** The connector wraps the library in one small module that exposes exactly: connect,
   read, browse, create subscription, create monitored items, delete subscription, disconnect. It never calls `write`,
   `call`, `add_nodes` or `delete_nodes`. A test greps the connector source for those calls, and the test server logs every
   Write and Call service request so the end-to-end tests can fail on one (plan 6.5).
4. **No FFI.** No approved FFI crate is needed. If a later library problem forces option C, that needs its own ADR first.

## Trade-offs and consequences

- A young, community-maintained library (0.20) with one main upstream; interoperability beyond the `asyncua` test server is
  **not shown** (documented in `docs/connectors/opcua.md`). Pinning the minor version limits surprise; upgrades are deliberate.
- About 60 more crates in the lock file (chrono, rsa, rustix 0.38 next to our 1.x, and others) and a larger binary.
- The pinned-fingerprint validator is extra code (`trust.rs`); it keeps our config simple and fails closed.
- Security-policy coverage: Basic256Sha256 shown in the spike. Other policies the library offers are listed as untested until a test covers them.

## Compatibility and licensing impact

New dependency family under MPL-2.0 (this ADR is the approval the rules require) and one audit ignore. No change to config
(ADR-0016 already defines the `opcua:` block), wire format or disk format.
