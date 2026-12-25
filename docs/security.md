# Security

What Heptgon protects, how, and what it does not do. For the reporting process see [SECURITY.md](../SECURITY.md).

## Model

Heptgon runs next to machines, on a plant network. It reads from devices and publishes to a broker. It never writes to a device
(no write method exists in the connector SDK; the Modbus, S7 and SLMP crates have source tests that fail on a write function code, the other protocol clients can only build read requests, and most test servers count write and control requests).
The things worth attacking are the broker credentials, the device credentials, the management API token and the data in flight.

Most fieldbus protocols here (Modbus, S7, SLMP, FINS, EtherNet/IP, ADS, IEC 104, BACnet/IP, DNP3 without Secure Authentication, SNMPv2c, MTConnect, M-Bus) have **no
authentication or encryption**: anyone on the path can read or forge values, and Heptgon cannot detect it. Segment and
firewall the plant network. SNMPv3 support is our own implementation and has had no independent security audit.

| Asset | Protection | Where checked |
|---|---|---|
| Device (southbound) | read-only by construction; `testenv/check-no-writes.sh` counts write and control requests on the test servers: 0 | Phase 3 report, CI chaos job |
| Broker link | TLS with server verification always on, TLS 1.2 or 1.3 only (rustls safe defaults), system roots or your `ca_file`. There is no option to switch verification off | `tls_rejects_an_untrusted_broker` in `crates/heptgon-sink-json/tests/broker.rs` |
| OPC UA link | certificates are pinned by SHA-256 in a trust store; an unknown certificate is refused | `untrusted_certificates_fail_closed` in `crates/connectors/opcua/tests/opcua_sim.rs` |
| Secrets in config | only references (`${env:NAME}`, `${file:/abs/path}`); a plain value is refused and never echoed; a secret file readable by group or others is refused | `heptgon-config` tests, `secrets_never_print` |
| Secrets at run time | never logged, never in `/v1/config`, `/v1/status`, `/metrics` or the audit trail | `secrets_never_appear_in_logs_or_the_api` in `crates/heptgond/tests/chaos_connectors.rs` |
| Management API | listens on a loopback address only (the config refuses anything else); bearer token written fresh at every start with mode `0600`; `heptgonctl` never sends the token to a non-loopback address | `crates/heptgon-config/src/load.rs`, `heptgonctl` tests |
| Process | runs as a non-root user; systemd sandbox; container with read-only root and no capabilities | `deploy/systemd/heptgond.service`, `deploy/containers/smoke.sh` |
| Supply chain | `cargo deny` (licences, bans, sources) and `cargo audit` are required checks; CycloneDX SBOM per release; release artifacts signed (keyless) with build provenance | CI, `docs/release-process.md` |

## Audit trail

Every management action writes one structured log line with the target `audit`:

```
{"level":"INFO","fields":{"message":"audit","actor":"3fa91c2e","action":"reload","result":"ok", ...},"target":"audit"}
```

| `action` | When | Fields besides `actor`, `result` |
|---|---|---|
| `reload` | SIGHUP or `POST /v1/reload` (`actor` is `signal` for SIGHUP) | `config_sha256_before`, `config_sha256_after` |
| `test-read` | `POST /v1/connections/{id}/test-read` | `target` = connection id |
| `browse` | `GET /v1/connections/{id}/browse` | `target` = connection id |
| `config-view` | `GET /v1/config` | |
| `auth` | a request with a missing or wrong token (`result` = `denied`, level `warn`, no `actor`) | |

`actor` is the first 8 hex digits of the SHA-256 of the API token, never the token. No request body, no header and no wrong token is logged.
Read access to status, metrics and lists is not audited (they are polled constantly and change nothing).
With `--log-format json` filter on `"target":"audit"`; under systemd: `journalctl -u heptgond -o cat | grep '"target":"audit"'`.
Ship the journal to your log system for retention: Heptgon does not rotate or sign its logs.

## Hardening checklist

1. Install from the package or the image, not from a build tree. Run as `heptgon`, never as root.
2. Keep `/etc/heptgon/heptgon.yaml` mode `0640` `root:heptgon`. Put passwords in files with mode `0600` and reference them with `${file:...}`.
3. Use `mqtts://` to the broker, with a `ca_file` for a private CA. Give the gateway its own broker user with publish rights on its own topic tree only (`{ent}/{site}/#`, `spBv1.0/{group}/#`) and, if you use MQTT ingest, subscribe rights on the source topics only.
4. Do not expose the API. It is loopback only; reach it with `heptgonctl` on the host or through an SSH tunnel.
5. Give OPC UA a dedicated client certificate and trust only the server certificates you expect.
6. Rotate secrets by changing the file or variable and sending SIGHUP (`systemctl reload heptgond`).
7. Watch the `auth` audit entries and the metrics in [operations.md](operations.md).

## What Heptgon does not do

- No authentication of the broker beyond TLS and username/password (client certificates for MQTT are not supported in v1.0).
- No encryption of the queue files on disk. Protect the state directory (`0700`, owned by `heptgon`) and use disk encryption if the device can be stolen.
- Modbus TCP, S7, SLMP and plain MQTT carry no security of their own. Put them on an isolated network segment. OPC UA security is only as good as the policy you configure.
- No remote management API and no write-back. Both need a separate decision.
- No compatibility claim with real PLCs: all device tests run against simulators (see [connectors/](connectors/README.md)).

## Damaged answers

`hostile_answers_do_not_panic_any_connector` (chaos suite) damages the answers of every polled connector's
test server (flipped bytes, 0xFF runs, cut chunks) and requires no panic and good values afterwards. It is
not coverage-guided fuzzing and does not measure memory use. MQTT ingest is not covered. A protocol without
a checksum can deliver a damaged value as good.

## Size limits on what a device sends

An MTConnect document with more than 64 `xmlns`, or with more than 256 `=` between two `<`, is refused
before it is parsed: without this, one 8 MB answer could use all memory of the gateway or hold a CPU for
half a minute (NFR-06). An SNMPv3 engine ID outside 5 to 32 bytes is ignored.
