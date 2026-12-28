# Keyence KV (Host Link) connector

Reads a Keyence KV PLC over the Host Link (upper link) protocol on TCP
([ADR-0035](../adr/0035-hostlink-client.md)). **Read only.** Requirements: FR-C09, FR-C05, FR-M07.

```yaml
connector: hostlink
hostlink: { host: 10.0.0.60, port: 8501 }
points:
  - { path: speed, address: 'DM100', type: int16 }
  - { path: total, address: 'DM102', type: uint32 }
  - { path: alarm, address: 'DM110.3', type: bool }
  - { path: running, address: 'MR1201', type: bool }
```

A KV with the MC protocol (SLMP compatible) mode or EtherNet/IP can also be read with
[`slmp`](slmp.md) or [`eip`](eip.md).

## Addresses

| Device | Numbering | Types |
|---|---|---|
| `DM`, `EM`, `FM`, `ZF`, `TM` | decimal | int16, uint16, int32, uint32, float32; `.0` to `.15` for one bit (bool) |
| `W` | hexadecimal | as above |
| `R`, `MR`, `LR`, `CR` | channel and two digit bit: `MR1215` is channel 12, bit 15 | bool |
| `B`, `VB` | hexadecimal | bool |

32 bit values use two words, low word first. Neighbouring points are joined into one `RDS` of at
most 1,000 devices (512 for `TM`). A read the PLC refuses is repeated point by point, and the points
it still refuses get bad quality.

## Not supported

Text, timers and counters (`T`, `C`), index and special registers, the `X`/`Y`/`M`/`L` notation,
UDP.

## Serial line

With `device` instead of `host` and `port` the connector sends `CR` to start the communication and
expects `CC` ([config.md](../config.md#serial-lines)). This start follows the protocol description
and was tested against the test server on a pseudo-terminal only.

## Fidelity

No Keyence device was used. The test server was written for this project from the protocol as open
implementations describe it, not from a Keyence manual. The frame format and the word order were
compared by reading the source of `plc-comm-kv-hostlink` 4.2.0 (MIT, not a dependency). No
independent program has talked to the connector or to the test server. Test against your PLC before
you rely on a value, above all the word order of 32 bit values.
