# ADR-0048: Coverage-guided fuzzing with a nightly toolchain outside the product build

- **Status:** Accepted
- **Date:** 2026-12-28
- **Deciders:** maintainer
- **Requirements:** NFR-06 (security), FR-C01 (connectors handle bad input)

## Problem

Seventeen connectors parse bytes that a device or another program sends. Property tests feed them
random input, but random input rarely gets past a length, type or CRC check. Coverage-guided
fuzzing does. It needs libFuzzer and therefore a nightly Rust toolchain, while the product is
pinned to stable 1.100.1 (ADR-0001).

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. `cargo-fuzz` in `fuzz/`, outside the workspace, nightly in its own image | standard tool; product build unchanged | a second toolchain and lock file to keep |
| B. AFL (`cargo-afl`) on stable | no nightly | slower set-up, forks per input, less common |
| C. Only more property tests | nothing new | no coverage feedback |

## Decision

A. `fuzz/` is excluded from the workspace and holds one target per decoder. Each connector offers
its entry points in `src/fuzz.rs`, compiled only for `cfg(fuzzing)` or tests, so the product
binaries do not contain them. A smoke test per crate runs them on stable, so they cannot rot.
`fuzz/run.sh` builds `heptgon-fuzz:local` (the dev image plus a dated nightly and a pinned
`cargo-fuzz`) and runs every target for the given time. Nightly is used for fuzzing only.

## Trade-offs and consequences

Fuzzing is run by hand, not in CI. Stateful session logic and the async readers in `link.rs` are
not covered. `fuzz/Cargo.lock` is separate and can drift from the root lock file.

## Compatibility and licensing impact

No change to configuration, wire contracts or shipped dependencies. `libfuzzer-sys` is
`(MIT OR Apache-2.0) AND NCSA`; it is linked only into the fuzz binaries, which are not
distributed, so `deny.toml` is unchanged.

## Evidence

`FUZZ_NETWORK=host fuzz/run.sh 60` on 2026-12-28 (Docker Desktop, aarch64): all 17 targets ran
60 seconds each, about 101 million executions in total, with no crash, timeout or memory limit hit.
This is a short run, not proof that the decoders are free of defects.
