# Simulators and test servers (Phase 3)

Test tooling only. None of this is built into, linked into or shipped with Heptgon. Every server logs
its requests as JSON lines on stdout; a write or control request carries `"WRITE": true`, and the
read-only proofs (FR-C, plan section 6.5) fail if one appears.

Start (from the repo root):

```
testenv/compose/gen-certs.sh                  # broker TLS certificates
testenv/simulators/gen-opcua-certs.sh         # OPC UA certificates (throwaway, git-ignored)
docker compose -f testenv/compose/docker-compose.yml --profile sims up -d --build
```

| Server | Host port | Software | What it scripts |
|---|---|---|---|
| `modbus-sim` | 15020 (TCP) | `pymodbus` | `modbus/registers.json`: holding, input, coils, discrete inputs; a holding address that answers exception 2; `--delay-ms`, `--bad-frame` for fault tests; `--mode rtu` for a serial device |
| `opcua-sim` | 14840 (none), 14841 (Basic256Sha256) | `asyncua` | Folder `Plant` with `Temp`, `Counter`, `Flag`, `Name`, `Array`, `Fixed`; the secure endpoint trusts only `certs/trusted/` |
| `s7-sim` | 11102 | Snap7 server via `python-snap7` | DB1 (real, int, word, dint, dword, bits), merker word MW0, inputs, outputs |
| `slmp-sim` | 15007 | own Python server (standard library) | `slmp/server.py`: D, M and X devices; any command but batch read is logged as a write |
| `fins-sim` | 19600 (TCP and UDP) | own Python server (standard library) | `fins/server.py`: D, CIO, W, H areas; any command but memory area read is logged as a write |
| `eip-sim` | 14818 | own Python server (standard library) | `eip/server.py`: scripted tags; any service but tag read and its envelopes is logged as a write |
| `ads-sim` | 14898 | own Python server (standard library) | `ads/server.py`: scripted variables; anything but symbol lookup and sum read is logged as a write |
| `iec104-sim` | 12404 | own Python station (standard library) | `iec104/server.py`: single, double, scaled, float and counter objects; anything but general interrogation is logged as a write |
| `bacnet-sim` | 14808 (UDP) | own Python device (standard library) | `bacnet/server.py`: analog, binary and multi-state objects; any other service is logged as a write |
| `snmp-sim` | 11161 (UDP) | net-snmp `snmpd` | `snmp/snmpd.conf`: fixed values under `1.3.6.1.4.1.99999`; read-only community and users |
| `dnp3-sim` | 12000 | own Python (stdlib) | `dnp3/server.py`: fixed values, class 0 read; logs every request |
| `mtconnect-sim` | 15000 | own Python (stdlib) | `mtconnect/server.py`: a fixed `current` document; logs every request |
| `hostlink-sim` | 18501 | own Python (stdlib) | `hostlink/server.py`: DM, W and MR values; logs every command |
| `mewtocol-sim` | 19094 | own Python (stdlib) | `mewtocol/server.py`: DT, LD and R values; logs every command |
| `http-sim` | 18080 | own Python (stdlib) | `http/server.py`: one fixed JSON document; logs every request |
| `mbus-sim` | 11001 | own Python (stdlib) | `mbus/server.py`: meters 1 and 2; logs every request |
| `mqtt-publisher` | (publishes to `mosquitto`) | `paho-mqtt` | `plant/line1/{counter,temp,flag,text,bad}` every second, retained |

Modbus RTU: the same server behind a pseudo-terminal pair, no hardware needed:

```
socat -d -d pty,raw,echo=0,link=/tmp/ttyHEPT0 pty,raw,echo=0,link=/tmp/ttyHEPT1 &
python server.py --mode rtu --device /tmp/ttyHEPT1      # Heptgon opens /tmp/ttyHEPT0
```

## Fidelity limits (read before trusting a result)

- **All:** a simulator proves our protocol code against that simulator. It does **not** prove compatibility with a real PLC,
  gateway or server product, and no document may say it does.
- **Modbus TCP/RTU:** `pymodbus` is one implementation. Real devices differ in exception codes, timing, maximum block sizes,
  unit-id handling and word order. RTU runs over a pseudo-terminal: framing and CRC are exercised, **not** RS-485 timing,
  turnaround delay, noise or electrical behaviour.
- **OPC UA:** `asyncua` is a single stack. Interoperability with other vendors' servers, their security policies, certificate
  chains, user token policies and large address spaces is **not** shown. The server does not enforce node access-level bits,
  so a refused point is scripted as a node id that does not exist. Certificates are self-signed and valid for 30 days.
- **S7:** Snap7 emulates S7comm on a server. It says nothing about S7-1200/1500 PUT/GET access settings, optimised block
  access, PDU limits of real CPUs, or firmware behaviour.
- **SLMP:** our own server, written from the protocol description by the author of the connector. It says nothing about a
  real Mitsubishi or Keyence device.
- **FINS:** our own server, same author as the connector. It says nothing about a real Omron device.
- **EtherNet/IP:** our own server, same author as the connector. It says nothing about a real controller.
- **ADS:** our own server (cross-checked with the pyads test server). It says nothing about a real TwinCAT system.
- **IEC 104:** our own station, same author as the connector. It says nothing about a real RTU.
- **BACnet/IP:** our own device, same author as the connector. It says nothing about a real controller.
- **SNMP:** net-snmp is one agent. Vendor agents differ in MIBs, timing, engine id handling and limits.
- **DNP3:** our own test outstations only. Real outstations differ in default variations, fragmentation, addresses and Secure Authentication.
- **MTConnect:** real agents differ in schema version, data items and size; no TLS or authentication is supported.
- **M-Bus:** our own test meters only. Real meters differ in records, units, baud rates and multi-telegram answers.
- **MQTT:** synthetic payloads on one broker (Mosquitto); no broker-specific features.

## Licences

`asyncua` (LGPL-3.0) and Snap7 (LGPL-3.0 library) run in their own containers as separate processes. They are not linked,
not distributed and not in `Cargo.lock`. `pymodbus` (BSD) and `paho-mqtt` (EPL/EDL) are likewise container-only.
