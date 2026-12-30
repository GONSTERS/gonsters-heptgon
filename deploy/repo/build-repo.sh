#!/bin/sh
# Builds a signed apt and dnf repository from the packages of one or more releases.
#
#   build-repo.sh PACKAGES_DIR OUT_DIR KEY_ID
#
# Needs apt-ftparchive (apt-utils), createrepo_c, rpmsign (rpm) and gpg with the secret key KEY_ID.
# OUT_DIR is a static tree: put it on any web server.
set -eu

die() { echo "$*" >&2; exit 1; }
[ $# = 3 ] || die "usage: build-repo.sh PACKAGES_DIR OUT_DIR KEY_ID"
in=$1 out=$2 key=$3
for tool in apt-ftparchive createrepo_c rpmsign gpg; do
    command -v "$tool" >/dev/null || die "missing tool: $tool"
done
[ ! -e "$out" ] || die "$out exists; give a new directory"
gpg --list-secret-keys "$key" >/dev/null 2>&1 || die "no secret key '$key'"

mkdir -p "$out/apt/pool/main" "$out/rpm/x86_64" "$out/rpm/aarch64"
cp "$in"/*.deb "$out/apt/pool/main/"
for arch in x86_64 aarch64; do cp "$in"/*."$arch".rpm "$out/rpm/$arch/"; done
gpg --armor --export "$key" > "$out/heptgon.asc"

cd "$out/apt"
for arch in amd64 arm64; do
    dir=dists/stable/main/binary-$arch
    mkdir -p "$dir"
    apt-ftparchive --arch "$arch" packages pool > "$dir/Packages"
    [ -s "$dir/Packages" ] || die "no $arch package"
    gzip -9 -n -k "$dir/Packages"
done
apt-ftparchive \
    -o APT::FTPArchive::Release::Origin=Heptgon \
    -o APT::FTPArchive::Release::Suite=stable \
    -o APT::FTPArchive::Release::Codename=stable \
    -o APT::FTPArchive::Release::Components=main \
    -o "APT::FTPArchive::Release::Architectures=amd64 arm64" \
    release dists/stable > Release.tmp
mv Release.tmp dists/stable/Release
gpg --local-user "$key" --clearsign -o dists/stable/InRelease dists/stable/Release
gpg --local-user "$key" --armor --detach-sign -o dists/stable/Release.gpg dists/stable/Release
cd - >/dev/null

# The packages are signed here, so the copies differ from the release assets by the signature.
for arch in x86_64 aarch64; do
    rpmsign --define "_gpg_name $key" --define "__gpg $(command -v gpg)" --addsign "$out/rpm/$arch"/*.rpm >/dev/null
    createrepo_c -q "$out/rpm/$arch"
    gpg --local-user "$key" --armor --detach-sign "$out/rpm/$arch/repodata/repomd.xml"
done
echo "repository written to $out"
