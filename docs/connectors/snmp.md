# SNMP connector

Reads objects of an SNMP agent (UPS, power distribution, network gear, environmental sensors)
with GET. Own client ([ADR-0025](../adr/0025-snmp-client.md)). **No SET, no traps.**
Requirements: FR-C09, FR-C05, FR-M07.

## Options

SNMPv3 with encryption (recommended):

```yaml
connector: snmp
snmp:
  host: 10.0.0.50
  username: monitor
  auth_password: ${env:SNMP_AUTH}
  priv_password: ${env:SNMP_PRIV}
```

SNMPv2c sends the community in clear text; use it only where v3 is unavailable, with a read-only
community and a restricted network:

```yaml
snmp: { host: 10.0.0.50, version: v2c, community: "${env:SNMP_COMMUNITY}" }
```

## Addresses and types

The numeric object identifier, for example `1.3.6.1.2.1.1.3.0` (no MIB names).

| SNMP type | Point type |
|---|---|
| INTEGER, Counter32, Gauge32, TimeTicks, Counter64 | `int32`, `int64`, `uint32`, `uint64` (must fit) |
| TruthValue (1 true, 2 false) | `bool` |
| OCTET STRING (UTF-8), OBJECT IDENTIFIER | `string` |

A missing object is `bad`, reason `source_reported`.

## How it reads

Up to 20 objects per GET; a `tooBig` answer splits the request. A wrong password usually shows as
a timeout, because agents do not answer it in a way that can be trusted.

## Known limits and simulator gaps

No AES-192/256, no SHA-384/512, no context name, no walk. Tested against net-snmp only; Counter64 decoding is covered by a unit test, not
against an agent. **No claim
of compatibility with any product is made.**
