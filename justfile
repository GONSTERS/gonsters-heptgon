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

# The pages of heptgon-ui; a cargo build after it embeds them.
[working-directory: 'crates/heptgon-ui/web']
web-build:
    npm ci --ignore-scripts
    npm run build

# What the CI job `web` runs. `npm test` also refuses markup that the security policy forbids.
[working-directory: 'crates/heptgon-ui/web']
web-ci:
    npm ci --ignore-scripts
    node scripts/licenses.mjs
    npm audit --audit-level=high
    npm run check
    npm test
    npm run build

# Rewrites THIRD-PARTY-LICENSES after a change of a lockfile. Needs cargo and `npm ci`.
[working-directory: 'crates/heptgon-ui/web']
third-party:
    node scripts/third-party.mjs

# The pages in a browser against the real services; needs the test broker. The dev image has no browser.
# Once, in crates/heptgon-ui/web: `npx playwright install --only-shell chromium`, and as root `npx playwright install-deps chromium`.
ui-e2e: web-build
    HEPTGON_UI_REQUIRE_WEB=1 cargo build -p heptgond -p heptgon-ui --locked
    cd crates/heptgon-ui/web && npm run e2e

# Run on the host, not in the dev container.
testenv-up:
    testenv/compose/gen-certs.sh
    docker compose -f testenv/compose/docker-compose.yml up -d --wait

testenv-down:
    docker compose -f testenv/compose/docker-compose.yml down
