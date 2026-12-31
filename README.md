# Heptgon

**Connect Anything. Unify Everything.**

Heptgon is an industrial edge connectivity gateway for Linux (x86_64 and aarch64).
It reads data from southbound industrial sources (OPC UA, Modbus TCP/RTU, Siemens S7, Mitsubishi SLMP,
Omron FINS, EtherNet/IP, Beckhoff ADS, IEC 60870-5-104, KNX, BACnet/IP, SNMP and MQTT), normalises it into a canonical model, maps it into an
ISA-95-inspired asset hierarchy, and publishes it to an external MQTT broker as a
Unified Namespace (UNS) in **both JSON and Sparkplug B** formats.

> **Status: v1.3.1.** Modbus TCP/RTU, MQTT ingest, OPC UA, Siemens S7, Mitsubishi SLMP, Omron FINS,
> Keyence Host Link, Panasonic MEWTOCOL, EtherNet/IP, Beckhoff ADS, IEC 60870-5-104, BACnet/IP, SNMP, DNP3 (experimental), MTConnect, M-Bus, HTTP polling, file ingestion and Sparkplug B ingest read
> into both sinks (JSON UNS and Sparkplug B), each with its own durable queue, replay after outages, hot
> reload, a local REST API and `heptgonctl` (with CSV point import). Config files support asset templates.
> All connectors are read-only and have been tested against **simulators only**, never against real PLCs
> ([`docs/connectors/`](docs/connectors/) lists what each test server cannot show). The 30-day soak (NFR-05)
> is still running and is not claimed; NFR-01 to NFR-04 were measured on 1.0, not again since.
> Points can be derived from others ([`docs/config.md`](docs/config.md)). The optional web UI ([`docs/ui.md`](docs/ui.md))
> and its MCP access for AI agents ([`docs/mcp.md`](docs/mcp.md)) came in 1.2.0,
> as did an experimental plugin protocol. New in 1.3.0: a warm standby, a view of many gateways, alarms
> and events from OPC UA, TIA Portal import, backup and support bundle, users in the web UI, outputs to
> Kafka, HTTPS, InfluxDB, PostgreSQL and SQL Server, CSV and Parquet files and S3, AMQP (RabbitMQ), serial lines for Host Link, MEWTOCOL, M-Bus and DNP3, processor
> plugins, browsing of EtherNet/IP and ADS, sign-in with a directory (LDAP) or single sign-on (OpenID
> Connect), and guides for [AWS](docs/aws.md) and [Azure](docs/azure.md).
> Security policy: [`SECURITY.md`](SECURITY.md).
> See [`docs/quickstart.md`](docs/quickstart.md) to run it, [`docs/operations.md`](docs/operations.md) to operate it,
> [`docs/json-uns.md`](docs/json-uns.md) and [`docs/sparkplug.md`](docs/sparkplug.md) to consume it.

## Scope

Heptgon is a connectivity and UNS publishing product. It is **not**:

- a historian, dashboard, MES, digital twin, analytics or cloud platform
- a SCADA or control system: all connectors are **read-only**, and there is no PLC write-back in v1.0
- a plant dashboard (it is managed with a CLI, `heptgonctl`, and a localhost REST API; the optional web UI
  [`heptgon-ui`](docs/ui.md) shows the state of the gateway itself and edits its config, see PRD sections 5.7 and 5.8)
- available for Windows

UNS consumers are separate software.

## Architecture

```
OPC UA | S7 | SLMP | M-Bus | MTConnect | DNP3 | SNMP | BACnet/IP | 60870-5-104 | ADS | EtherNet/IP | FINS | Modbus | MQTT | simulator
   -> connector runtime -> canonical samples -> mapping / processing
   -> durable per-sink queue -> JSON UNS sink / Sparkplug B sink / optional outputs (Kafka, HTTPS, InfluxDB, PostgreSQL, SQL Server, files and S3, AMQP)
   -> external MQTT broker (UNS) or database, stream, endpoint -> separate consumer products
```

The product specification is [`docs/PRD.md`](docs/PRD.md). Architecture decisions are
recorded in [`docs/adr/`](docs/adr/).

## Hardware compatibility

Development and v1.0 validation use **simulators only**. No compatibility with real PLCs
is claimed until hardware testing has been done and documented.

## Repository layout

| Path | Contents |
|---|---|
| `crates/` | Rust workspace crates (`heptgon-*`), the daemon `heptgond` and the CLI `heptgonctl` |
| `crates/connectors/` | Southbound connectors: `sim`, `opcua`, `s7`, `slmp`, `hostlink`, `mewtocol`, `mbus`, `http`, `file`, `mtconnect`, `dnp3`, `snmp`, `bacnet`, `iec104`, `ads`, `eip`, `fins`, `modbus`, `mqtt`, `sparkplug` |
| `schemas/` | JSON UNS and configuration schemas, and the Sparkplug field numbers the encoder is checked against |
| `testenv/` | Docker Compose test environment (Mosquitto, simulators) |
| `deploy/` | systemd and container packaging |
| `docs/` | PRD, ADRs, phase plans, connector and testing docs |

## Development

All development happens in a Linux dev container (`.devcontainer/`); see
[`CONTRIBUTING.md`](CONTRIBUTING.md).

## License

Copyright 2026 GONSTERS Lab UG. Licensed under the [Apache License, Version 2.0](LICENSE).

The third-party components keep their own licences: [THIRD-PARTY-LICENSES](THIRD-PARTY-LICENSES) and
[NOTICE](NOTICE).

Product and protocol names are trademarks of their owners. Heptgon is not affiliated with, endorsed
by or certified by them.
