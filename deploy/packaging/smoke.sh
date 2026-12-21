#!/usr/bin/env bash
# Installs the packages in clean containers and checks the result (NFR-06).
# Needs dist/*.deb and dist/*.rpm (deploy/packaging/build.sh).
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
deb="$(ls "$root"/dist/*.deb | head -1)"; rpm="$(ls "$root"/dist/*.rpm | head -1)"

check='
  set -e
  id heptgon | grep -q "uid=" && echo "user: $(id heptgon)"
  test "$(stat -c %a /var/lib/heptgon)" = 700 && echo "state dir: 0700"
  test -x /usr/bin/heptgond && test -x /usr/bin/heptgonctl && echo "binaries: ok"
  heptgond --version && heptgonctl --version
  heptgonctl validate /etc/heptgon/heptgon.yaml.example
  test -f /usr/lib/systemd/system/heptgond.service && echo "unit: installed"
  test -f /etc/heptgon/heptgon.yaml && { echo "FAIL: package must not create the real config"; exit 1; } || echo "real config not created: ok"
  # runs as the service user, not root, and stops on SIGTERM (no systemd needed)
  runuser -u heptgon -- env STATE_DIRECTORY=/var/lib/heptgon heptgond --config /etc/heptgon/heptgon.yaml.example --log-format json >/tmp/run.log 2>&1 &
  sleep 4
  pkill -TERM -x heptgond || { echo "FAIL: the daemon is not running"; cat /tmp/run.log; exit 1; }
  sleep 2
  grep -q "SIGTERM received" /tmp/run.log && echo "clean stop on SIGTERM: ok" || { echo "FAIL: no clean stop"; cat /tmp/run.log; exit 1; }
'
echo "== deb on debian:bookworm-slim"
docker run --rm -v "$deb:/p/heptgon.deb:ro" debian:bookworm-slim bash -c "
  apt-get update -qq >/dev/null && apt-get install -y -qq procps /p/heptgon.deb >/dev/null 2>&1 || { apt-get install -y /p/heptgon.deb; exit 1; }
  $check"
echo "== rpm on fedora:latest"
docker run --rm -v "$rpm:/p/heptgon.rpm:ro" fedora:latest bash -c "
  dnf install -y -q procps-ng util-linux /p/heptgon.rpm >/dev/null 2>&1 || { dnf install -y /p/heptgon.rpm; exit 1; }
  $check"
echo "PACKAGES OK"
