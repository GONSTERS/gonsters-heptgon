# Helm chart

One release is one gateway: a `StatefulSet` of one pod with a volume for the queues. There is no
`Service`, because `heptgond` listens for nobody but its own pod.

Each release from 1.4.0 publishes `ghcr.io/gonsters/heptgon` (and `heptgon-ui`) for x86_64 and
aarch64, and the chart uses it. To use your own, build it and set `image.repository`:

```sh
docker buildx build -f deploy/containers/Dockerfile -t registry.example/heptgon:1.4.1 --push .
```

```sh
helm install line-a deploy/helm/heptgon \
  --set-file config=line-a.yaml
```

`values.yaml` lists the rest. Secrets: make a `Secret`, name it in `existingSecret`, and use
`${file:/etc/heptgon/secrets/KEY}` in the config.

- The pod restarts when the config changes.
- The liveness check is `heptgonctl status`; a degraded gateway (broker away) is not restarted.
- Metrics: the API listens on loopback, so an agent that forwards them runs as an
  `extraContainers` entry, with the token of `api.metrics_token_file`.
- The web UI is not part of the chart.
- Serial ports need your own `extraVolumes` and security settings.

Checked with `deploy/helm/test.sh` (lint, render, schema check). **Not installed on a cluster.**
