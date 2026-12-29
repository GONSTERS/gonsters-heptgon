#!/usr/bin/env bash
# Builds the .deb and .rpm of heptgon and heptgon-ui for the architecture of the Docker engine (native build, no emulation).
# Output: dist/*.deb dist/*.rpm. cargo-deb and cargo-generate-rpm are build tools, not dependencies.
# DOCKER_RUN_ARGS="--cpus 4 -e CARGO_BUILD_JOBS=4" limits the build.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p "$root/dist"
# The pages of heptgon-ui, from the pinned Node.js image of the Dockerfile.
web="$root/crates/heptgon-ui/web/dist"
rm -rf "$web"
docker build -f "$root/deploy/containers/Dockerfile" --target web-files --output "type=local,dest=$web" "$root"
# shellcheck disable=SC2086
docker run --rm ${DOCKER_RUN_ARGS:-} -v "$root:/src" -w /src -e CARGO_TARGET_DIR=/tmp/target rust:1.100.1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a bash -c '
  set -euo pipefail
  apt-get update -qq >/dev/null
  apt-get install -y -qq --no-install-recommends curl ca-certificates dpkg-dev binutils lintian >/dev/null 2>&1
  curl -L --proto "=https" --tlsv1.2 -sSf https://raw.githubusercontent.com/cargo-bins/cargo-binstall/main/install-from-binstall-release.sh | bash >/dev/null
  cargo binstall -y --locked cargo-deb@3 cargo-generate-rpm >/dev/null 2>&1 || cargo binstall -y cargo-deb cargo-generate-rpm
  cargo build --release --locked -p heptgond -p heptgonctl
  # on its own: in one build, cargo would give heptgond the features that only heptgon-ui needs
  HEPTGON_UI_REQUIRE_WEB=1 cargo build --release --locked -p heptgon-ui
  cargo build --release --locked -p heptgon-plugin-sql
  # the asset paths are relative to the workspace root and to the crate; point both at the shared target dir
  mkdir -p target/release && cp /tmp/target/release/{heptgond,heptgonctl,heptgon-ui,heptgon-plugin-sql} target/release/
  for crate in heptgond heptgon-ui; do
    cargo deb --no-build --no-strip -p "$crate" -o dist/
    cargo generate-rpm -p "crates/$crate" -o dist/
  done
  chown -R '"$(id -u):$(id -g)"' dist target 2>/dev/null || true
'
ls -l "$root/dist"
