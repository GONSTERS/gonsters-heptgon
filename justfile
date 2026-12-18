# Run inside the dev container: docker compose -f .devcontainer/compose.yml run --rm dev bash

default:
    @just --list

fmt:
    cargo fmt --all

lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings

test:
    cargo test --workspace --locked

deny:
    cargo deny check

audit:
    cargo audit --deny warnings

coverage:
    cargo llvm-cov --workspace --locked --summary-only

sbom:
    cargo cyclonedx --format json --all-features

# Everything CI runs on x86_64 (aarch64 runs in CI under QEMU).
ci: lint test deny audit

# Run on the host, not in the dev container.
testenv-up:
    testenv/compose/gen-certs.sh
    docker compose -f testenv/compose/docker-compose.yml up -d --wait

testenv-down:
    docker compose -f testenv/compose/docker-compose.yml down
