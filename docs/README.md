# Heptgon documentation

| I want to... | Read |
|---|---|
| try it in ten minutes | [quickstart.md](quickstart.md) |
| install it on a Linux host or in a container | [packaging.md](packaging.md) |
| write the config | [config.md](config.md), examples in [`examples/`](../examples/) |
| connect a device | [connectors/](connectors/README.md): Modbus, OPC UA, S7, SLMP, M-Bus, MTConnect, DNP3, SNMP, BACnet/IP, 60870-5-104, ADS, EtherNet/IP, FINS, MQTT ingest |
| know what topic or metric a point becomes | [mapping.md](mapping.md) |
| consume the JSON topics | [json-uns.md](json-uns.md) (contract `uns-json/1`, schemas in [`schemas/json-uns/`](../schemas/json-uns/v1/)) |
| consume Sparkplug B | [sparkplug.md](sparkplug.md) |
| send to AWS IoT Core | [aws.md](aws.md) |
| send to Azure (untested) | [azure.md](azure.md) |
| run it, size the queue, read the metrics, reload | [operations.md](operations.md) |
| see the gateway in a browser (optional web UI) | [ui.md](ui.md) |
| secure it, read the audit trail | [security.md](security.md) |
| fix a problem | [troubleshooting.md](troubleshooting.md) |
| call the management API | [`schemas/api/openapi.yaml`](../schemas/api/openapi.yaml), `heptgonctl --help` |
| cut a release | [release-process.md](release-process.md) |
| understand why it is built this way | [PRD.md](PRD.md), [adr/](adr/) |
