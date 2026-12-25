# Quick start

Runs the simulator through `heptgond` into a local Mosquitto broker as JSON UNS.
Simulators only. Nothing here talks to a real PLC. To read a real source instead of the
simulator, see [Real connectors](#real-connectors) at the end.

**Just want to run it?** Install a package or the container image instead of building:
[packaging.md](packaging.md). The rest of this page builds from source in the dev container.
With the packages you can also write the first config in a browser: [ui.md](ui.md#first-run-on-an-empty-install).

## Prerequisites

- Docker (for the dev container and the test broker).
- `mosquitto_sub` on the host if you want to watch messages from outside Docker.

## 1. Start the test broker (host)

```
just testenv-up        # plain MQTT 127.0.0.1:11883, TLS 127.0.0.1:18883
```

Ports 11883 and 18883 are used on purpose so they do not clash with a broker on 1883/8883.

## 2. Build and validate (dev container)

```
docker compose -f .devcontainer/compose.yml run --rm dev bash
cargo build --workspace
target/debug/heptgonctl validate --config examples/sim-demo.yaml
```

`validate` exits 0 when the file is valid and 2 when it is not. Every problem is reported
with its YAML path and line and column.

## 3. Run the daemon

```
target/debug/heptgond --config examples/sim-demo.yaml
```

Inside the container the broker is on the host. Set the sink URL to
`mqtt://host.docker.internal:11883` or run the daemon on the host.
Stop with Ctrl-C or SIGTERM. Exit codes: 0 clean, 2 config error, 1 runtime failure.

## 4. Watch the messages

```
mosquitto_sub -h 127.0.0.1 -p 11883 -v -t 'example/#'
```

You should see, in this order: node status (`online:true`), connection status, retained
`meta` for every point, then `data` messages. See [json-uns.md](json-uns.md).

## 5. Ask the daemon how it is

```
target/debug/heptgonctl status --config examples/sim-demo.yaml
```

Exit codes: 0 ok, 3 degraded, 1 unreachable or token rejected. The API listens on loopback
only and needs the bearer token that the daemon writes (mode 0600) next to its state.

## 6. Run the tests

```
just ci                                  # in the dev container: lint, test, deny, audit
HEPTGON_REQUIRE_BROKER=1 cargo test -p heptgond --test e2e    # needs the broker from step 1
```

Without a broker the broker-dependent tests skip. With `HEPTGON_REQUIRE_BROKER=1` they fail
instead of skipping (CI sets it on x86_64). When the tests run inside the dev container set
`HEPTGON_TEST_MQTT_HOST=host.docker.internal`; the compose file already does this.

## Real connectors

Several connectors read real protocols, each read-only: `modbus`, `mqtt` (ingest), `opcua`, `s7`, `slmp` and `fins`.
Their options are in [config.md](config.md#connection-options), their addressing and limits in
[connectors/](connectors/). To try them without hardware, start the test servers (they are test
tooling, not part of Heptgon):

```
testenv/simulators/gen-opcua-certs.sh
docker compose -f testenv/compose/docker-compose.yml --profile sims up -d --build
```

A Modbus connection against the test server (`hr:100` is a float32 that reads 24.0):

```yaml
connections:
  - id: plc1
    connector: modbus
    asset: line1/press01
    interval_ms: 1000
    modbus: { transport: tcp, host: 127.0.0.1, port: 15020, byte_order: big, word_order: big, address_base: 0 }
    points:
      - { path: temperature, address: 'hr:100', type: float32 }
```

Check a connection without publishing anything, and browse an OPC UA server for addresses:

```
heptgonctl test-read plc1
heptgonctl browse ua1          # OPC UA only; other connectors answer "cannot browse"
```

The connector tests need the servers and the broker:

```
HEPTGON_REQUIRE_BROKER=1 HEPTGON_REQUIRE_SIMS=1 \
  HEPTGON_TEST_MODBUS=127.0.0.1:15020 HEPTGON_TEST_OPCUA=127.0.0.1 HEPTGON_TEST_S7=127.0.0.1:11102 \
  cargo test -p heptgond --test connectors_e2e --test chaos_connectors
testenv/check-no-writes.sh $(docker ps --format '{{.Names}}' | grep -E 'sim')   # read-only proof
```
