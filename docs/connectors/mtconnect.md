# MTConnect connector

Reads an MTConnect agent (machine tools, robots, additive equipment) over HTTP
([ADR-0027](../adr/0027-mtconnect-client.md)). **GET only.** Requirements: FR-C09, FR-C05, FR-M07.

## Options

```yaml
connector: mtconnect
mtconnect: { host: 10.0.0.70, port: 5000, device: mill }
```

## Addresses and types

The address is the `dataItemId`.

| Point type | Value text |
|---|---|
| `int32`, `int64`, `uint32`, `uint64`, `float32`, `float64` | a number that fits |
| `bool` | `true`/`false`, `ON`/`OFF` |
| `string` | anything, for example `ACTIVE` |

A condition item reads as `Normal`, `Warning` or `Fault` (the most severe one active).
`UNAVAILABLE` and unknown ids are `bad`, `source_reported`. The agent's timestamp becomes the
source timestamp.

Checked once, by hand, against the reference agent (`mtconnect/agent`, cppagent 2.8) with a small
adapter; this is not part of CI.

## Known limits and simulator gaps

Plain HTTP without authentication: anyone on the path can read or forge values. `current` only: no
`sample` streaming, so changes between scans are missed. No assets, no time series. **No claim of
compatibility with any product is made.**
