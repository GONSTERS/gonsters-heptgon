# Review: device inventory (2027-01-01)

Scope: the change that reads what a device says it is (branch `phase-11/ui`), reviewed by its author.
Not an independent audit.

## What was added

- `Connector::identify` in eight connectors. Each request is a read: S7 system status lists 0x0011 and
  0x001C, EtherNet/IP ListIdentity, Modbus 0x2B/0x0E, SLMP read type name, FINS controller data read,
  ADS ReadDeviceInfo, OPC UA BuildInfo, SNMP GET. No write or control request can be built (FR-M07).
- `GET /v1/connections/{id}/identity` (API token), `POST /api/connections/{id}/identity` in the web UI
  (Engineer, TLS, active session, audited), `heptgonctl inventory`.

## Checked

- Device text is untrusted: control characters are removed and each field is cut at 128 characters.
  CSV cells that start like a formula get a `'` (CLI and browser). The pages render text only.
- One request per second per connection, one test at a time per connection, timeouts capped.
- Multi-part answers are bounded (S7: 16 parts; Modbus: 8 answers); frame lengths are the ones the
  read path already enforces.

## Result

No findings.

## Not checked

- No coverage-guided fuzzing; the S7, EtherNet/IP and Modbus parsers have random-byte property tests only.
- No real devices; canned answers in `tests/identity.rs` of each connector. OPC UA identify has no test.
