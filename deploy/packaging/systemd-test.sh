#!/usr/bin/env bash
# Installs both .deb on this machine and runs them under systemd (FR-U01, NFR-06), as docs/ui.md describes.
# For a machine that is thrown away, such as a CI runner: run it as root. Needs dist/*.deb.
# shellcheck disable=SC2015  # `test && test || fail`: that is what is meant
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail() {
  echo "FAIL: $*"
  systemctl status --no-pager heptgond heptgon-ui || true
  journalctl --no-pager -n 40 -u heptgond -u heptgon-ui || true
  exit 1
}
[ "$(id -u)" = 0 ] && [ -d /run/systemd/system ] || { echo "needs root and systemd"; exit 1; }
[ ! -e /etc/heptgon ] && [ ! -e /var/lib/heptgon ] || { echo "Heptgon is on this machine already; this test would change it"; exit 1; }

show() { systemctl show -P "$2" "$1"; }
wait_for() { for _ in $(seq 50); do ! "$@" >/dev/null 2>&1 || return 0; sleep 0.2; done; return 1; }
install_deb() { apt-get install -y -qq "$@" >"$work/apt.log" 2>&1 || { cat "$work/apt.log"; fail "apt-get install $*"; }; }
# Exit 3 is `degraded`: there is no broker here. The shell of root has no $STATE_DIRECTORY, so the token file has to be named.
daemon_answers() { local code=0; heptgonctl status --config /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token || code=$?; [ "$code" = 0 ] || [ "$code" = 3 ]; }
modes() { [ "$(stat -c %a:%U:%G /run/heptgon /run/heptgon/ui-token | xargs)" = "750:heptgon:heptgon 640:heptgon:heptgon" ] || fail "$(ls -la /run/heptgon)"; }

echo "-- heptgond alone"
install_deb "$root"/dist/heptgon_*.deb
install -o root -g heptgon -m 0640 /etc/heptgon/heptgon.yaml.example /etc/heptgon/heptgon.yaml
systemctl enable --now heptgond
wait_for daemon_answers || fail "heptgond does not answer"
daemon="$(show heptgond MainPID)"
same_daemon() { systemctl is-active -q heptgond && [ "$(show heptgond MainPID)" = "$daemon" ] || fail "heptgond was stopped or restarted"; }

echo "-- the package heptgon-ui starts nothing and does not touch heptgond"
install_deb "$root"/dist/heptgon-ui_*.deb
grep -q 'sudo heptgon-ui user add' "$work/apt.log" || fail "the installation does not say what to do"
same_daemon
! systemctl is-active -q heptgon-ui && ! systemctl is-enabled -q heptgon-ui || fail "heptgon-ui was started or enabled"

echo "-- without a user: exit 2, once"
install -o root -g heptgon-ui -m 0640 /etc/heptgon-ui/heptgon-ui.yaml.example /etc/heptgon-ui/heptgon-ui.yaml
systemctl start heptgon-ui || true
wait_for systemctl is-failed -q heptgon-ui || fail "it runs without a user"
sleep 7 # longer than RestartSec
[ "$(show heptgon-ui ExecMainStatus) $(show heptgon-ui NRestarts)" = "2 0" ] || fail "exit code or restarts"
journalctl --no-pager -u heptgon-ui | grep 'heptgon-ui user add <name>' >/dev/null || fail "the journal does not say what to do"

echo "-- the guide"
password="systemd test $$ password"
echo "$password" | heptgon-ui user add admin --role engineer --password-stdin
cat >>/etc/heptgon-ui/heptgon-ui.yaml <<'YAML'
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
YAML
heptgon-ui cert create --host localhost
systemctl restart heptgond
wait_for daemon_answers || fail "heptgond does not answer after the restart"
daemon="$(show heptgond MainPID)"
show heptgond DropInPaths | grep 'heptgond.service.d/ui-token.conf' || fail "no drop-in"
[ "$(show heptgond RuntimeDirectory) $(show heptgond RuntimeDirectoryMode)" = "heptgon 0750" ] || fail "runtime directory"
show heptgond Environment | grep 'HEPTGON_SHARED_TOKEN_FILE=/run/heptgon/ui-token' || fail "no variable"
modes

