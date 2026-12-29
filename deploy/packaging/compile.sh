#!/usr/bin/env bash
# Release build of the three binaries against the glibc of Debian bookworm, into target/release
# (NFR-06). Built on a newer system, the packages would need a newer glibc than bookworm has: a
# program that starts other programs (the plugin host) links symbols of glibc 2.39 when it can.
# The pages of heptgon-ui must be built first.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
docker run --rm -v "$root:/src" -w /src -e HEPTGON_UI_REQUIRE_WEB=1 rust:1.100.1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a bash -c '
  set -euo pipefail
  cargo build --release --locked -p heptgond -p heptgonctl
  # on its own: in one build, cargo would give heptgond the features that only heptgon-ui needs
  cargo build --release --locked -p heptgon-ui
  # on its own too, for the same reason
  cargo build --release --locked -p heptgon-plugin-sql
  chown -R '"$(id -u):$(id -g)"' target
'
