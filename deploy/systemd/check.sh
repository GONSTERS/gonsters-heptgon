#!/usr/bin/env bash
# Verifies the unit and prints the sandbox exposure score. Runs in a Debian container; no systemd boot needed.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
docker run --rm -v "$here:/d:ro" debian:bookworm-slim bash -c '
  set -e
  apt-get update -qq >/dev/null && apt-get install -y -qq systemd procps >/dev/null 2>&1
  cp /d/heptgond.service /tmp/heptgond.service
  # verify wants the executable and the user to exist
  install -D /bin/true /usr/bin/heptgond
  useradd -r -s /usr/sbin/nologin heptgon
  systemd-analyze verify /tmp/heptgond.service
  echo "verify: ok"
  systemd-analyze security --no-pager /tmp/heptgond.service 2>&1 | tail -4 || true
  echo "(the security score needs systemd as PID 1; on a host: systemd-analyze security heptgond.service)"
'
