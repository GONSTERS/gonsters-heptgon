# Configuration reference (Phase 1)

YAML, parsed with serde-saphyr (ADR-0008). Unknown keys are errors. The machine-readable
schema is [`schemas/config/heptgon.schema.json`](../schemas/config/heptgon.schema.json);
regenerate it with `UPDATE_SCHEMA=1 cargo test -p heptgon-config committed_schema`.
`heptgonctl schema` prints it. `heptgonctl validate --config FILE [--check-secrets]` checks a file.

Example: [`examples/sim-demo.yaml`](../examples/sim-demo.yaml).

## Secrets

A secret field (`password`, and any future one) must be a reference, never a literal:

- `${env:NAME}` reads an environment variable.
- `${file:/absolute/path}` reads a file. The file must not be readable by group or others.

A literal value is a validation error. Secrets are never logged or echoed in errors.
`--check-secrets` also resolves the references.

## `node`

| Key | Required | Meaning |
|---|---|---|
| `id` | yes | Node id, one topic segment. |
| `enterprise`, `site` | yes | First two topic levels. |
| `hierarchy` | no | Names of the levels below `site`, in order, ending with `asset` (for example `[line, asset]`). Allowed: `area`, `line`, `cell`, `asset`. |
| `api.bind` | no | Loopback `host:port` for the status API. Non-loopback is rejected. |
| `api.token_file` | no | Token file. Default `$STATE_DIRECTORY/api-token`, else `./heptgon-api-token`. |

## `sinks[]`

| Key | Default | Meaning |
|---|---|---|
| `id` | required | Unique sink id. |
| `type` | required | `mqtt-json` in Phase 1. |
| `url` | required | `mqtt://`, `mqtts://` host:port. |
| `mqtt_version` | `'3.1.1'` | `'3.1.1'` or `'5'`. |
| `qos` | `1` | `0` or `1`. QoS 2 is not supported. |
| `retain` | `true` | Retain `data` messages. `meta` and status are always retained. Replayed data is never retained. |
| `heartbeat_s` | `30` | Node status heartbeat, 1 to 3600. |
| `include_source_mapping` | `false` | Add connector name and address to `meta`. Off because addresses reveal plant internals. |
| `username`, `password` | none | `password` must be a secret reference. |
| `ca_file` | system roots | Extra CA for `mqtts://`. Requires `mqtts`. |
| `client_id` | `heptgon-{node}-{sink}` | MQTT client id. Must be unique per broker. |

## `connections[]`

| Key | Default | Meaning |
|---|---|---|
| `id` | required | Unique connection id, one topic segment. |
| `connector` | required | `sim` in Phase 1. |
| `asset` | required | Asset path matching `hierarchy`, for example `line1/press01`. |
| `interval_ms` | `1000` | Poll interval, 10 to 3600000. A point can override it. |
| `points[]` | required | See below. |
| `sim` | none | Simulator options, see below. |

### `points[]`

| Key | Required | Meaning |
|---|---|---|
| `path` | yes | 1 to 8 segments, becomes the topic tail. |
| `address` | yes | Connector-specific. For `sim`, a signal spec. |
| `type` | yes | `bool`, `int8`..`int64`, `uint8`..`uint64`, `float32`, `float64`, `string`, `bytes`, `datetime`, `json`. The source value is converted exactly or the sample is `bad` (`type_mismatch`). |
| `interval_ms` | no | Overrides the connection interval. |
| `unit`, `description` | no | Copied to `meta`. |
| `range.min`, `range.max` | no | Copied to `meta`. Informational. |

### `sim` options

| Key | Meaning |
|---|---|
| `seed` | Seed for the `random` signal, for reproducible runs. |
| `source_timestamps` | Emit source timestamps (`tsrc:"source"`). |
| `disconnect_every_s`, `disconnect_for_s` | Every N seconds drop the connection for M seconds. |
| `read_timeout_every_s`, `read_timeout_for_s` | Every N seconds make reads time out for M seconds. |

### `sim` addresses

`kind` or `kind:key=value,key=value[,fault=bad|uncertain|nan]`. Kinds: `sine`, `ramp`,
`counter`, `toggle`, `constant`, `random`. Example:
`sine:amplitude=1500,offset=1500,period_s=20`. `fault=` forces that point into a bad,
uncertain or NaN state, to test consumers.
