# Containers

`Dockerfile` builds a small non-root image (uid 10001, `debian:bookworm-slim`, system CA bundle) for `linux/amd64` and `linux/arm64`.
It runs with a read-only root filesystem and all capabilities dropped; only `/var/lib/heptgon` (queues, API token) needs a volume.

```
docker build -f deploy/containers/Dockerfile -t heptgon:dev .
deploy/containers/smoke.sh          # non-root, healthy, message on the test broker, read-only root, clean stop
```

Mount your config at `/etc/heptgon/heptgon.yaml` (an example is at `/etc/heptgon/heptgon.yaml.example`). The management API
stays on loopback inside the container; `docker exec <name> heptgonctl status --config /etc/heptgon/heptgon.yaml` reaches it.
Modbus RTU needs `--device /dev/ttyUSB0`. Why `debian:bookworm-slim` and not a static `scratch` image: see `docs/plans/phase-4.md`, Q-P4-2.
