# Packaging

Three ways to run Heptgon on Linux (x86_64 and aarch64): the `.deb` or `.rpm` with systemd, the OCI image, or the tarball with the two binaries.
The web UI is optional, with a package and an image of its own ([below](#web-ui-optional)). The tarball does not have it.
All run as a non-root user. Files live in [`deploy/`](../deploy/).

## Packages (.deb, .rpm)

| Path | What |
|---|---|
| `/usr/bin/heptgond`, `/usr/bin/heptgonctl` | the daemon and the CLI |
| `/usr/lib/systemd/system/heptgond.service` | the unit ([deploy/systemd](../deploy/systemd/README.md)) |
| `/usr/lib/sysusers.d/heptgon.conf`, `/usr/lib/tmpfiles.d/heptgon.conf` | the `heptgon` user and `/var/lib/heptgon` (mode `0700`) |
| `/etc/heptgon/heptgon.yaml.example` | an example; the package never creates or overwrites `heptgon.yaml` |
| `/usr/share/doc/heptgon/` | licence, notice, the Modbus RTU drop-in |

```
sudo apt install ./heptgon_<version>_amd64.deb        # or: sudo dnf install ./heptgon-<version>.x86_64.rpm
sudo cp /etc/heptgon/heptgon.yaml.example /etc/heptgon/heptgon.yaml && sudoedit /etc/heptgon/heptgon.yaml
heptgonctl validate /etc/heptgon/heptgon.yaml
sudo systemctl enable --now heptgond
sudo heptgonctl status --config /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token
```

Installing does not start the service. An upgrade stops `heptgond` and does not start it again: run `sudo systemctl restart heptgond` after it.
Removing keeps `/etc/heptgon` and `/var/lib/heptgon` (the queues may hold unsent data).
Modbus RTU needs a device: copy `modbus-rtu.conf.example` from `/usr/share/doc/heptgon/` to `/etc/systemd/system/heptgond.service.d/`.

## Container image

```
docker run -d --name heptgon --read-only --tmpfs /tmp --cap-drop ALL \
  -v heptgon-state:/var/lib/heptgon -v $PWD/heptgon.yaml:/etc/heptgon/heptgon.yaml:ro heptgon:<version>
```

uid 10001, `debian:bookworm-slim` with the system CA bundle, health check `heptgonctl status`. Details: [deploy/containers](../deploy/containers/README.md).

## Web UI (optional)

How to set it up: [ui.md](ui.md); MCP access for AI agents, off by default, is in the same program: [mcp.md](mcp.md). The package `heptgon-ui` needs `heptgon` in the same version.

| Path | What |
|---|---|
| `/usr/bin/heptgon-ui` | the service and its commands; the pages are inside |
| `/usr/lib/systemd/system/heptgon-ui.service` | the unit, with the sandbox of `heptgond.service` |
| `/usr/lib/systemd/system/heptgon-first-run.path`, `heptgon-first-run.service` | start `heptgond` when the [first config](ui.md#first-connection) is written; no package enables them |
| `/usr/lib/systemd/system/heptgond.service.d/ui-token.conf` | makes `heptgond` write a copy of its API token to `/run/heptgon/ui-token`, from its next start |
| `/usr/lib/sysusers.d/heptgon-ui.conf` | the user `heptgon-ui` |
| `/etc/heptgon-ui/heptgon-ui.yaml.example` | an example; the package never creates or overwrites `heptgon-ui.yaml` |
| `/var/lib/heptgon-ui` | users, generated certificate, agent tokens (hashes) and proposals (mode `0700`) |

No script of this package starts, stops or restarts `heptgond`. Installing starts nothing; an upgrade restarts the UI if it runs; removing
stops it and deletes the token copy. Settings, users, certificate and the service user stay, also with `apt purge`.

The image is the target `ui` of the same Dockerfile: uid 10002, `debian:bookworm-slim`, health check `heptgon-ui health`. Without
`--target` the Dockerfile builds the image of `heptgond`. Run both with [`compose.yaml`](../deploy/containers/compose.yaml).

## Build and check it yourself

```
deploy/packaging/build.sh          # .deb and .rpm into dist/ (a native build in a container)
deploy/packaging/smoke.sh          # install each in a clean Debian and Fedora container, run the checks
docker build -f deploy/containers/Dockerfile -t heptgon:dev . && deploy/containers/smoke.sh
docker build -f deploy/containers/Dockerfile --target ui -t heptgon-ui:dev . && UI_IMAGE=heptgon-ui:dev deploy/containers/smoke.sh
sudo deploy/packaging/systemd-test.sh   # both .deb under a real systemd; only on a machine that is thrown away
deploy/systemd/check.sh            # systemd-analyze verify
```

`cargo-deb` and `cargo-generate-rpm` are build tools: they are not dependencies and are not in `Cargo.lock`. CI runs the same checks in
`.github/workflows/package.yml`. Node.js builds the pages of the web UI and is in no package and no image; with
`HEPTGON_UI_REQUIRE_WEB=1`, which all these builds set, `heptgon-ui` does not compile without the pages. The release build is described in [release-process.md](release-process.md).

## Offline runtime

The binary needs no network except the broker and the devices. It has no update check and no telemetry. The image and the packages
need nothing at run time beyond the CA bundle.
