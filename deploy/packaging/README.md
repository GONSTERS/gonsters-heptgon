# Packaging inputs

Maintainer scripts shared by the `.deb` and `.rpm` (metadata is in `crates/heptgond/Cargo.toml`). Build and check: `deploy/packaging/build.sh`,
`deploy/packaging/smoke.sh`. See `docs/packaging.md`.

`ui/` has the scripts of the package `heptgon-ui` (metadata in `crates/heptgon-ui/Cargo.toml`). `smoke-ui.sh` holds its checks; `smoke.sh`
runs it in the containers. `systemd-test.sh` installs both packages on a machine with systemd; CI runs it on a runner that is thrown away.
