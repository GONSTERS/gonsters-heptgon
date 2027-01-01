# ADR-0055: SQL Server output with a vendored tiberius that uses ring

- **Status:** Accepted
- **Date:** 2026-12-31
- **Deciders:** maintainer
- **Requirements:** NFR-06

## Problem

Users want samples in Microsoft SQL Server. A driver is needed; `deny.toml` and the rule of one
TLS provider (`ring`, no `aws-lc`) apply.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| `tiberius` 0.12 | on crates.io | its rustls has open advisories |
| `tiberius` 0.13 | current rustls, clean audit | forces `aws-lc-rs` as a second provider, a C build |
| `tiberius` 0.13, vendored with `ring` | one provider | we keep a small patch |
| Our own TDS client | no dependency | large and easy to get wrong |

## Decision

Vendor `tiberius` 0.13.0 in `third_party/tiberius` with `tokio-rustls` on `ring`
(`PATCHES.md`), used through `[patch.crates-io]`.

A batch is sent as one JSON parameter read with `openjson`, so it is not bound by the limit of
2100 parameters. A replay is ignored by a unique index with `ignore_dup_key = on`. TLS is required
unless `sslmode=disable`; client certificates are not offered.

## Trade-offs and consequences

New releases have to be copied and patched by hand. Drop the copy when upstream lets the caller
choose the provider.

## Compatibility and licensing impact

MIT OR Apache-2.0. New sink type `mssql`; no change to other contracts.

## Evidence

The workspace lock file has no `aws-lc` package. `crates/heptgon-sink-mssql/tests/server.rs`
passed against SQL Server 2022 (amd64 image, emulated on arm64), without TLS and with a test CA;
a CA that did not sign the certificate was refused.
