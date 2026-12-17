# Contributing to Heptgon

Thank you for your interest. Heptgon is a GONSTERS company-owned open-source project
under the Apache License 2.0. The repository is private until v1.0 development is complete.

## Before you start

- Read [`docs/PRD.md`](docs/PRD.md). It is the product specification, and every change
  should trace back to one of its requirement IDs (for example `FR-J05` or `NFR-04`).
- Architecture decisions go in [`docs/adr/`](docs/adr/) using
  [`0000-template.md`](docs/adr/0000-template.md).
- Out of scope for v1.0: device write-back or control, a web UI, a historian or other
  UNS consumer, and Windows support.

## Developer Certificate of Origin (DCO)

Every commit must be signed off, certifying the
[Developer Certificate of Origin 1.1](https://developercertificate.org/):

```
git commit -s -m "feat(sink-json): publish node status LWT (FR-J06)"
```

This adds `Signed-off-by: Your Name <you@example.com>` to the commit. Commits without
it cannot be merged.

## Commit messages

Use [Conventional Commits](https://www.conventionalcommits.org/) and reference
requirement IDs in the body or subject:

```
feat(buffer): add drop-oldest overflow policy (FR-R01)
```

Types: `feat`, `fix`, `docs`, `test`, `refactor`, `perf`, `build`, `ci`, `chore`.
Keep commits small and focused.

## Development environment

Heptgon targets Linux only. Use the dev container:

```
docker compose -f .devcontainer/compose.yml run --rm dev bash
```

Or open the folder with any Dev Containers-compatible editor.

Before opening a pull request, run inside the container:

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

## Rules for code

- Rust stable, Tokio, bounded channels. No dynamic loading of Rust ABI plugins.
- `unsafe` is forbidden outside dedicated, isolated FFI crates.
- Do not panic on expected runtime failures; return typed errors.
- Southbound connectors are read-only. Do not add write or control paths.
- Never log secrets.
- New dependencies must pass `cargo deny`. GPL/AGPL dependencies are not accepted;
  LGPL, MPL and EPL dependencies need an ADR and maintainer approval first.
- Do not commit credentials, customer data, customer configurations, or proprietary
  code or assets not cleared for Apache-2.0 release.

## Hardware claims

Tests run against simulators. Do not state that Heptgon works with a specific PLC
unless you have tested it on real hardware and documented the setup.

## Pull requests

Fill in the PR template, including the requirement IDs covered and the exact commands
you ran. CI must be green.
