# Heptgon

**Connect Anything. Unify Everything.**

Heptgon is an industrial edge connectivity gateway for Linux (x86_64 and aarch64).
It reads data from southbound industrial sources (OPC UA, Siemens S7, Modbus TCP/RTU,
MQTT and future connectors), normalises it into a canonical model, maps it into an
ISA-95-inspired asset hierarchy, and publishes it to an external MQTT broker as a
Unified Namespace (UNS) in **both JSON and Sparkplug B** formats.

> **Status: pre-alpha (Phase 2.5, Sparkplug B).** The simulator source and both sinks work end to
> end: JSON UNS and Sparkplug B, each with its own durable queue, replay after outages, hot
> reload, a local REST API and `heptgonctl`. Real connectors are later phases.
> See [`docs/plans/`](docs/plans/) for the current phase, [`docs/quickstart.md`](docs/quickstart.md)
> to run it, [`docs/operations.md`](docs/operations.md) to operate it,
> [`docs/json-uns.md`](docs/json-uns.md) and [`docs/sparkplug.md`](docs/sparkplug.md) to consume it.

## Scope

Heptgon is a connectivity and UNS publishing product. It is **not**:

- a historian, dashboard, MES, digital twin, analytics or cloud platform
- a SCADA or control system: all connectors are **read-only**, and there is no PLC write-back in v1.0
- a web UI (v1.0 ships a CLI, `heptgonctl`, and a localhost REST API)
- available for Windows

UNS consumers are separate software.

## Architecture

```
OPC UA | S7 | Modbus | MQTT | simulator
   -> connector runtime -> canonical samples -> mapping / processing
   -> durable per-sink queue -> JSON UNS sink / Sparkplug B sink
   -> external MQTT broker (UNS) -> separate consumer products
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
| `crates/connectors/` | Southbound connectors: `sim`, `opcua`, `s7`, `modbus`, `mqtt` |
| `schemas/` | JSON UNS and configuration schemas, and the Sparkplug field numbers the encoder is checked against |
| `testenv/` | Docker Compose test environment (Mosquitto, simulators) |
| `deploy/` | systemd and container packaging |
| `docs/` | PRD, ADRs, phase plans, connector and testing docs |

## Development

All development happens in a Linux dev container (`.devcontainer/`); see
[`CONTRIBUTING.md`](CONTRIBUTING.md).

## License

Copyright 2026 GONSTERS. Licensed under the [Apache License, Version 2.0](LICENSE).
