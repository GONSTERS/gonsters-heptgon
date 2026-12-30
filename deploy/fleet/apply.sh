#!/bin/sh
# One change for many gateways, over SSH. See README.md beside this file.
#
#   apply.sh DIR          check every config and say which gateways would change
#   apply.sh --yes DIR    write and reload them, one after the other
#
# DIR holds shared.yaml, gateways/NAME.yaml and inventory (lines of "NAME SSH-TARGET").
set -eu

die() { echo "$*" >&2; exit 1; }

yes=
if [ "${1-}" = --yes ]; then yes=1; shift; fi
[ $# = 1 ] || die "usage: apply.sh [--yes] DIR"
dir=$1
[ -f "$dir/shared.yaml" ] && [ -f "$dir/inventory" ] || die "$dir: needs shared.yaml and inventory"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Build and check every config before the first gateway is touched.
grep -v '^[[:space:]]*\(#\|$\)' "$dir/inventory" > "$work/list" || die "$dir/inventory: no gateway"
ids=" "
while read -r name target extra; do
    case $name in *[!A-Za-z0-9_-]*) die "inventory: '$name' is not a gateway name" ;; esac
    case $target in ''|-*) die "inventory: $name: '$target' is not an SSH target" ;; esac
    [ -z "$extra" ] || die "inventory: $name: one SSH target per line"
    own="$dir/gateways/$name.yaml"
    [ -f "$own" ] || die "$own: not found"
    id=$(sed -n 's/^  id:[[:space:]]*\([A-Za-z0-9_.-]*\).*/\1/p' "$own" | head -n 1)
    case $ids in *" $id "*) die "$own: node.id '$id' is used twice" ;; esac
    ids="$ids$id "
    # A top-level key in both files is a duplicate, which the check refuses.
    { cat "$own"; echo; cat "$dir/shared.yaml"; } > "$work/$name.yaml"
    heptgonctl validate "$work/$name.yaml" >&2 || die "$name: the config is not valid; nothing was changed"
done < "$work/list"

# Runs on the gateway, as root, with the new config on standard input. No single quotes in here.
remote='
set -eu
etc=${HEPTGON_ETC:-/etc/heptgon}
file=$etc/heptgon.yaml
# heptgon-ui keeps its file behind a link into a directory of its own user. Root does not write there.
if [ -L "$file" ]; then echo "$file is a link: this config is managed by heptgon-ui, change it there" >&2; exit 1; fi
new=$(mktemp "$etc/.apply.XXXXXX")
trap "rm -f $new" EXIT
cat > "$new"
if cmp -s "$new" "$file"; then echo same; exit 0; fi
if [ "$1" != write ]; then echo differs; exit 0; fi
heptgonctl validate "$new" --check-secrets >&2
if [ -f "$file" ]; then cp -p "$file" "$file.previous"; fi
reload() { heptgonctl reload --config "$file" --token-file /var/lib/heptgon/api-token >&2; }
install -o root -g heptgon -m 0640 "$new" "$file"
if reload; then echo applied; exit 0; fi
if [ -f "$file.previous" ]; then
    install -o root -g heptgon -m 0640 "$file.previous" "$file"
    reload || true
fi
echo restored
exit 1
'

mode=read
[ -z "$yes" ] || mode=write
while read -r name target _; do
    answer=$(ssh -- "$target" "sudo -n sh -c '$remote' apply $mode" < "$work/$name.yaml") ||
        die "$name: failed${answer:+ ($answer)}; the gateways after it were not touched"
    case $answer in
        same) echo "$name: unchanged" ;;
        differs) echo "$name: would change" ;;
        applied) echo "$name: applied" ;;
        *) die "$name: unexpected answer" ;;
    esac
done < "$work/list"
