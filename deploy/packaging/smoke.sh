#!/usr/bin/env bash
# Installs the packages in clean containers and checks the result (NFR-06).
# Needs dist/*.deb and dist/*.rpm (deploy/packaging/build.sh).
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
# shellcheck disable=SC2012,SC2086  # the argument is a pattern
one() { ls "$root"/dist/$1 2>/dev/null | head -1 | grep . || { echo "FAIL: no dist/$1; run deploy/packaging/build.sh" >&2; exit 1; }; }
deb="$(one 'heptgon_*.deb')"; rpm="$(one 'heptgon-[0-9]*.rpm')"
ui_deb="$(one 'heptgon-ui_*.deb')"; ui_rpm="$(one 'heptgon-ui-*.rpm')"
ui_check="$root/deploy/packaging/smoke-ui.sh"

check='
  set -e
  id heptgon | grep -q "uid=" && echo "user: $(id heptgon)"
  test "$(stat -c %a /var/lib/heptgon)" = 700 && echo "state dir: 0700"
  test -x /usr/bin/heptgond && test -x /usr/bin/heptgonctl && echo "binaries: ok"
  heptgond --version && heptgonctl --version
  test "$(stat -c "%U %a" /usr/lib/heptgon/plugins/heptgon-plugin-sql)" = "root 755" && echo "sql plugin: installed"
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
# Every package carries the licence, the notice and the third party texts (NFR-06). The slim Debian
# image does not install documentation, so the package itself is listed.
echo "== licence files in the packages"
for name in heptgon heptgon-ui; do
  [ "$name" = heptgon ] && { d="$deb"; r="$rpm"; } || { d="$ui_deb"; r="$ui_rpm"; }
  docker run --rm -v "$d:/p.deb:ro" debian:bookworm-slim dpkg-deb -c /p.deb > /tmp/heptgon-list.txt
  docker run --rm -v "$r:/p.rpm:ro" fedora:latest rpm -qlp /p.rpm >> /tmp/heptgon-list.txt
  for file in LICENSE NOTICE THIRD-PARTY-LICENSES; do
    [ "$(grep -c "usr/share/doc/$name/$file\$" /tmp/heptgon-list.txt)" = 2 ] || { echo "FAIL: $name lacks $file"; exit 1; }
  done
  echo "$name: ok"
done
echo "== deb on debian:bookworm-slim"
docker run --rm -v "$deb:/p/heptgon.deb:ro" debian:bookworm-slim bash -c "
  apt-get update -qq >/dev/null && apt-get install -y -qq procps /p/heptgon.deb >/dev/null 2>&1 || { apt-get install -y /p/heptgon.deb; exit 1; }
  $check"
echo "== rpm on fedora:latest"
docker run --rm -v "$rpm:/p/heptgon.rpm:ro" fedora:latest bash -c "
  dnf install -y -q procps-ng util-linux /p/heptgon.rpm >/dev/null 2>&1 || { dnf install -y /p/heptgon.rpm; exit 1; }
  $check"
echo "== heptgon-ui, deb on debian:bookworm-slim"
docker run --rm -v "$deb:/p/heptgon.deb:ro" -v "$ui_deb:/p/heptgon-ui.deb:ro" -v "$ui_check:/p/check.sh:ro" debian:bookworm-slim bash -c "
  apt-get update -qq >/dev/null && apt-get install -y -qq procps curl /p/heptgon.deb /p/heptgon-ui.deb >/dev/null 2>&1 || { apt-get install -y /p/heptgon.deb /p/heptgon-ui.deb; exit 1; }
  /p/check.sh"
echo "== heptgon-ui, rpm on fedora:latest"
docker run --rm -v "$rpm:/p/heptgon.rpm:ro" -v "$ui_rpm:/p/heptgon-ui.rpm:ro" -v "$ui_check:/p/check.sh:ro" fedora:latest bash -c "
  dnf install -y -q procps-ng util-linux curl diffutils /p/heptgon.rpm /p/heptgon-ui.rpm >/dev/null 2>&1 || { dnf install -y /p/heptgon.rpm /p/heptgon-ui.rpm; exit 1; }
  /p/check.sh"
echo "PACKAGES OK"
