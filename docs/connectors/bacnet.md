# BACnet/IP connector

Reads present value and status flags of objects in a BACnet/IP device. Own client
([ADR-0024](../adr/0024-bacnet-client.md)). **No writes, no device control.** Requirements:
FR-C09, FR-C05, FR-M07.

```yaml
connector: bacnet
bacnet: { host: 10.0.0.40 }
```

## Addresses

`object-type:instance`, long or short: `analog-input:1` / `ai:1`, `ao`, `av`, `bi`, `bo`, `bv`,
`mi` (multi-state input), `mo`, `mv`.

| Value in the device | Point type |
|---|---|
| Real | `float32` |
| Double | `float64` |
| Binary present value, Boolean | `bool` |
| Unsigned, multi-state, enumerated | `uint32` |
| Signed integer | `int32` |
| Character string (UTF-8) | `string` |

Status flags: `fault` gives `bad`; `out-of-service` or `overridden` give `uncertain` with the value.

## Known limits and simulator gaps

One request per object. Needs `ReadPropertyMultiple`. No discovery, BBMD, MS/TP routing,
segmentation, change-of-value or BACnet/SC. Tested against test devices written for this project.
**No claim of compatibility or BTL conformance is made.** No authentication: isolate the network.
