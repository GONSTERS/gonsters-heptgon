# KNX connector

Reads a KNX installation through a KNXnet/IP interface or router, by tunnelling. Own client
([ADR-0062](../adr/0062-knx-client.md)). **It never writes to the bus.** Requirements: FR-C09,
FR-C05, FR-M07.

## Options

```yaml
connector: knx
knx: { host: 10.0.0.30, read_at_start: false }
points:
  - { path: room/temperature, address: 3/1/10, type: float32 }
```

`port` is 3671. Values arrive when a telegram is on the bus. With `read_at_start: true` the
connector asks once for each group after it connects (`GroupValueRead`), one at a time; a device
answers only if the read flag of its object is set.

## Addresses and types

The address is a group address: `main/middle/sub`, `main/sub` or the number.

| Point type | Value on the bus | Datapoint types |
|---|---|---|
| `bool` | 1 bit | 1.x |
| `uint8`, `int8` | 1 byte | 5.x, 6.x |
| `uint16`, `int16` | 2 bytes | 7.x, 8.x |
| `uint32`, `int32` | 4 bytes | 12.x, 13.x |
| `float32` | 2 or 4 bytes | 9.x, 14.x |
| `string` | 14 bytes, ISO 8859-1 | 16.x |

A value of another length is `bad` with `type_mismatch`. A percentage (5.001) arrives as 0 to 255:
use `scale: 0.392157`. Until the first telegram of a group, its point is `bad` with `stale`.

## Known limits

One tunnel of the interface is taken, and interfaces have few. No KNX Secure, no routing
(multicast), no USB. Tested against a test interface written for this project. **No claim of
compatibility with any product is made.** KNXnet/IP without Secure has no authentication and no
encryption: isolate the network.
