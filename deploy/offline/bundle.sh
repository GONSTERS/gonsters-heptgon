#!/bin/sh
# Makes a folder that updates a gateway without internet. Run it on a computer with internet:
#   deploy/offline/bundle.sh VERSION deb|rpm amd64|arm64 OUTDIR
# Then copy OUTDIR to the gateway and run there: sudo ./install.sh
set -eu
[ $# -eq 4 ] || { echo "usage: $0 VERSION deb|rpm amd64|arm64 OUTDIR" >&2; exit 2; }
version=$1 format=$2 arch=$3 out=$4
base=${HEPTGON_RELEASE_URL:-https://github.com/GONSTERS/gonsters-heptgon/releases/download/v$version}

case $format-$arch in
  deb-amd64 | deb-arm64) files="heptgon_$version-1_$arch.deb heptgon-ui_$version-1_$arch.deb" ;;
  rpm-amd64) files="heptgon-$version-1.x86_64.rpm heptgon-ui-$version-1.x86_64.rpm" ;;
  rpm-arm64) files="heptgon-$version-1.aarch64.rpm heptgon-ui-$version-1.aarch64.rpm" ;;
  *) echo "unknown format or architecture: $format $arch" >&2; exit 2 ;;
esac
[ -e "$out" ] && { echo "$out already exists" >&2; exit 1; }
mkdir -p "$out"

curl -fsSL -o "$out/SHA256SUMS.all" "$base/SHA256SUMS"
: > "$out/SHA256SUMS"
for f in $files; do
  curl -fsSL -o "$out/$f" "$base/$f"
  grep "  $f\$" "$out/SHA256SUMS.all" >> "$out/SHA256SUMS" || { echo "no checksum for $f" >&2; exit 1; }
done
rm "$out/SHA256SUMS.all"

cat > "$out/install.sh" <<'INSTALL'
#!/bin/sh
# Checks the files, then installs or updates them. Needs no internet.
set -eu
cd "$(dirname "$0")"
sha256sum -c SHA256SUMS
if ls ./*.deb >/dev/null 2>&1; then
  apt-get install -y ./*.deb
else
  rpm -Uvh ./*.rpm
fi
INSTALL
chmod +x "$out/install.sh"
(cd "$out" && if command -v sha256sum >/dev/null; then sha256sum -c SHA256SUMS; else shasum -a 256 -c SHA256SUMS; fi)
echo "ready: $out"
