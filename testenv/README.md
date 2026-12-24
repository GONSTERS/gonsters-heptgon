# Test environment

Everything here is for development and CI only. **No real hardware is assumed.**

## Phase 0: MQTT broker

```
testenv/compose/gen-certs.sh
docker compose -f testenv/compose/docker-compose.yml up -d
```

| Service | Address | Notes |
|---|---|---|
| Mosquitto 2.x | `127.0.0.1:11883` | Plain MQTT, anonymous, localhost only |
| Mosquitto 2.x | `127.0.0.1:18883` | TLS 1.2+, server cert signed by `certs/ca.crt` |

Host ports are 11883/18883 (not 1883/8883) so the test broker does not clash with other
local brokers. Inside the compose network the broker still listens on 1883/8883.

Round-trip check (from the dev container use `host.docker.internal` instead of `127.0.0.1`):

```
mosquitto_sub -h 127.0.0.1 -p 18883 --cafile testenv/compose/certs/ca.crt -t heptgon/test -C 1 &
mosquitto_pub -h 127.0.0.1 -p 18883 --cafile testenv/compose/certs/ca.crt -t heptgon/test -m hello
```

Stop with `docker compose -f testenv/compose/docker-compose.yml down`.

## Simulators

The protocol test servers (Modbus, OPC UA, S7, SLMP, MQTT publisher) are described in `simulators/README.md`, with their fidelity limits.

| Simulator | Phase | Fidelity limits (to be documented) |
|---|---|---|
| Heptgon `sim` connector | 1 | Synthetic signals only |
| OPC UA test server | 3 | Security-policy and vendor-extension coverage |
| Modbus TCP/RTU simulator + virtual serial ports | 3 | No real serial timing or line noise |
| S7 server simulator | 3 | Cannot prove S7-1200/1500 access settings or firmware behaviour |
| MQTT publisher | 3 | Synthetic payloads |
| Independent Sparkplug B host/decoder (`testenv/sparkplug/`) | 2.5 | Conformance subset only; see its README |

Simulator results never prove compatibility with real PLCs.
