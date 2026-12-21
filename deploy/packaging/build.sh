#!/usr/bin/env bash
# Builds the .deb and .rpm for the architecture of the Docker engine (native build, no emulation).
# Output: dist/*.deb dist/*.rpm. cargo-deb and cargo-generate-rpm are build tools, not dependencies.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p "$root/dist"
docker run --rm -v "$root:/src" -w /src -e CARGO_TARGET_DIR=/tmp/target rust:1.100.1-slim-bookworm bash -c '
  set -euo pipefail
  apt-get update -qq >/dev/null
  apt-get install -y -qq --no-install-recommends curl ca-certificates dpkg-dev binutils lintian >/dev/null 2>&1
  curl -L --proto "=https" --tlsv1.2 -sSf https://raw.githubusercontent.com/cargo-bins/cargo-binstall/main/install-from-binstall-release.sh | bash >/dev/null
  cargo binstall -y --locked cargo-deb@3 cargo-generate-rpm >/dev/null 2>&1 || cargo binstall -y cargo-deb cargo-generate-rpm
  cargo build --release --locked -p heptgond -p heptgonctl
  # the asset paths are relative to the workspace root and to the crate; point both at the shared target dir
  mkdir -p target/release && cp /tmp/target/release/heptgond /tmp/target/release/heptgonctl target/release/
  cargo deb --no-build --no-strip -p heptgond -o dist/
  cargo generate-rpm -p crates/heptgond -o dist/
  chown -R '"$(id -u):$(id -g)"' dist target 2>/dev/null || true
'
ls -l "$root/dist"
