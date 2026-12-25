#!/usr/bin/env bash
# Verifies the units and prints the sandbox exposure score. Runs in a Debian container; no systemd boot needed.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"

# heptgon-ui must not have a wider sandbox than heptgond.
sandbox() { sed -n '/^# Least privilege/,/^\[Install\]/{/^[A-Z]/p;}' "$1"; }
[ -n "$(sandbox "$here/heptgond.service")" ]
diff <(sandbox "$here/heptgond.service") <(sandbox "$here/heptgon-ui.service") \
  || { echo "FAIL: heptgon-ui.service has another sandbox than heptgond.service"; exit 1; }
echo "same sandbox options: ok"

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

  # The same with the files of the package heptgon-ui. A misspelled option is only a warning, so any output fails.
  install /bin/true /usr/bin/heptgon-ui
  systemd-sysusers /d/heptgon-ui.sysusers
  id heptgon-ui
  install -D -m 644 /d/heptgond-ui-token.conf /etc/systemd/system/heptgond.service.d/ui-token.conf
  cp /d/heptgond.service /d/heptgon-ui.service /d/heptgon-first-run.path /d/heptgon-first-run.service /etc/systemd/system/
  out="$(systemd-analyze verify heptgond.service heptgon-ui.service heptgon-first-run.path heptgon-first-run.service 2>&1)" || { echo "$out"; exit 1; }
  [ -z "$out" ] || { echo "FAIL: $out"; exit 1; }
  echo "verify with heptgon-ui: ok"
  score() { systemd-analyze security --offline=true --no-pager "$1" | tail -1; }
  score /etc/systemd/system/heptgond.service
  score /etc/systemd/system/heptgon-ui.service
'
