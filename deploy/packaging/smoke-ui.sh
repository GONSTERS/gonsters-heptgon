#!/bin/bash
# The checks of heptgon-ui inside a clean container (FR-U01, NFR-06): smoke.sh starts it as root with both packages
# installed, and /p with the packages. There is no systemd here, so this script does what the units say.
# shellcheck disable=SC2015  # `test && echo ok || fail`: echo does not fail
set -euo pipefail
fail() { echo "FAIL: $*"; cat /tmp/heptgond.log /tmp/ui.log 2>/dev/null | tail -20; exit 1; }

units=/usr/lib/systemd/system
dropin=heptgond.service.d/ui-token.conf
value() { sed -n "s/^$2=//p" "$units/$1"; }
reinstall() {
  if command -v dnf >/dev/null; then dnf reinstall -y -q /p/heptgon-ui.rpm; else apt-get install -y -qq --reinstall /p/heptgon-ui.deb; fi
}
remove() { if command -v dnf >/dev/null; then dnf remove -y -q heptgon-ui; else apt-get remove -y -qq heptgon-ui; fi; }
# Names, modes, owners and contents of what belongs to the operator.
snapshot() {
  find /etc/heptgon-ui /var/lib/heptgon-ui /etc/heptgon /var/lib/heptgon -not -name '*.example' -printf '%p %m %u:%g\n' | sort
  sha256sum /etc/heptgon-ui/heptgon-ui.yaml /etc/heptgon/heptgon.yaml /var/lib/heptgon-ui/users.json /var/lib/heptgon-ui/tls/*
  id heptgon-ui
}
service_groups="$(value heptgon-ui.service SupplementaryGroups)"
[ "$service_groups" = heptgon ] || fail "the unit does not give the group heptgon"
as_service() { setpriv --reuid heptgon-ui --regid heptgon-ui --groups "$service_groups" --no-new-privs -- "$@"; }
as_user() { local user="$1"; shift; runuser -u "$user" -- "$@"; }

echo "-- after the installation"
[ "$(id -nG heptgon-ui)" = heptgon-ui ] || fail "groups of the account: $(id heptgon-ui)"
[ "$(stat -c %a:%U:%G /var/lib/heptgon-ui)" = 700:heptgon-ui:heptgon-ui ] || fail "$(ls -ld /var/lib/heptgon-ui)"
[ "$(stat -c %a:%U:%G /etc/heptgon-ui)" = 750:root:heptgon-ui ] || fail "$(ls -ld /etc/heptgon-ui)"
[ ! -e /etc/heptgon-ui/heptgon-ui.yaml ] || fail "the package must not create the real settings"
[ "$(heptgon-ui --version | cut -d' ' -f2)" = "$(heptgond --version | cut -d' ' -f2)" ] || fail "versions differ"
echo "user, directories, no real settings, same version: ok"

echo "-- the guide, up to the first user"
install -o root -g heptgon-ui -m 0640 /etc/heptgon-ui/heptgon-ui.yaml.example /etc/heptgon-ui/heptgon-ui.yaml
code=0; as_service heptgon-ui serve >/tmp/ui.log 2>&1 || code=$?
[ "$code" = 2 ] && grep -q 'heptgon-ui user add <name> --role engineer' /tmp/ui.log || fail "without users: exit $code"
[ "$(value heptgon-ui.service RestartPreventExitStatus)" = 2 ] || fail "systemd would start it again and again"
echo "without users: exit 2 and the command: ok"
password="smoke test $$ password"
echo "$password" | heptgon-ui user add admin --role engineer --password-stdin
cat >>/etc/heptgon-ui/heptgon-ui.yaml <<'YAML'
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
YAML
heptgon-ui cert create --host localhost | grep 'SHA-256 fingerprint' || fail "no fingerprint"
[ -z "$(find /var/lib/heptgon-ui ! -user heptgon-ui -o ! -group heptgon-ui)" ] || fail "root owns state files"
[ "$(stat -c %a /var/lib/heptgon-ui/users.json /var/lib/heptgon-ui/tls/key.pem | sort -u)" = 600 ] || fail "modes"
echo "user and certificate, made by root, belong to the service: ok"

echo "-- the shared token"
run_dir="/run/$(value $dropin RuntimeDirectory)"
install -d -o heptgon -g heptgon -m "$(value $dropin RuntimeDirectoryMode)" "$run_dir"
start_daemon() {
  runuser -u heptgon -- env STATE_DIRECTORY=/var/lib/heptgon "$@" sh -c \
    'umask 077; exec heptgond --config /etc/heptgon/heptgon.yaml.example' >/tmp/heptgond.log 2>&1 &
  for _ in $(seq 50); do ! grep -q 'management API listening' /tmp/heptgond.log || return 0; sleep 0.2; done
  fail "heptgond does not start"
}
start_daemon "$(value $dropin Environment)"
daemon="$(pgrep -x heptgond)"
token="$run_dir/ui-token"
[ "$(stat -c %a:%U:%G "$run_dir" "$token" | xargs)" = "750:heptgon:heptgon 640:heptgon:heptgon" ] || fail "$(ls -la "$run_dir")"
as_service cat "$token" >/dev/null || fail "the service cannot read the token"
for user in heptgon-ui nobody; do
  ! as_user "$user" cat "$token" >/dev/null 2>&1 || fail "$user can read the token"
done
as_service sh -c "! touch $run_dir/x && ! rm -f $token && ! mv $token $run_dir/y && ! echo x >$token" 2>/dev/null \
  && [ "$(cat "$token")" = "$(cat /var/lib/heptgon/api-token)" ] || fail "the service can change the token"
as_service sh -c '! ls /var/lib/heptgon && ! cat /var/lib/heptgon/api-token' >/dev/null 2>&1 || fail "the service can read /var/lib/heptgon"
echo "token copy for the service only, nothing else of heptgond's state: ok"

echo "-- the web UI over TLS"
start_ui() {
  as_service sh -c 'umask 077; exec heptgon-ui serve' >/tmp/ui.log 2>&1 &
  for _ in $(seq 50); do ! heptgon-ui health 2>/dev/null || return 0; sleep 0.2; done
  fail "heptgon-ui does not start"
}
request() { curl -sS --fail --cacert /var/lib/heptgon-ui/tls/cert.pem -b /tmp/jar -c /tmp/jar "$@"; }
works() {
  request https://localhost:8443/ >/tmp/page.html
  # A build without the web files answers with a text instead.
  script="$(grep -o '/assets/[^"]*\.js' /tmp/page.html | head -1)" && request -o /dev/null "https://localhost:8443$script" || fail "no web files"
  request -H 'Origin: https://localhost:8443' -H 'Content-Type: application/json' \
    -d "{\"user\":\"admin\",\"password\":\"$password\"}" https://localhost:8443/api/login || fail "sign-in"
  request https://localhost:8443/api/status >/tmp/status.json
  grep -q "\"version\":\"$(heptgond --version | cut -d' ' -f2)\"" /tmp/status.json || fail "no status"
}
start_ui
works
[ "$(curl -s -o /dev/null -w '%{http_code}' --cacert /var/lib/heptgon-ui/tls/cert.pem https://localhost:8443/api/status)" = 401 ] || fail "status without sign-in"
echo "pages, sign-in and status: ok"

echo "-- setup hands the config to the service, and back (FR-U05)"
config=/etc/heptgon/heptgon.yaml
install -o root -g heptgon -m 0640 "$config.example" "$config"
original() { [ ! -L "$config" ] && [ "$(stat -c %a:%U:%G "$config")" = 640:root:heptgon ] && cmp "$config" "$config.example"; }
handed() {
  [ "$(readlink "$config")" = managed/heptgon.yaml ] \
    && [ "$(stat -c %a:%U:%G /etc/heptgon/managed /etc/heptgon/managed/heptgon.yaml | xargs)" = "2750:heptgon-ui:heptgon 640:heptgon-ui:heptgon" ]
}
heptgon-ui setup && heptgon-ui setup && handed || fail "setup: $(ls -laR /etc/heptgon)"
as_user heptgon heptgonctl validate "$config" || fail "heptgond cannot read through the link"
as_service sh -c 'touch /etc/heptgon/managed/x && rm /etc/heptgon/managed/x && ! touch /etc/heptgon/x 2>/dev/null' \
  || fail "the service writes elsewhere than managed/, or not there"
heptgon-ui setup --undo && original && [ ! -e /etc/heptgon/managed ] || fail "undo: $(ls -laR /etc/heptgon)"
heptgon-ui setup && handed || fail "setup after undo"
echo "setup twice, undo, setup: ok"

echo "-- an upgrade and the removal, with a systemctl that only writes down what it is asked"
printf '#!/bin/sh\necho "$*" >>/tmp/systemctl.log\n' >/usr/bin/systemctl
chmod +x /usr/bin/systemctl
mkdir -p /run/systemd/system
# In any order: deb and rpm run the scripts of the old and the new version in a different one.
asked() { [ "$(sort /tmp/systemctl.log)" = "$1" ] || fail "asked systemd for: $(cat /tmp/systemctl.log)"; : >/tmp/systemctl.log; }
# What an operator may have changed. The directory looks as if the package manager had just created it.
chown root:root /etc/heptgon-ui; chmod 0755 /etc/heptgon-ui
chmod 0750 /var/lib/heptgon-ui; chmod 0600 /etc/heptgon-ui/heptgon-ui.yaml
chown heptgon-ui /etc/heptgon-ui/heptgon-ui.yaml
# Root must not act on settings that the service can write.
! heptgon-ui setup --undo >/tmp/setup.log 2>&1 && grep -q 'only root' /tmp/setup.log && handed || fail "setup trusted settings of the service"
before="$(snapshot)"
reinstall >/tmp/pkg.log 2>&1 || { cat /tmp/pkg.log; fail "upgrade"; }
diff <(echo "$before") <(snapshot) || fail "an upgrade changed files of the operator"
asked "daemon-reload
daemon-reload
try-restart heptgon-ui.service"
! grep -q 'Next steps' /tmp/pkg.log || fail "first steps shown after an upgrade"
kill -0 "$daemon" || fail "heptgond stopped"
works
echo "upgrade keeps files, modes, owners and heptgond: ok"

pkill -TERM -x heptgon-ui
remove >/tmp/pkg.log 2>&1 || { cat /tmp/pkg.log; fail "removal"; }
diff <(echo "$before") <(snapshot) || fail "the removal changed files of the operator"
asked "daemon-reload
disable --now heptgon-first-run.path
disable --now heptgon-ui.service"
[ ! -e /usr/bin/heptgon-ui ] && [ ! -e "$units/heptgon-ui.service" ] && [ ! -e "$units/$dropin" ] || fail "files left"
[ ! -e "$token" ] || fail "the token copy is still there"
kill -0 "$daemon" || fail "heptgond stopped"
heptgonctl status --config /etc/heptgon/heptgon.yaml.example --token-file /var/lib/heptgon/api-token >/tmp/status 2>&1 || [ $? = 3 ] || fail "$(cat /tmp/status)"
pkill -TERM -x heptgond; while kill -0 "$daemon" 2>/dev/null; do sleep 0.2; done
start_daemon
[ ! -e "$token" ] || fail "a token copy without heptgon-ui"
pkill -TERM -x heptgond
if command -v dpkg >/dev/null; then
  dpkg --purge heptgon-ui >/dev/null 2>&1
  diff <(echo "$before") <(snapshot) || fail "purge changed files of the operator"
fi
handed && as_user heptgon heptgonctl validate "$config" || fail "the config is not reachable after the removal"
echo "removal keeps files and heptgond, removes the drop-in and the token copy: ok"