echo "-- a hung daemon is restarted (FR-R07)"
[ "$(show heptgond Type)" = notify ] || fail "not Type=notify"
mkdir -p /etc/systemd/system/heptgond.service.d
printf '[Service]\nWatchdogSec=5s\nTimeoutAbortSec=5s\n' >/etc/systemd/system/heptgond.service.d/zz-watchdog-test.conf
systemctl daemon-reload
systemctl restart heptgond
sleep 15
[ "$(show heptgond NRestarts)" = 0 ] || fail "a healthy daemon was restarted"
kill -STOP "$(show heptgond MainPID)"
for _ in $(seq 60); do [ "$(show heptgond NRestarts)" = 0 ] || break; sleep 1; done
[ "$(show heptgond NRestarts)" != 0 ] || fail "no restart"
wait_for daemon_answers || fail "heptgond does not answer after the watchdog restart"
rm /etc/systemd/system/heptgond.service.d/zz-watchdog-test.conf
systemctl daemon-reload
systemctl restart heptgond
wait_for daemon_answers || fail "heptgond does not answer"
daemon="$(show heptgond MainPID)"
systemctl enable --now heptgon-ui
wait_for heptgon-ui health || fail "heptgon-ui does not answer"

echo "-- the rights of the running service"
ui="$(show heptgon-ui MainPID)"
[ "$(ps -o user:32= -p "$ui" | xargs)" = heptgon-ui ] || fail "user: $(ps -o user:32= -p "$ui")"
groups="$(awk '/^Groups:/ { $1 = ""; print }' "/proc/$ui/status" | xargs -n1 | sort -n | xargs)"
[ "$groups" = "$(printf '%s\n' "$(id -g heptgon)" "$(id -g heptgon-ui)" | sort -n | xargs)" ] \
  || [ "$groups" = "$(id -g heptgon)" ] || fail "groups of the service: $groups"
[ "$(id -nG heptgon-ui)" = heptgon-ui ] || fail "the account itself is in more groups"
! runuser -u heptgon-ui -- cat /run/heptgon/ui-token 2>/dev/null || fail "the account can read the token without the service"
! runuser -u nobody -- cat /run/heptgon/ui-token 2>/dev/null || fail "everybody can read the token"

