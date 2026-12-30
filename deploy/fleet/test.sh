#!/bin/sh
# Cases of apply.sh, with a fake ssh that runs the remote part here. Run as root in a container:
#   HEPTGONCTL=target/debug/heptgonctl deploy/fleet/test.sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
real=$(realpath "${HEPTGONCTL:?path of a built heptgonctl}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
getent group heptgon >/dev/null || groupadd --system heptgon

mkdir -p "$work/bin" "$work/fleet/gateways"
# Runs the command of the gateway named by the second argument, in its own directory.
cat > "$work/bin/ssh" <<EOF
#!/bin/sh
[ "\$1" = -- ] && shift
host=\$1; shift
command=\$(printf '%s' "\$*" | sed 's/^sudo -n //')
HEPTGON_ETC="$work/\$host/etc" HEPTGON_HOST="\$host" exec sh -c "\$command"
EOF
cat > "$work/bin/heptgonctl" <<EOF
#!/bin/sh
if [ "\$1" = reload ]; then
    echo "\$HEPTGON_HOST" >> "$work/reloads"
    [ -f "$work/\$HEPTGON_HOST/refuse" ] && ! grep -q "^# old" "\$HEPTGON_ETC/heptgon.yaml" && exit 1
    exit 0
fi
exec "$real" "\$@"
EOF
chmod +x "$work/bin/ssh" "$work/bin/heptgonctl"
export PATH="$work/bin:$PATH"

cat > "$work/fleet/shared.yaml" <<'EOF'
sinks:
  - id: uns
    type: mqtt-json
    url: mqtts://broker.example:8883
    queue: { overflow: drop_oldest }
connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    points:
      - { path: n, address: 'counter:step=1', type: int32 }
EOF
for gw in a b; do
    printf 'node:\n  id: edge-%s\n  enterprise: example\n  site: s\n  hierarchy: [line, asset]\n' "$gw" > "$work/fleet/gateways/$gw.yaml"
    mkdir -p "$work/host-$gw/etc"
    echo "# old $gw" > "$work/host-$gw/etc/heptgon.yaml"
done
printf '# name target\na host-a\nb host-b\n' > "$work/fleet/inventory"

fail() { echo "FAIL: $1" >&2; cat "$work/out" >&2; exit 1; }
apply() { sh "$here/apply.sh" "$@" "$work/fleet" > "$work/out" 2>&1; }
old() { grep -q "# old $1" "$work/host-$1/etc/heptgon.yaml"; }

apply || fail "a dry run succeeds"
old a && old b && [ ! -f "$work/reloads" ] || fail "a dry run changes nothing"
grep -q "a: would change" "$work/out" || fail "a dry run says what would change"

printf 'bogus: true\n' >> "$work/fleet/gateways/b.yaml"
! apply --yes || fail "an invalid file fails"
old a || fail "one invalid file keeps every gateway as it is"
sed -i '/^bogus/d' "$work/fleet/gateways/b.yaml"

touch "$work/host-a/refuse"
! apply --yes || fail "a refused reload fails"
old a && old b || fail "a refused reload restores the file and stops before the next gateway"
rm "$work/host-a/refuse" "$work/reloads"

apply --yes || fail "apply succeeds"
grep -q 'id: edge-a' "$work/host-a/etc/heptgon.yaml" || fail "a has its config"
grep -q 'id: edge-b' "$work/host-b/etc/heptgon.yaml" || fail "b has its config"
grep -q "# old a" "$work/host-a/etc/heptgon.yaml.previous" || fail "the old file is kept"
[ "$(stat -c '%U:%G %a' "$work/host-a/etc/heptgon.yaml")" = "root:heptgon 640" ] || fail "owner and mode"

: > "$work/reloads"
apply --yes || fail "a second apply succeeds"
[ ! -s "$work/reloads" ] || fail "an unchanged gateway is not reloaded"

printf 'a -oProxyCommand=x\n' > "$work/fleet/inventory"
! apply --yes || fail "a target that is an option is refused"
printf 'a host-a\nb host-b\n' > "$work/fleet/inventory"
sed -i 's/edge-b/edge-a/' "$work/fleet/gateways/b.yaml"
! apply || fail "two gateways with one node.id are refused"

sed -i 's/edge-a/edge-b/' "$work/fleet/gateways/b.yaml"
mv "$work/host-a/etc/heptgon.yaml" "$work/victim"
ln -s "$work/victim" "$work/host-a/etc/heptgon.yaml"
echo "# untouched" > "$work/victim"
! apply --yes || fail "a config that is a link is refused"
grep -q "# untouched" "$work/victim" && [ -L "$work/host-a/etc/heptgon.yaml" ] || fail "nothing is written through a link"
grep -q "heptgon-ui" "$work/out" || fail "the refusal says why"

echo "fleet apply: all cases passed"
