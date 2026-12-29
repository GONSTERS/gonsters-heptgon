# Plugins (experimental)

A plugin is a separate program that reads a source and gives Heptgon the values. It keeps a heavy
driver out of the daemon. **The protocol is experimental and may change in the next release.**
Requirements: FR-C07, FR-M07. Design: [ADR-0041](adr/0041-plugin-protocol.md).

## Trust

A plugin runs as the daemon user and is **not sandboxed**: it can read what the daemon can read,
including the queue and secret files. Install only plugins you trust.

The daemon runs a program only if:

- it is inside the plugin directory (`/usr/lib/heptgon/plugins`, or `HEPTGON_PLUGIN_DIR`);
- it, and each directory up to the plugin directory, belongs to root or the daemon user and is not
  writable by group or others;
- its SHA-256 equals `sha256`, when that is set.

It starts with an empty environment except `HEPTGON_PLUGIN_SOCKET`. Secrets travel over the socket.

While a plugin pushes changes (`subscribe`), the daemon also asks for its health. One that does not
answer within the timeout of the connection is restarted, so its last values do not stay good.

## Config

```yaml
connections:
  - id: demo
    connector: plugin
    asset: hall/line1/press
    plugin:
      path: /usr/lib/heptgon/plugins/heptgon-plugin-sample
      settings: { seed: "7" }
    points:
      - { path: speed, address: ramp, type: float64 }
```

## Behaviour

Each connect starts a new process. A plugin that exits, does not answer in 10 s or answers wrongly
makes its own points `bad`; the daemon restarts it with backoff. Messages are limited to 1 MiB.

## Plugins in this repository

- [SQL polling of PostgreSQL](connectors/sql.md).

## Processors

A plugin that computes points from other points: [processors.md](processors.md).

## Writing one

In Rust: implement `Connector` and call `heptgon_plugin_proto::serve`
(`crates/heptgon-plugin-sample`). In another language: serve
`schemas/plugin/heptgon.plugin.v1.proto` on a connection **opened to** `HEPTGON_PLUGIN_SOCKET`, and
exit when standard input closes. There is no write call.
