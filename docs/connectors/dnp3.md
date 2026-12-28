# DNP3 connector (experimental)

Reads an outstation (RTU, IED, recloser controller, pump station) over TCP. Own client
([ADR-0026](../adr/0026-dnp3-client.md)). **No control, no write, no time sync.**
Requirements: FR-C09, FR-C05, FR-M07.

## Options

```yaml
connector: dnp3
dnp3: { host: 10.0.0.60, outstation_address: 10, master_address: 1 }
```

## Addresses and types

| Address | Object group | Point type |
|---|---|---|
| `bi:N` binary input, `bo:N` binary output status | 1, 10 | `bool` |
| `counter:N` | 20 | `uint32`, `int64` |
| `ai:N` analog input, `ao:N` analog output status | 30, 40 | integer variations: `int16`, `int32`, `int64`, `float64`, `float32` (up to 24 bits); float variations: `float32`, `float64` |

The outstation chooses the variation; a value that does not fit the point type is `bad`, reason
`type_mismatch`.

## Quality

| Object flags | Sample |
|---|---|
| online | good |
| offline or restart | `bad`, `source_reported` |
| communication lost | `bad`, `comm_failure` |
| forced, chatter or over-range | `uncertain` |

A point that is not in the class 0 answer is `bad`, `source_reported`. Variations without flags
are good.

## How it reads

Each scan is one class 0 read, however few points are configured. Unsolicited responses are
acknowledged and ignored.

## Known limits and simulator gaps

Checked once, by hand, against an opendnp3 outstation (through the `dnp3-python` bindings), which
is not part of CI. Its default analog variation is a 32-bit integer, so fractions are cut off by
the outstation; configure a float variation there if you need them.

No Secure Authentication: anyone on the path can read or forge values. No events, no frozen
counters, no double-bit inputs. A serial line (`device` instead of `host` and `port`,
[config.md](../config.md#serial-lines)) was tested on a pseudo-terminal only. No claim of compatibility with any product is made.
