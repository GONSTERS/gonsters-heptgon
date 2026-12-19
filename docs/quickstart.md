# Quick start (Phase 1)

Runs the simulator through `heptgond` into a local Mosquitto broker as JSON UNS.
Simulators only. Nothing here talks to a real PLC.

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
