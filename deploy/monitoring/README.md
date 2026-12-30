# Monitoring files

| File | What |
|---|---|
| `prometheus.example.yml` | scrape job `heptgon` |
| `heptgon-alerts.yml` | alert rules |
| `heptgon-alerts.test.yml` | cases of the rules: `promtool test rules heptgon-alerts.test.yml` |
| `heptgon-dashboard.json` | Grafana dashboard: import it and choose the Prometheus data source |

## Set up

Prometheus runs on the gateway host, because the management API listens on loopback only. It gets
a token that reads the metrics and nothing else. Do not give it the API token.

```sh
openssl rand -hex 32 | sudo tee /etc/heptgon/metrics-token >/dev/null
sudo chown root:heptgon /etc/heptgon/metrics-token
sudo chmod 0640 /etc/heptgon/metrics-token
sudo install -o prometheus -g prometheus -m 0600 /etc/heptgon/metrics-token /etc/prometheus/heptgon-metrics-token
```

In the config of `heptgond`, then restart it:

```yaml
node:
  api:
    metrics_token_file: /etc/heptgon/metrics-token
```

Copy `heptgon-alerts.yml` next to the Prometheus config and add the two blocks of
`prometheus.example.yml` to it.

The alerts name the job `heptgon`. Alert delivery (Alertmanager) is not part of these files.
