## Summary

<!-- What changed and why. -->

## Requirements

<!-- PRD requirement IDs covered, e.g. FR-J05, NFR-04. -->

## Evidence

<!-- Exact commands run and their results. Do not claim tests that were not run. -->

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo deny check`
- [ ] Integration tests (list):

## Checklist

- [ ] Every commit is signed off (DCO)
- [ ] ADR added or updated for architecture or dependency decisions
- [ ] No device write or control path added
- [ ] No secrets in logs, errors or test fixtures
- [ ] Docs updated
