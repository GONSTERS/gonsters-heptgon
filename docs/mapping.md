# Mapping guide

How a point in the config becomes a message. One page, so you do not have to read two contracts to find a name.

```
connection.asset + point.path  ->  JSON UNS topic         {ent}/{site}/.../{asset}/data/{point.path}
                               ->  Sparkplug metric       spBv1.0/{group}/DDATA/{edge_node}/{device} , metric name = point.path
```

| Config | JSON UNS | Sparkplug B |
|---|---|---|
| `node.enterprise`, `node.site` | first two topic levels | default `group_id` = `{enterprise}-{site}` |
| `node.hierarchy` (for example `[line, asset]`) | the levels between site and `data` | not used; the asset path is the device |
| `connections[].asset` (`line1/press01`) | topic levels `line1/press01` | `device_id` = `line1.press01` |
| `points[].path` (`spindle/speed`) | topic tail after `data/` | metric name `spindle/speed` |
| `points[].type` | payload `v` (JSON number, string, bool, `null` when bad) | datatype table in [sparkplug.md](sparkplug.md) |
| `points[].unit` | `meta` topic (`unit`) | DBIRTH property `engUnit` |
| `points[].scale`, `bit`, `deadband`, `heartbeat_s` | applied before the sink: both sinks see the same value | same |
| quality (`good`, `uncertain`, `bad`) | `q`, and the reason in `qr` | property `Quality` (192, 64, 0) and `is_null` for bad; the reason is not sent |
| `seq`, `ep` | `seq`, `ep` | not used: Sparkplug has its own `seq` and `bdSeq` |
| replayed sample | `"replay": true`, never retained | `is_historical` |

Rules that hold for both:

1. The transform order is fixed: `scale` or `bit` on the raw value, conversion to the declared `type`, then `deadband`. A suppressed sample takes no sequence number.
2. A point that cannot be read is published with quality `bad` and no value. The last good value is never shown as good.
3. Both sinks read the same samples from their own durable queue. A slow or broken sink does not slow the other one.
4. Southbound is read only. There is no mapping in the other direction; Sparkplug `NCMD` accepts rebirth only, `DCMD` is ignored.

Related: [config.md](config.md) for every key, [json-uns.md](json-uns.md) and [sparkplug.md](sparkplug.md) for the two contracts,
[connectors/](connectors/README.md) for the address format of each protocol.
