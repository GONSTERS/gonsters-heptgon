# Containers

`Dockerfile` builds a small non-root image (uid 10001, `debian:bookworm-slim`, system CA bundle) for `linux/amd64` and `linux/arm64`.
It runs with a read-only root filesystem and all capabilities dropped; only `/var/lib/heptgon` (queues, API token) needs a volume.

```
docker build -f deploy/containers/Dockerfile -t heptgon:dev .
deploy/containers/smoke.sh          # non-root, healthy, message on the test broker, read-only root, clean stop
```

Mount your config at `/etc/heptgon/heptgon.yaml` (an example is at `/etc/heptgon/heptgon.yaml.example`). The management API
stays on loopback inside the container; `docker exec <name> heptgonctl status --config /etc/heptgon/heptgon.yaml` reaches it.
Modbus RTU needs `--device /dev/ttyUSB0`. Why `debian:bookworm-slim` and not a static `scratch` image: the daemon needs a C runtime.

## Web UI

The same `Dockerfile` has a target `ui` (uid 10002) for the optional web UI. `compose.yaml` runs it beside the daemon; `docs/ui.md` explains it.

```
docker build -f deploy/containers/Dockerfile --target ui -t heptgon-ui:dev .
UI_IMAGE=heptgon-ui:dev deploy/containers/smoke.sh    # the checks above, then both images with compose.yaml
```
