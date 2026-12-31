# Connector documentation

One page per connector: options, addressing, data types, quality, limits, and what the test
servers do **not** prove. Option tables are in [../config.md](../config.md).

| Connector | Page | Direction | Library | Tested against |
|---|---|---|---|---|
| `modbus` (TCP and RTU) | [modbus.md](modbus.md) | read (poll) | own code | `pymodbus`, an in-process server, a pseudo-terminal |
| `mqtt` (ingest) | [mqtt.md](mqtt.md) | subscribe (push) | the shared `heptgon-mqtt` client | Mosquitto and a scripted publisher |
| `opcua` | [opcua.md](opcua.md) | read, browse, subscribe | `async-opcua` ([ADR-0017](../adr/0017-opcua-client-library.md)) | `asyncua` |
| `s7` | [s7.md](s7.md) | read (poll) | own code ([ADR-0018](../adr/0018-s7-client-library.md)) | Snap7 server, an in-process server |
| `slmp` (Mitsubishi) | [slmp.md](slmp.md) | read (poll) | own code ([ADR-0019](../adr/0019-slmp-client.md)) | a Python test server, an in-process server |
| `fins` (Omron) | [fins.md](fins.md) | read (poll) | own code ([ADR-0020](../adr/0020-fins-client.md)) | a Python test server, an in-process server |
| `eip` (EtherNet/IP) | [eip.md](eip.md) | read (poll) | own code ([ADR-0021](../adr/0021-ethernet-ip-client.md)) | a Python test server, an in-process server |
| `ads` (Beckhoff) | [ads.md](ads.md) | read (poll) | own code ([ADR-0022](../adr/0022-ads-client.md)) | a Python test server, an in-process server, the `pyads` test server |
| `iec104` (IEC 60870-5-104) | [iec104.md](iec104.md) | read (interrogation) | own code ([ADR-0023](../adr/0023-iec104-client.md)) | a Python test station, an in-process station |
| `knx` (KNXnet/IP tunnelling) | [knx.md](knx.md) | subscribe (group telegrams) | own code ([ADR-0062](../adr/0062-knx-client.md)) | an in-process test interface |
| `bacnet` (BACnet/IP) | [bacnet.md](bacnet.md) | read (poll) | own code ([ADR-0024](../adr/0024-bacnet-client.md)) | a Python test device, an in-process device |
| `snmp` | [snmp.md](snmp.md) | read (GET) | own code, RustCrypto primitives ([ADR-0025](../adr/0025-snmp-client.md)) | net-snmp |
| `dnp3` | [dnp3.md](dnp3.md) | read (class 0) | own code ([ADR-0026](../adr/0026-dnp3-client.md)) | own test servers; opendnp3 once by hand |
| `mtconnect` | [mtconnect.md](mtconnect.md) | read (`current`) | `hyper`, `roxmltree` ([ADR-0027](../adr/0027-mtconnect-client.md)) | own test agents; cppagent once by hand |
| `hostlink` (Keyence) | [hostlink.md](hostlink.md) | read (`RDS`) | own code ([ADR-0035](../adr/0035-hostlink-client.md)) | own Python test server and an in-process one; no independent check |
| `mewtocol` (Panasonic) | [mewtocol.md](mewtocol.md) | read (`RD`, `RCC`) | own code ([ADR-0036](../adr/0036-mewtocol-client.md)) | own Python test server and an in-process one; no independent check |
| `http` | [http.md](http.md) | read (`GET`) | `hyper`, `rustls` ([ADR-0038](../adr/0038-http-polling.md)) | own test server and in-process ones |
| `file` | [file.md](file.md) | read | own code ([ADR-0039](../adr/0039-file-ingestion.md)) | real files |
| `mbus` | [mbus.md](mbus.md) | read (`REQ_UD2`) | own code ([ADR-0028](../adr/0028-mbus-client.md)) | own test meters; frames checked once with pyMeterBus |
| `sparkplug` | [sparkplug.md](sparkplug.md) | subscribe (push) | own code ([ADR-0040](../adr/0040-sparkplug-ingest.md)) | messages built by this project |
| `plugin`: SQL | [sql.md](sql.md) | read (`select`) | `tokio-postgres` ([ADR-0042](../adr/0042-sql-polling-plugin.md)) | PostgreSQL 17 |
| `sim` | [../config.md](../config.md) | generated | none | nothing to test against |

Rules that hold for every connector:

- **Read-only.** There is no write, method call or control path. The Modbus, S7 and SLMP crates
  have a test that fails if a write function code appears in their source; the other clients only
  have builders for read requests. The test servers that can log requests record every write or
  control request (`testenv/check-no-writes.sh`); the SNMP agent cannot.
- **Protect the plant network.** Except OPC UA, SNMPv3 and MQTT over TLS, these protocols carry no
  authentication or encryption. Anyone on the path can read or forge values. Put the devices and
  Heptgon on a separate, firewalled network.
- **Bad is bad.** When a source is down or refuses a point, the sample has quality `bad`, no value
  and a reason. A value is never invented or kept from before.
- **Simulators only.** Nothing here claims compatibility with a real PLC, gateway or server
  product. Each page lists what the test server cannot show.
