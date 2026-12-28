# Panasonic MEWTOCOL connector

Reads a Panasonic FP PLC over MEWTOCOL-COM on TCP ([ADR-0036](../adr/0036-mewtocol-client.md)).
**Read only.** Requirements: FR-C09, FR-C05, FR-M07.

```yaml
connector: mewtocol
mewtocol: { host: 10.0.0.70, port: 9094, station: 1 }
points:
  - { path: speed, address: 'DT100', type: int16 }
  - { path: total, address: 'DT102', type: uint32 }
  - { path: alarm, address: 'DT110.3', type: bool }
  - { path: running, address: 'R10A', type: bool }
```

`port` has no default: use the port set in the PLC's connection configuration (9094 above is only
an example).

## Addresses

| Address | Meaning | Types |
|---|---|---|
| `DT`, `LD`, `FL` + number | data, link data and file registers | int16, uint16, int32, uint32, float32; `.0` to `.15` for one bit (bool) |
| `WX`, `WY`, `WR`, `WL` + number | 16 contacts as one word | as above |
| `X`, `Y`, `R`, `L` + word number + hex digit | one contact: `R10A` is word 10, bit 10 | bool |

32 bit values use two words, low word first. Neighbouring points are joined into one read of at
most 27 words. A read the PLC refuses is repeated point by point, and the points it still refuses
get bad quality.

## Not supported

Text, timers and counters, index and system registers, the `<` header, multiple frames and UDP.

## Serial line

The same frames go over a serial port with `device` instead of `host` and `port`
([config.md](../config.md#serial-lines)). Set 8 data bits on the PLC; 7 data bits are not offered.

## Fidelity

No Panasonic device was used. The test server was written for this project from Panasonic's
manual, by the same author as the connector. No independent program has talked to the connector or
to the test server. Test against your PLC before you rely on a value, above all the word order of
32 bit values.
