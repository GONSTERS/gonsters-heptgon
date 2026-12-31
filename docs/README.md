# Heptgon documentation

| I want to... | Read |
|---|---|
| try it in ten minutes | [quickstart.md](quickstart.md) |
| install it on a Linux host or in a container | [packaging.md](packaging.md) |
| write the config | [config.md](config.md), examples in [`examples/`](../examples/) |
| connect a device | [connectors/](connectors/README.md): Modbus, OPC UA, S7, SLMP, M-Bus, MTConnect, DNP3, SNMP, BACnet/IP, 60870-5-104, ADS, EtherNet/IP, FINS, Host Link, MEWTOCOL, HTTP, file, Sparkplug and MQTT ingest |
| know what topic or metric a point becomes | [mapping.md](mapping.md) |
| consume the JSON topics | [json-uns.md](json-uns.md) (contract `uns-json/1`, schemas in [`schemas/json-uns/`](../schemas/json-uns/v1/)) |
| consume Sparkplug B | [sparkplug.md](sparkplug.md) |
| send to Kafka, an HTTPS endpoint, InfluxDB or PostgreSQL | [config.md](config.md#sinks) |
| use a serial line | [config.md](config.md), the pages of the connectors |
| sign in with a directory or single sign-on | [ui.md](ui.md#sign-in-with-a-directory-ldap-active-directory) |
| report a vulnerability, see the security checks | [SECURITY.md](../SECURITY.md), [security-reports/](security-reports/README.md) |
| send to AWS IoT Core | [aws.md](aws.md) |
| send to Azure (untested) | [azure.md](azure.md) |
| run it, size the queue, read the metrics, reload | [operations.md](operations.md) |
| build a signed apt and dnf repository | [../deploy/repo/](../deploy/repo/README.md) |
| run it on Kubernetes or k3s | [../deploy/helm/](../deploy/helm/README.md) |
| change the config of many gateways at once | [../deploy/fleet/](../deploy/fleet/README.md) |
| see what a run delivered, and how to measure your own | [benchmarks.md](benchmarks.md) |
| see the gateway in a browser (optional web UI) | [ui.md](ui.md) |
| secure it, read the audit trail | [security.md](security.md) |
| read the user manual (English, Indonesian) | [user-manual.md](user-manual.md), [user-manual.id.md](user-manual.id.md); as web pages: `node crates/heptgon-ui/web/scripts/site.ts <folder>`, or run the "docs site" workflow to publish them |
| fix a problem | [troubleshooting.md](troubleshooting.md) |
| call the management API | [`schemas/api/openapi.yaml`](../schemas/api/openapi.yaml), `heptgonctl --help` |
| cut a release | [release-process.md](release-process.md) |
| understand why it is built this way | [PRD.md](PRD.md), [adr/](adr/) |
