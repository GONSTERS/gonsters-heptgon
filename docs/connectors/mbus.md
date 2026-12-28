# M-Bus connector

Reads utility meters (heat, water, gas, electricity) through a transparent M-Bus to TCP gateway
([ADR-0028](../adr/0028-mbus-client.md)). **Read only.** Requirements: FR-C09, FR-C05, FR-M07.

## Options

```yaml
connector: mbus
mbus: { host: 10.0.0.80, port: 10001 }
timeout_ms: 10000   # shared between the meters of this connection
```

A level converter on a serial port is used with `device` instead of `host` and `port`
([config.md](../config.md#serial-lines)); this was tested on a pseudo-terminal only.

## Addresses and types

`primary:record`: the primary address (1 to 250) and the position of the record in the answer,
from 0. Check the meter's manual or an M-Bus tool for the order.

Values are scaled to the base unit (Wh, J, m3, kg, W, m3/h, degrees C, K, bar, s, V, A). Use
`float64` unless the value is always whole.

| Situation | Sample |
|---|---|
| meter status reports low power or an error | `uncertain` |
| record taken during an error state, or missing | `bad`, `source_reported` |
| date, text unit or another unit extension | `bad`, `type_mismatch` |
| meter does not answer | `bad`, `timeout`; other meters are still read |

## Known limits and simulator gaps

The test meters' frames were decoded once, by hand, with `pyMeterBus` 0.8.5 to the same values and
units; this is not part of CI.

M-Bus has no authentication or encryption here: anyone on the path can read or forge values. No
secondary addressing, no wireless M-Bus, only the first telegram of a meter. **No claim of
compatibility with any product is made.**
