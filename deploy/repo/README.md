# apt and dnf repository

`build-repo.sh` turns the packages of a release into a signed repository: a tree of static files for
any web server. **No repository is hosted yet** and there is no signing key for one; see
[ADR-0052](../../docs/adr/0052-package-repository.md).

## Build

In a Debian or Ubuntu container or machine with `apt-utils`, `createrepo-c`, `rpm` and `gnupg`, and
the secret key in its keyring:

```sh
gh release download v1.3.1 --dir packages
sha256sum -c packages/SHA256SUMS   # run in the directory
./build-repo.sh packages repo KEY_ID
```

The packages of both architectures must be there. The `.rpm` files in the repository carry the
signature, so their checksums differ from those of the release.

`test.sh PACKAGES_DIR` builds one with a throwaway key and installs from it on Debian and Fedora.

## Use (replace `https://packages.example` by the real address)

Check the fingerprint of the key by another way than the repository itself.

Debian, Ubuntu:

```sh
sudo curl -fsSo /usr/share/keyrings/heptgon.asc https://packages.example/heptgon.asc
printf 'Types: deb\nURIs: https://packages.example/apt\nSuites: stable\nComponents: main\nSigned-By: /usr/share/keyrings/heptgon.asc\n' |
  sudo tee /etc/apt/sources.list.d/heptgon.sources
sudo apt update && sudo apt install heptgon heptgon-ui
```

Fedora and relatives: `/etc/yum.repos.d/heptgon.repo`

```ini
[heptgon]
name=Heptgon
baseurl=https://packages.example/rpm/$basearch
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=https://packages.example/heptgon.asc
```
