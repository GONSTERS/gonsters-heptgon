# Vendored tiberius: provenance and patches

| | |
|---|---|
| Upstream | https://github.com/prisma/tiberius, crate `tiberius` |
| Upstream licence | MIT OR Apache-2.0 (`LICENSE-MIT.txt`, `LICENSE-APACHE.txt`) |
| Base | crates.io release 0.13.0 |
| Decision | [ADR-0055](../../docs/adr/0055-sql-server-driver.md) |
| Full diff vs. base | [`heptgon-ring.patch`](heptgon-ring.patch) |

Each modified file says so in its first line (Apache-2.0 section 4(b)).

## Why

Its `rustls` feature pulls `tokio-rustls` with default features, which brings `aws-lc-rs`, and it
falls back to that provider. Heptgon uses `ring` only.

## Changes

1. `Cargo.toml`: `tokio-rustls` without default features, with `ring`, `logging` and `tls12`.
2. `src/client/tls_stream/rustls_tls_stream.rs`: the fallback provider is `ring`.
3. Packaging only: `publish = false`, no `dev-dependencies`, only `src`, the licences and the
   README vendored.

## Updating

Copy the new release, apply `heptgon-ring.patch`, and check `cargo tree -i aws-lc-sys` finds
nothing.
