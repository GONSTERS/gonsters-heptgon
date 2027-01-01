# Demo

A simulated machine, the gateway, an MQTT broker, Prometheus and Grafana. No PLC needed.
**Not for production:** the broker and Grafana accept anyone, on `127.0.0.1` only.

```sh
docker compose -f deploy/demo/compose.yaml up --build -d
docker compose -f deploy/demo/compose.yaml exec broker mosquitto_sub -t 'example/demo/#' -v
docker compose -f deploy/demo/compose.yaml down -v   # remove it
```

Grafana is at <http://127.0.0.1:13000>. The gateway comes from the released package of the version
in `Dockerfile`, checked against its checksum. The web UI is not part of the demo (`docs/ui.md`).
