#!/bin/sh
# Builds a repository with a throwaway key and installs from it on Debian and Fedora.
#   deploy/repo/test.sh PACKAGES_DIR      (a directory with the packages of one release)
# Needs Docker. The key exists only for this run.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
in=$(cd "${1:?directory with .deb and .rpm files}" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
debian=debian:bookworm-slim
fedora=fedora:latest

docker run --rm -v "$here:/s:ro" -v "$in:/in:ro" -v "$work:/w" "$debian" sh -ec '
    export DEBIAN_FRONTEND=noninteractive
    apt-get -q update >/dev/null
    apt-get -q install -y --no-install-recommends apt-utils createrepo-c rpm gnupg >/dev/null
    gpg --batch --passphrase "" --quick-generate-key "repo test <test@example.invalid>" rsa3072 sign 1d
    sh /s/build-repo.sh /in /w/repo test@example.invalid
'

docker run --rm -v "$work/repo:/repo:ro" "$debian" sh -ec '
    printf "Types: deb\nURIs: file:///repo/apt\nSuites: stable\nComponents: main\nSigned-By: /repo/heptgon.asc\n" \
        > /etc/apt/sources.list.d/heptgon.sources
    apt-get -q update >/dev/null
    apt-get -q install -y heptgon heptgon-ui >/dev/null
    heptgond --version
    dpkg-query -W heptgon heptgon-ui
'

docker run --rm -v "$work/repo:/repo:ro" "$fedora" sh -ec '
    printf "[heptgon]\nname=Heptgon\nbaseurl=file:///repo/rpm/\$basearch\nenabled=1\ngpgcheck=1\nrepo_gpgcheck=1\ngpgkey=file:///repo/heptgon.asc\n" \
        > /etc/yum.repos.d/heptgon.repo
    dnf -q -y install heptgon heptgon-ui >/dev/null
    heptgond --version
    rpm -q heptgon heptgon-ui
'
echo "repository test: passed"
