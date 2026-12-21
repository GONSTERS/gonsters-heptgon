# Heptgon documentation

| I want to... | Read |
|---|---|
| try it in ten minutes | [quickstart.md](quickstart.md) |
| install it on a Linux host or in a container | [packaging.md](packaging.md) |
| write the config | [config.md](config.md), examples in [`examples/`](../examples/) |
| connect a device | [connectors/](connectors/README.md): Modbus, OPC UA, S7, MQTT ingest |
| know what topic or metric a point becomes | [mapping.md](mapping.md) |
| consume the JSON topics | [json-uns.md](json-uns.md) (contract `uns-json/1`, schemas in [`schemas/json-uns/`](../schemas/json-uns/v1/)) |
| consume Sparkplug B | [sparkplug.md](sparkplug.md) |
| run it, size the queue, read the metrics, reload | [operations.md](operations.md) |
| secure it, read the audit trail | [security.md](security.md) |
| fix a problem | [troubleshooting.md](troubleshooting.md) |
| call the management API | [`schemas/api/openapi.yaml`](../schemas/api/openapi.yaml), `heptgonctl --help` |
| cut a release | [release-process.md](release-process.md), [release-checks.md](release-checks.md) |
| understand why it is built this way | [PRD.md](PRD.md), [adr/](adr/), [plans/](plans/), [testing/](testing/README.md) |
