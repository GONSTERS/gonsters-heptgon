# ADR-0001: Rust toolchain, edition and MSRV policy

- **Status:** Accepted
- **Date:** 2026-12-17
- **Deciders:** Heptgon maintainers
- **Requirements:** NFR-06, NFR-07; prompt rules 5 and 6

## Problem

The workspace needs a reproducible compiler across developer machines and CI, a
language edition, and a minimum supported Rust version (MSRV) for downstream builders.
The developer workstation is macOS arm64, but Heptgon targets Linux only.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Floating `stable` | Always current | Builds change without a commit; clippy lints shift under CI |
| Pinned stable + MSRV equal to the pinned minor | Reproducible; one toolchain to test | Downstream builders need a recent compiler |
| Pinned stable + older MSRV tested in CI | Wider compatibility | Extra CI job; restricts dependency versions |

## Decision

- Pin the toolchain in `rust-toolchain.toml` (currently **1.100.1**) with rustfmt, clippy
  and llvm-tools, plus the `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` targets.
- Use **edition 2024** and Cargo **resolver 3**.
- Until v1.0, `rust-version` (MSRV) equals the pinned minor (**1.100**). An older MSRV
  will be reconsidered at the release-candidate phase if packagers need it.
- Toolchain bumps are their own commit (`build: bump Rust to X.Y.Z`) and must pass full CI.
- Local development runs in the Linux dev container (`.devcontainer/`), built from the
  official `rust:<pinned>-slim-bookworm` image and running as a non-root user. Linux CI
  is the source of truth; native macOS builds are not supported.

## Trade-offs and consequences

- Reproducible builds and lint results; dependency updates are deliberate.
- Contributors must use Docker or a Linux machine.
- A recent MSRV may lock out older distribution compilers; acceptable before v1.0 since
  we ship binaries and container images.

## Compatibility and licensing impact

None for wire contracts. The Rust toolchain is MIT/Apache-2.0.

## Evidence

Dev container and CI build results are recorded in the Phase 0 STOP GATE report.