request() { curl -sS --fail --cacert "$work/cert.pem" -b "$work/jar" -c "$work/jar" "$@"; }
cp /var/lib/heptgon-ui/tls/cert.pem "$work/cert.pem"
status() { request https://localhost:8443/api/status -o "$work/status.json" && grep -q '"version"' "$work/status.json"; }
sign_in() {
  request -H 'Origin: https://localhost:8443' -H 'Content-Type: application/json' \
    -d "{\"user\":\"admin\",\"password\":\"$password\"}" https://localhost:8443/api/login || fail "sign-in"
}
sign_in
status || fail "no status from heptgond"
request https://localhost:8443/ -o "$work/page.html"
grep -q '/assets/' "$work/page.html" || fail "no web files"

echo "-- heptgond stops and comes back with a new token; the UI stays up"
systemctl stop heptgond
systemctl is-active -q heptgon-ui && heptgon-ui health || fail "heptgon-ui went down with heptgond"
[ ! -e /run/heptgon ] || fail "/run/heptgon is still there"
systemctl start heptgond
wait_for status || fail "the UI does not find heptgond again"
modes
daemon="$(show heptgond MainPID)"
[ "$(show heptgon-ui MainPID)" = "$ui" ] || fail "heptgon-ui was restarted"

echo "-- setup hands the config to the UI, and back (FR-U05)"
config=/etc/heptgon/heptgon.yaml
sum="$(sha256sum <"$config")"
heptgon-ui setup
heptgon-ui setup --undo
[ ! -L "$config" ] && [ "$(stat -c %a:%U:%G "$config")" = 640:root:heptgon ] && [ "$(sha256sum <"$config")" = "$sum" ] || fail "undo: $(ls -la /etc/heptgon)"
heptgon-ui setup
systemctl restart heptgond
wait_for daemon_answers || fail "heptgond does not start through the link"
daemon="$(show heptgond MainPID)"
systemctl restart heptgon-ui
wait_for heptgon-ui health || fail "heptgon-ui does not answer after setup"
ui="$(show heptgon-ui MainPID)"
# Inside the mounts of the unit, where ProtectSystem=strict counts.
nsenter --target "$ui" --mount setpriv --reuid heptgon-ui --regid heptgon-ui --groups heptgon \
  sh -c 'touch /etc/heptgon/managed/x && rm /etc/heptgon/managed/x' || fail "the service cannot write managed/"

echo "-- an upgrade restarts only the UI"
before="$(stat -c '%n %a %U:%G' /etc/heptgon-ui /etc/heptgon-ui/heptgon-ui.yaml /var/lib/heptgon-ui /var/lib/heptgon-ui/*)"
install_deb --reinstall "$root"/dist/heptgon-ui_*.deb
same_daemon
wait_for heptgon-ui health || fail "heptgon-ui does not answer after the upgrade"
[ "$(show heptgon-ui MainPID)" != "$ui" ] || fail "the old version still runs"
[ "$(show heptgon-ui NRestarts)" = 0 ] || fail "heptgon-ui crashed"
sign_in
status || fail "no status after the upgrade"

echo "-- the removal"
apt-get remove -y -qq heptgon-ui >"$work/apt.log" 2>&1 || { cat "$work/apt.log"; fail "removal"; }
same_daemon
! pgrep -x heptgon-ui >/dev/null || fail "heptgon-ui still runs"
[ "$before" = "$(stat -c '%n %a %U:%G' /etc/heptgon-ui /etc/heptgon-ui/heptgon-ui.yaml /var/lib/heptgon-ui /var/lib/heptgon-ui/*)" ] || fail "files of the operator changed"
[ "$(readlink "$config")" = managed/heptgon.yaml ] && [ "$(sha256sum <"$config")" = "$sum" ] || fail "the config is not at its path any more"
[[ "$(show heptgond DropInPaths)" != *ui-token.conf* ]] || fail "the drop-in is still there"
systemctl restart heptgond
wait_for daemon_answers || fail "heptgond does not answer without heptgon-ui"
[ ! -e /run/heptgon/ui-token ] || fail "heptgond still writes the token copy"
echo "-- an empty install: heptgond starts when the first config appears (FR-U07)"
install_deb "$root"/dist/heptgon-ui_*.deb
! systemctl is-enabled -q heptgon-first-run.path && ! systemctl is-active -q heptgon-first-run.path || fail "a package enabled the path unit"
# As the web service writes it: complete when it gets its name, and never over another file.
first_config() { runuser -u heptgon-ui -G heptgon -- sh -c 'cd /etc/heptgon/managed && cat >.t && chmod 640 .t && ln .t heptgon.yaml && rm .t'; }
new_gateway() {
  systemctl disable --now heptgond heptgon-first-run.path 2>/dev/null || true
  systemctl reset-failed
  rm -rf /etc/heptgon/managed "$config" "$config.setup"
  heptgon-ui setup
  systemctl enable --now heptgon-first-run.path
}
path_is_off() { ! systemctl is-active -q heptgon-first-run.path && ! systemctl is-enabled -q heptgon-first-run.path; }
new_gateway
systemctl restart heptgon-ui
! systemctl is-active -q heptgond || fail "heptgond runs without a config"
first_config </etc/heptgon/heptgon.yaml.example
wait_for daemon_answers || fail "heptgond was not started"
wait_for path_is_off || fail "the path unit is still on"
systemctl is-active -q heptgond && systemctl is-enabled -q heptgond || fail "heptgond is not active and enabled"
echo "-- a first config that heptgond cannot use: one start"
new_gateway
echo 'nonsense: [' | first_config
wait_for systemctl is-failed -q heptgond || fail "heptgond did not fail"
wait_for path_is_off || fail "the path unit is still on"
sleep 3 # longer than RestartSec
[ "$(show heptgond ExecMainStatus) $(show heptgond NRestarts)" = "2 0" ] || fail "exit code or restarts"
echo "SYSTEMD OK"
