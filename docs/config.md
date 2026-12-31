# Configuration reference

YAML, parsed with serde-saphyr (ADR-0008). Unknown keys are errors. The machine-readable
schema is [`schemas/config/heptgon.schema.json`](../schemas/config/heptgon.schema.json);
regenerate it with `UPDATE_SCHEMA=1 cargo test -p heptgon-config committed_schema`.
`heptgonctl schema` prints it. `heptgonctl validate FILE [--check-secrets]` checks a file.

Example: [`examples/sim-demo.yaml`](../examples/sim-demo.yaml).

## Secrets

A secret field (`password`, and any future one) must be a reference, never a literal:

- `${env:NAME}` reads an environment variable.
- `${file:/absolute/path}` reads a file. The file must not be readable by group or others.

A literal value is a validation error. Secrets are never logged or echoed in errors.
`--check-secrets` also resolves the references.

No URL takes a user or password: `user:password@host` is refused in `sinks[].url`, `mqtt.url`, `opcua.endpoint` and
`opcua.application_uri` (any `@` after `://`; write a `@` of an OPC UA path as `%40`). Use `username` and `password` of the sink or
of the `mqtt` block, and `auth: user` with `username` and `password` for OPC UA.

**MQTT passwords need TLS.** With `mqtt://` a password, and all data, can be read and changed on the way. Since 1.4.0 a
password over `mqtt://` to another host is refused (a sink, `mqtt` or `sparkplug` connection, and `fleet` of
`heptgon-ui`). Use `mqtts://`. If you accept the risk, set `allow_password_without_tls: true` in that entry;
`heptgond` then warns at each start. This machine (`localhost`, a loopback address) needs no option.

**Upgrading to 1.4.0.** A config that 1.3.1 only warned about stops `heptgond` from starting. Change it, or add the
option, and run `heptgonctl validate FILE` of the new version before the restart.

**Upgrading.** Before this check, `opcua.endpoint` (and `opcua.application_uri`) took a user and password. A config that has one is
now refused: `heptgond` does not start with it, and a reload keeps the old config. Before you upgrade, take it out of the URL, set
`auth: user` and `username`, and put the password into a file or an environment variable that `password` refers to. Then run
`heptgonctl validate FILE`.

`heptgond` can keep such files itself, in `<state_dir>/secrets`: `PUT /v1/secrets/{name}` or the web UI ([ui.md](ui.md#passwords)).
A new value behind the same reference is used when the entry that names it restarts, not at a reload of an unchanged entry.

Every file that the config names and `heptgond` reads (secret files, `ca_file`, certificates, keys, trust store) must be a regular
file, or a link to one, of at most 1 MiB. A trust store directory holds at most 1024 certificates and 1 MiB in all.

## `node`

| Key | Required | Meaning |
|---|---|---|
| `id` | yes | Node id, one topic segment. |
| `enterprise`, `site` | yes | First two topic levels. |
| `hierarchy` | no | Names of the levels below `site`, in order, ending with `asset` (for example `[line, asset]`). Allowed: `area`, `line`, `cell`, `asset`. |
| `api.bind` | no | Loopback `host:port` for the status API. Non-loopback is rejected. |
| `time.ntp_server` | no | `host` or `host:port` (default port 123). Compare the clock with it; unset, no request is made. See [Clock](operations.md#clock). |
| `time.max_offset_ms`, `time.interval_s`, `time.max_source_offset_s` | no | 500, 300, 60 |
| `api.token_file` | no | Token file. Default `$STATE_DIRECTORY/api-token`, else `./heptgon-api-token`. Written with mode `0600`. If the environment variable `HEPTGON_SHARED_TOKEN_FILE` holds an absolute path, the daemon also writes a `0640` copy there; every member of that file's group can then manage the daemon. Only the daemon's user and root may have write permission for its directory: whoever can write there can replace the copy. The daemon does not start if the path is relative, if it is the main token file, or if the copy cannot be written. |
| `api.metrics_token_file` | no | A file with a second token that opens `GET /metrics` only, for Prometheus. You write it: one token of at least 32 visible characters, for example `openssl rand -hex 32`. `heptgond` reads it at start and does not start if it cannot read it or the token is shorter. It must not be the API token file. |
| `standby` | no | `{ of: <node id>, takeover_after_s: 30 }`: read the devices only while that gateway is away ([operations.md](operations.md#active-and-standby)). |

## `sinks[]`

| Key | Default | Meaning |
|---|---|---|
| `id` | required | Unique sink id. |
| `type` | required | `mqtt-json` (JSON UNS), `mqtt-sparkplug` (Sparkplug B v3.0), `http-push` (JSON UNS in HTTPS POST requests), `kafka`, `influxdb` or `postgresql`. They are separate sinks: each has its own queue and lifecycle, and you can run several at once. |
| `url` | required | `mqtt://`, `mqtts://` host:port; for `http-push` and `influxdb` `https://` or `http://` with a path; for `postgresql` `postgresql://host/database`; for `kafka` `kafkas://` or `kafka://` host:port. |
| `mqtt_version` | `'3.1.1'` | `'3.1.1'` or `'5'`. |
| `qos` | `1` | `0` or `1`. QoS 2 is not supported. For `mqtt-sparkplug` see the note below: the specification says QoS 0, Heptgon defaults to 1. |
| `retain` | `true` | `mqtt-json` only. Retain `data` messages. `meta` and status are always retained. Replayed data is never retained. |
| `allow_password_without_tls` | `false` | MQTT sinks. Permit a password over `mqtt://` to another host. |
| `retained_refresh` | `true` | `mqtt-json` only. After a reconnect, publish the last values again as retained messages. Set `false` on an active gateway that has a [standby](operations.md#active-and-standby). The next value of a point is retained as usual. |
| `heartbeat_s` | `30` | `mqtt-json` only. Node status heartbeat, 1 to 3600. |
| `include_source_mapping` | `false` | `mqtt-json` only. Add connector name and address to `meta`. Off because addresses reveal plant internals. |
| `username`, `password` | none | `password` must be a secret reference. |
| `ca_file` | system roots | Extra CA for `mqtts://`. Requires `mqtts`. |
| `client_cert_file`, `client_key_file` | none | Mutual TLS: a PEM certificate (with any intermediates) and its key, not encrypted. Both or neither; `mqtts` only. Read when the daemon starts or the entry restarts. |
| `client_id` | `heptgon-{node}-{sink}` | MQTT client id. Must be unique per broker. |
| `queue` | required | Durable queue in front of the sink, see below. |

### Sparkplug B sink (`type: mqtt-sparkplug`)

Publishes Sparkplug B v3.0 (`spBv1.0/{group_id}/{type}/{edge_node_id}[/{device_id}]`, protobuf). One
device per asset; the device id is the asset path with `/` replaced by `.`. See
`docs/sparkplug.md` for the lifecycle, the type mapping and what the sink does not do.

| Key | Default | Meaning |
|---|---|---|
| `group_id` | `{enterprise}-{site}` | Sparkplug group id. |
| `edge_node_id` | node id | Sparkplug edge node id. |
| `primary_host_id` | none | Wait for this Sparkplug host (`spBv1.0/STATE/<id>`) before the births. If the host goes offline the node sends NDEATH, disconnects and starts a new session when the host is back. One host, no failover. |
| `rebirth_min_interval_s` | `5` | A host can ask for a rebirth with `Node Control/Rebirth`. At most one is carried out per this many seconds, 1 to 3600; the rest are counted and ignored. |

`group_id`, `edge_node_id` and `primary_host_id` become topic levels: 1 to 128 bytes, none of `/`, `+`,
`#` or NUL. Config validation rejects two assets whose device ids are equal (`a.b/c` and `a/b.c`), and
two Sparkplug sinks with the same broker, `group_id` and `edge_node_id`. The keys `retain`, `heartbeat_s` and
`include_source_mapping` belong to `mqtt-json` and are rejected here, and the keys above are rejected
for `mqtt-json`, so a typo never goes unnoticed.

**QoS.** The Sparkplug specification fixes QoS 0 for births, data and death messages. Heptgon's
`qos` defaults to `1` so that a record leaves the queue only after the broker acknowledged it
(FR-R02); this deviates from the specification (ADR-0014). With `qos: 0` the record leaves the queue
when the client wrote it and an outage can lose what was in flight. The Last Will is always QoS 1.
Use `qos: 0` if a host cannot accept QoS 1 from an edge node.

**Commands.** Southbound is read-only. The only command accepted is `Node Control/Rebirth` = true on `NCMD`.
Every other command metric and every `DCMD` is ignored, counted and logged by name only (FR-S07).

### HTTPS push sink (`type: http-push`)

POSTs the [JSON UNS](json-uns.md) messages to one URL, as `application/json`:

```json
[{"topic":"e/s/line/asset/data/x","payload":{"v":1,"q":"good","ts":"…","seq":7,"ep":"…","replay":false}}]
```

| Key | Default | Meaning |
|---|---|---|
| `batch_max` | `100` | Most messages in one request, 1 to 1000. A request also ends at about 512 KiB. |

```yaml
sinks:
  - id: ingest
    type: http-push
    url: https://ingest.example.com/v1/uns
    password: ${env:INGEST_TOKEN}     # without username: "Authorization: Bearer"
    queue: { overflow: drop_oldest }
```

- With `username` the password is sent as Basic authentication. Credentials need `https://`.
  `ca_file`, `client_cert_file` and `client_key_file` work as for MQTT.
- A 2xx answer acknowledges the request. 400, 413 and 422 make Heptgon split it until the message
  that is refused is alone; that one is dropped and counted as rejected. Every other answer,
  redirects included, keeps the data in the queue and is tried again after 1 to 60 seconds. It
  then arrives with `replay: true`. A server that keeps giving such an answer to one request holds
  back everything behind it: nothing is dropped, the sink shows as disconnected with the status, and
  the queue fills. Correct the server or the URL.
- The same message can arrive twice (an answer that got lost): use `ep` and `seq`.
- `meta` and node status are sent too, so the endpoint also gets a message every `heartbeat_s`.
- `mqtt_version`, `qos`, `client_id` and `retain` are refused. There is no retained state.

### InfluxDB output (`type: influxdb`)

```yaml
sinks:
  - id: influx
    type: influxdb
    url: https://influx.local:8086/api/v2/write?org=plant&bucket=uns
    password: ${env:INFLUX_TOKEN}     # "Authorization: Token"; with username: Basic
    queue: { overflow: drop_oldest }
```

Writes line protocol, `precision=ms` is added. Measurement `heptgon`, tags `asset` (enterprise,
site and asset) and `point`; fields `value` (every number, as float: integers above 2^53 lose
precision), `value_bool` or `value_text`, and `quality`, `seq`, `ep`. A replayed sample has the
same series and time and overwrites itself. Delivery, `batch_max` (default 500), TLS and error
answers are those of the HTTPS push. `meta`, status and events are not written. InfluxDB 1.8 and 3
accept the same lines at their write URLs; only 2.7 is tested.

Put no password or token in the query of a URL (`?u=...&p=...`): whoever may read the config file sees
it. Use `username` and `password`, which take a reference.

### PostgreSQL and TimescaleDB output (`type: postgresql`)

```yaml
sinks:
  - id: db
    type: postgresql
    url: postgresql://db.local:5432/plant     # TLS required; ?sslmode=disable to turn it off
    username: heptgon
    password: ${env:DB_PASSWORD}
    table: plant.heptgon_samples              # default heptgon_samples
    queue: { overflow: drop_oldest }
```

With `?sslmode=disable` the data goes over the network unencrypted, and whoever can stand between the
gateway and the server can ask for the password. Use it for a server on the same machine only.

The output only inserts. Create the table and a role that may insert, nothing more:

```sql
create table heptgon_samples (
  time       timestamptz      not null,
  asset      text             not null,
  point      text             not null,
  value      double precision,
  value_bool boolean,
  value_text text,
  quality    text             not null,
  seq        bigint           not null,
  epoch      text             not null,
  unique (asset, point, time, epoch, seq)
);
grant insert on heptgon_samples to heptgon;
-- TimescaleDB: select create_hypertable('heptgon_samples', 'time');
```

The unique key makes a replayed sample harmless (`on conflict do nothing`). A row the database
refuses for its data (SQLSTATE 22 or 23) is dropped alone and counted; any other error keeps the
data in the queue. Tested with PostgreSQL only, not with TimescaleDB.

### Kafka output (`type: kafka`)

```yaml
sinks:
  - id: kafka
    type: kafka
    url: kafkas://broker.local:9093   # kafka:// is without TLS and takes no login
    topic: heptgon                    # default heptgon; it must exist
    sasl: scram-sha-512               # plain (default), scram-sha-256 or scram-sha-512
    username: heptgon
    password: ${env:KAFKA_PASSWORD}
    queue: { overflow: drop_oldest }
```

Every message of JSON UNS becomes one record: the key is the UNS topic and the value its JSON
payload. Records of one key go to the same partition, chosen as the Java client does, so the order
of one point is kept. Delivery is at least once: after a lost connection a record can arrive twice,
and `epoch` and `seq` tell the copies apart. A record the broker refuses for its size or content is
dropped alone and counted; any other error keeps the data in the queue.

`url` names one bootstrap broker; the others are found from it. The login needs `Write` and
`Describe` on the topic. The output creates no topic. `ca_file`, `client_cert_file` and
`client_key_file` work as for MQTT. `batch_max` is 1 to 1000 (default 500). No compression.
Tested against Apache Kafka 4.1.0 without TLS; TLS, SCRAM and managed services are not tested.

### OPC UA server (`type: opcua-server`)

A server that SCADA and MES systems read (ADR-0061). Each data topic is a variable; its levels are
folders. Read only: no writes, no methods.

```yaml
  - id: ua
    type: opcua-server
    url: opc.tcp://192.0.2.10:4840
    username: scada
    password: ${env:OPCUA_PASSWORD}
    server_cert_file: /etc/heptgon/certs/opcua.pem
    server_key_file: /etc/heptgon/certs/opcua.key
    queue: { overflow: drop_oldest }
```

| Key | Required | Meaning |
|---|---|---|
| `url` | yes | Address and port to listen on. The port is 4840 if not given. |
| `username`, `password` | yes | The one user that may connect. |
| `server_cert_file` | yes | Certificate of the server, PEM or DER. |
| `server_key_file` | yes | Its RSA private key, PEM, not encrypted. |
| `application_uri` | no | A URN that the certificate names. Default `urn:heptgon:<node id>`. |
| `batch_max` | no | Most messages applied together, 1 to 1000 (default 500). |

### `sinks[].queue`

Every sink has its own queue (FR-S06). While the broker is unreachable, or slow, data is stored
here and delivered later as `replay:true`, non-retained. A record is removed only after the broker
acknowledged it. `overflow` has no default: you must choose what happens when the queue is full.

| Key | Default | Meaning |
|---|---|---|
| `overflow` | required | `drop_oldest` keeps the newest data. `drop_newest` keeps what is queued and rejects new records. Drops are counted and leave a visible `seq` gap. |
| `max_bytes` | `256MiB` | Size limit, at least `64KiB`. Units `B`, `KiB`, `MiB`, `GiB`. |
| `max_age_s` | `86400` | Records older than this are dropped. |
| `fsync` | `interval` | `always`: no acknowledged record is lost on power loss, slowest. `interval`: up to `fsync_interval_ms` of records can be lost on power loss. `never`: the operating system decides. A process kill loses nothing in every mode. |
| `fsync_interval_ms` | `1000` | 10 to 60000. Only with `fsync: interval`. |
| `inflight` | `32` | Records handed to the MQTT client at once, 1 to 1024. |
| `replay_max_msgs_per_s` | `10000` | Limit for replayed records, `0` for none. There is one queue in order, so live records wait behind the backlog: keep this well above the sample rate. The daemon warns when it is below the configured point rate. |
| `dir` | `$STATE_DIRECTORY/queues/<sink id>` | Queue directory. Default state directory is `./heptgon-state`. |

## `connections[]`

| Key | Default | Meaning |
|---|---|---|
| `id` | required | Unique connection id, one topic segment. |
| `connector` | required | One of the names under [Connector blocks](#connector-blocks-adr-0016). |
| `asset` | required | Asset path matching `hierarchy`, for example `line1/press01`. |
| `interval_ms` | `1000` | Poll interval, 10 to 3600000. A point can override it. |
| `timeout_ms` | `5000` | Longest wait for one read, 10 to 600000. |
| `max_inflight` | `1` | Reads of this connection at the same time, 1 to 64. |
| `max_reads_per_s` | none | Rate limit for read calls, 1 to 100000. |
| `max_batch` | `100` | Points per read call when the connector reads batches, 1 to 10000. |
| `start_jitter_ms` | point interval | First reads are spread over this time so connections do not start in step. |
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
| `scale` | no | `{factor, offset}`: `value * factor + offset`. Numeric types. `factor` is finite and not 0. |
| `deadband` | no | `{abs: N}` or `{percent: P}`: suppress a sample that moved less than the band since the last published one. Quality changes always pass. Numeric types. |
| `heartbeat_s` | no | Republish an unchanged value after this many seconds (1 to 86400), so consumers can tell "unchanged" from "dead". |
| `stale_after_s` | no | If the source is silent this long while the connection is online, publish `q:"uncertain"`, `qr:"stale"` once. |
| `bit` | no | Extract bit 0 to 63 of an integer as `bool`. Needs `type: bool`, not combinable with `scale` or `deadband`. |

The scheduler and transform fields take effect. Order: `scale` or `bit` on the raw value, then conversion to the declared type, then `deadband`. A suppressed sample takes no `seq`. `heartbeat_s` and `stale_after_s` only run while the connection is online.

### Datasets

`dataset` groups signals under one name. It is one level, and it is put before `path`:

```yaml
points:
  - { dataset: motor, path: speed,   address: 'DT100', type: int16 }
  - { dataset: motor, path: current, address: 'DT101', type: float32 }
  - { dataset: tank,  path: level,   address: 'DT200', type: int16 }
```

The points are `motor/speed`, `motor/current` and `tank/level`, so their topics end in
`data/motor/speed` and so on, and **Assets** shows them as groups. Adding a dataset to a point moves its topic; the retained message of the old
topic stays on the broker. The names after the dataset are part of the point: an `expression` or
`aggregate` names it as `[motor/speed]`, and Sparkplug B uses `motor/speed` as the metric name.

### Derived points (FR-D07)

A point can be computed from other points instead of being read
([ADR-0037](adr/0037-derived-points.md)). It has `expression`, `aggregate`, `filter` or `sample` instead of
`address`. An expression, aggregate or filter is a number or `bool`.

```yaml
points:
  - { path: temp_c, address: 'DT100', type: int16 }
  - { path: temp_f, type: float64, expression: 'temp_c * 9 / 5 + 32' }
  - { path: temp_avg_1m, type: float64, aggregate: { of: temp_c, function: mean, window_s: 60 } }
```

**`expression`:** numbers, `true`, `false`, point paths (`temp_c`; write `[spindle/speed]` for a
path with `/`, `-` or a digit first), `+ - * / %`, `== != < <= > >=`, `&& || !`, parentheses, `abs`,
`min`, `max`, `round`. At most 256 characters, 16 levels and 16 points. It is evaluated once every
interval of the derived point, from the last values of its inputs. An integer type needs a whole
result (use `round`), a `bool` needs 0 or 1; otherwise the sample is bad.

**`aggregate`** (over the good values of a window): `function` is `min`, `max`, `mean`, `count`,
`stddev` (of the whole window), `rms`, `range` (highest minus lowest) or `delta` (last minus first).
`window_s` is 1 to 86400. One sample at the end of each window.

**`filter`** (FR-D12): follows every reading of one point and publishes once every interval of the
derived point.

```yaml
  - { path: temp_smooth, type: float64, filter: { of: temp_c, function: lowpass, tau_s: 10 } }
  - { path: temp_med, type: float64, filter: { of: temp_c, function: median, samples: 5 } }
```

| `function` | Parameter | Result |
|---|---|---|
| `lowpass` | `tau_s`, 1 to 86400 | first-order low-pass with this time constant |
| `mean` | `samples`, 2 to 1000 | mean of the last readings |
| `median` | `samples`, 2 to 1000 | median of the last readings |
| `rate` | none | change per second between the last two readings |

A bad reading empties the filter, and the result is bad until the next reading that is not. `mean`
and `median` use what they have while fewer than `samples` readings are in. `rate` needs two.
An uncertain reading is used, and the result is uncertain while it takes part (`lowpass`: while it
is the newest one). The state is lost when the daemon stops or reloads the connection.

**Quality:** a bad input gives a bad result without a value. An uncertain input gives an uncertain
result. Division by zero and other results that are not finite are bad. A window without a good
value is bad; a window with some values that were not good is uncertain over the good ones. An open
window is lost when the daemon stops or reloads the connection.

**`sample`** (FR-D10): the value of one point at the moment another one says so, for example the
press force when the cycle is done.

```yaml
  - { path: cycle/force, type: float32, sample: { of: force, on: cycle_done, edge: rising } }
```

`of` has the same type, any type. `on` is a bool or a number. `edge` is `rising` (default), `falling`
or `change` (for a counter). The first reading of the trigger, and the first after a bad one, is no
edge. The sample is published up to 0.5 s after the edge was read; a point polled faster than that can
give a later value. A pulse shorter than the poll interval of the trigger is not seen, so hold it in
the PLC or use a cycle counter. `deadband` and `heartbeat_s` are refused.

`deadband` and `heartbeat_s` work on an expression, aggregate or filter; `scale`, `bit` and
`stale_after_s` do not.

**Derived from derived** (FR-D13): an input can be another derived point, in any order in the file.
They are computed inputs first. Points that use each other in a circle are refused.

**Your own code** (FR-D14, experimental): `processors` of a connection, see
[processors.md](processors.md).

**Another connection** (FR-D11): an input is a path on the same connection, or
`<connection>:<path>` on another one, for example `expression: '[meter:power] / parts'` or
`aggregate: { of: 'meter:power', function: mean, window_s: 60 }`. The two are polled on their own, so
their values are not from the same instant.

### Scripts

`script` computes a point with code (ADR-0058). It needs `node.allow_scripts: true`; the default is
`false`, and the web page cannot set it.

| Key | Meaning |
|---|---|
| `inputs` | Map of the names in the code to points: `<path>` or `<connection>:<path>`. 1 to 16. |
| `code` | The script, at most 4096 characters. Its last line is the value. |

The type of the point is a number or `bool`. The language is the expression language with `let`,
`state`, `if`/`else`, `fn`, `dt` and `sqrt`, `exp`, `ln`, `floor`, `ceil`, `pow`; see the
[user manual](user-manual.md#signal-scripts). There are no loops and no recursion, and one run has at
most 10,000 operations. A template fills its parameters into `inputs`, not into `code`.

### OEE and downtime

`oee` computes one number about a machine (ADR-0059). Each input is a point: `<path>` or
`<connection>:<path>`, a number or `bool`.

| Key | Default | Meaning |
|---|---|---|
| `running` | required | true or not zero while the machine produces |
| `total` | required | counter of all parts |
| `good` | all are good | counter of good parts |
| `reset` | never | a change starts all counts at zero |
| `ideal_cycle_s` | required | seconds per part at full speed, greater than 0 |
| `value` | required | `oee`, `availability`, `performance`, `quality`, `run_s`, `down_s` or `stops` |

The formulas are in the [user manual](user-manual.md#oee-and-downtime). A template fills its
parameters into the inputs.

### Asset templates

A template is a named point list. Connections that name it get its points, with their own parameters
(ADR-0034). Their own `points`, if any, stay.

```yaml
templates:
  press:
    points:
      - { path: temperature, address: 'D{base}', type: int16, unit: degC }
      - { path: running,     address: 'M{bit}',  type: bool }
connections:
  - { id: press01, connector: slmp, asset: line1/press01, slmp: { host: 192.0.2.10 }, template: press, params: { base: '100', bit: '10' } }
  - { id: press02, connector: slmp, asset: line1/press02, slmp: { host: 192.0.2.11 }, template: press, params: { base: '200', bit: '20' } }
```

`{name}` is replaced in `path`, `address` and `description`. A missing or unused parameter is an error.
A parameter is at most 256 bytes; one file expands to at most 100,000 points. There is no arithmetic.
An error in a template point names the connection, and the line of the template.

### Importing points from CSV

`heptgonctl import --csv points.csv` prints a `points:` block on standard output. Paste it under a
connection, then run `heptgonctl validate`.

The first row names the columns: `path`, `address` and `type` are required; `unit`, `description`,
`interval_ms`, `heartbeat_s`, `stale_after_s`, `bit`, `scale_factor`, `scale_offset`, `deadband_abs`,
`deadband_percent`, `range_min` and `range_max` are optional. The separator is a comma (spreadsheets in
some locales save semicolons: choose "CSV, comma delimited"). Quote a field that holds a comma. An empty
cell leaves the setting out.

```csv
path,address,type,unit,interval_ms
spindle/speed,"sine:amplitude=1500,offset=1500",float64,rpm,500
```

### Connector blocks (ADR-0016)

A connection carries exactly one option block, named like its connector: `modbus:`, `mqtt:`, `opcua:`, `s7:`, `slmp:`, `hostlink:`, `mewtocol:`, `mbus:`, `http:`, `file:`, `mtconnect:`, `dnp3:`, `snmp:`, `bacnet:`, `iec104:`, `knx:`, `ads:`, `eip:`, `fins:`, `sparkplug:`, `plugin:` or `sim:`. A block of another connector is an error, and a connector other than `sim` needs its block. Unknown keys are errors. Secrets are references (`${env:NAME}` or `${file:/abs/path}`); a plain value is refused and never echoed. Files (certificates, trust store, CA) are checked when the daemon starts, not when the config loads.

**`modbus`** (function codes 1 to 4 only; read-only)

| Key | Default | Meaning |
|---|---|---|
| `transport` | required | `tcp` or `rtu` |
| `host`, `port` | required, 502 | TCP only |
| `device`, `baud`, `parity`, `stop_bits` | required, 19200, `even`, 1 | RTU only; `device` is an absolute path |
| `unit_id` | 1 | 0 to 247 |
| `byte_order`, `word_order` | required | `big` or `little`; no safe default exists |
| `address_base` | required | `0` or `1`; manuals differ |
| `max_registers_per_read` | 125 | 1 to 125 |
| `max_coils_per_read` | 2000 | 1 to 2000 |
| `max_gap` | 0 | registers that may be read unused to join two blocks, 0 to 124 |

**`mqtt`** (ingest from a source broker; point `address` is `topic` or `topic|/json/pointer`)

| Key | Default | Meaning |
|---|---|---|
| `url` | required | `mqtt://` or `mqtts://` |
| `mqtt_version`, `qos`, `client_id` | `3.1.1`, 1, generated | |
| `username`, `password`, `ca_file` | none | `password` is a reference; `ca_file` needs `mqtts://` |
| `client_cert_file`, `client_key_file` | none | Mutual TLS, as for a sink |
| `allow_own_namespace` | false | Topics that can match `<enterprise>/...` or `spBv1.0/...` (also `#` and `+` at the first level) are refused to prevent loops |

**`opcua`** (Read, Browse, Subscribe only)

| Key | Default | Meaning |
|---|---|---|
| `endpoint` | required | `opc.tcp://host:port/path`, without user or password ([secrets](#secrets)) |
| `security_policy`, `security_mode` | `none`, `none` | `none` goes with `none`; otherwise `basic256sha256`, `aes128sha256rsaoaep`, `aes256sha256rsapss` with `sign` or `sign_and_encrypt` |
| `auth` | `anonymous` | `user` needs `username` and `password` (reference); `certificate` needs the certificate files |
| `client_certificate`, `private_key`, `trust_store` | none | required for a secure mode or certificate login. Certificates may be PEM or DER; the key is an unencrypted PEM file (restrict its permissions). `trust_store` is a directory (or one file) of the server certificates you trust; a server certificate not in it is refused |
| `application_uri` | `urn:heptgon:client` | must be in the client certificate's subject alternative names |
| `sampling_ms`, `publishing_ms`, `queue_size` | 1000, 1000, 1 | 10 to 3600000; 1 to 1000 |
| `alarms` | off | `{ node, min_severity }`: publish the server's [alarms and events](connectors/opcua.md#alarms-and-events). `node` defaults to `i=2253`, `min_severity` (1 to 1000) to 1 |

With security `none` nothing is signed or encrypted: whoever is on the network between the two can read and change the
values that are read, also with `auth: certificate`, whose private key is not sent. Use `sign` or `sign_and_encrypt`
where the network is not yours alone.

**`s7`** (reads only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | |
| `port`, `rack`, `slot` | 102, 0, 1 | rack 0 to 7, slot 0 to 31 |
| `pdu_size` | 480 | 240 to 960 |

**`slmp`** (reads only)

| Key | Default | Meaning |
|---|---|---|
| `host`, `port` | required | the port opened for SLMP in the device |
| `network`, `station` | 0, 255 | network number and station (PC) number |
| `module_io` | 1023 (`0x03FF`, the CPU) | destination module I/O number |
| `xy_radix` | `hex` | `octal` for `X` and `Y` on iQ-F |

**`fins`** (reads only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | |
| `port`, `transport` | 9600, `tcp` | `tcp` or `udp` |
| `dest_network`, `dest_unit` | 0, 0 | FINS destination network and unit |
| `dest_node`, `source_node` | derived | from the TCP handshake, or the IP addresses for UDP |

**`eip`** (reads only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | |
| `port` | 44818 | |
| `slot` | none | CPU slot behind a ControlLogix Ethernet module (usually 0); leave out for CompactLogix and Omron |

**`ads`** (reads only)

| Key | Default | Meaning |
|---|---|---|
| `host`, `target_net_id` | required | address and AMS net id of the PLC |
| `port` | 48898 | |
| `target_port` | 851 | 801 for TwinCAT 2 |
| `source_net_id` | own IPv4 + `.1.1` | must match the route entered on the PLC |

**`iec104`** (no commands)

| Key | Default | Meaning |
|---|---|---|
| `host`, `common_address` | required | address of the station and its common (ASDU) address |
| `port` | 2404 | |

**`knx`** (no writes, see [connectors/knx.md](connectors/knx.md))

| Key | Default | Meaning |
|---|---|---|
| `host` | required | KNXnet/IP interface or router with tunnelling |
| `port` | 3671 | UDP |
| `read_at_start` | `false` | ask the bus once for each group after connecting |

**`bacnet`** (reads only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | address of the device |
| `port` | 47808 | |

**`snmp`** (GET only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | the agent |
| `port` | 161 | |
| `version` | `v3` | `v3` or `v2c` |
| `username`, `auth_password` | required for v3 | the password is a secret reference, at least 8 characters |
| `auth_protocol` | `sha256` | or `sha1` |
| `priv_password` | none | secret reference; turns on AES-128 encryption (recommended) |
| `community` | required for v2c | secret reference |

**`dnp3`** (reads class 0 only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | the outstation or gateway |
| `port` | 20000 | |
| `outstation_address` | required | link address, 0 to 65519 |
| `master_address` | 1 | link address of Heptgon |
| `device` | none | serial line instead of `host` and `port`; see [Serial lines](#serial-lines) (serial default 9600 8N1) |

**`mtconnect`** (GET only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | the agent |
| `port` | 5000 | |
| `device` | all | read one device of the agent |

**`hostlink`** (Keyence KV, reads only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | |
| `port` | 8501 | TCP port of the PLC's Host Link (upper link) function |
| `device` | none | serial line instead of `host` and `port`; see [Serial lines](#serial-lines) (serial default 9600 8E1) |

**`mewtocol`** (Panasonic, reads only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | |
| `port` | required | TCP port of the PLC's MEWTOCOL connection, as set in its configuration |
| `station` | 1 | station (unit) number, 1 to 99 |
| `device` | none | serial line instead of `host` and `port`; see [Serial lines](#serial-lines) (serial default 9600 8O1) |

**`http`** (polls a JSON document, `GET` only)

| Key | Default | Meaning |
|---|---|---|
| `url` | required | `http://` or `https://` |
| `ca_file` | system store | CA certificate of the server (`https`) |
| `bearer_token` | none | secret reference; `https` only |
| `username`, `password` | none | basic authentication; `password` is a secret reference; `https` only |

**`file`** (values that another program writes to a file, read only)

| Key | Default | Meaning |
|---|---|---|
| `name` | required | path below the ingest directory, ending in `.csv` or `.json` |
| `replay` | `false` | the file is a recording (the CSV of the file output), at most 16 MiB, played back at its own pace and again from the start; the address of a point is `point` or `asset:point` |

The ingest directory is `/var/lib/heptgon-ingest`, or `HEPTGON_INGEST_DIR` in the environment of the
daemon. The configuration cannot change it.

**`mbus`** (reads meter data only)

| Key | Default | Meaning |
|---|---|---|
| `host` | required | the transparent M-Bus to TCP gateway |
| `port` | required | gateways differ |
| `device` | none | serial line instead of `host` and `port`; see [Serial lines](#serial-lines) (serial default 2400 8E1) |

#### Serial lines

`hostlink`, `mewtocol`, `mbus` and `dnp3` read over a serial port when the block has `device`
instead of `host` and `port`:

| Key | Default | Meaning |
|---|---|---|
| `device` | none | absolute path, for example `/dev/serial/by-id/...` |
| `baud` | by connector | 300 to 3000000 |
| `parity` | by connector | `none`, `even` or `odd` |
| `stop_bits` | 1 | 1 or 2 |

The line carries 8 data bits. Give one serial port to one connection: nothing arbitrates between
two. An M-Bus connection reads several meters, but a MEWTOCOL or DNP3 connection reads one station.
The service needs access to the port ([operations.md](operations.md#serial-ports)). Serial was
tested against a pseudo-terminal only, not against a device.

**`sparkplug`** (subscribes only; addresses are `metric` or `device|metric`)

| Key | Default | Meaning |
|---|---|---|
| `url` | required | `mqtt://host:1883` or `mqtts://host:8883` |
| `mqtt_version` | `3.1.1` | `3.1.1` or `5` |
| `client_id` | `heptgon-<node>-<connection>-ingest` | |
| `username`, `password` | none | the password is a reference |
| `ca_file` | system roots | `mqtts` only |
| `client_cert_file`, `client_key_file` | none | Mutual TLS, as for a sink |
| `group_id`, `edge_node_id` | required | the edge node to read |

**`plugin`** (experimental, see [plugins.md](plugins.md); addresses are those of the plugin)

| Key | Default | Meaning |
|---|---|---|
| `path` | required | absolute path of the program, inside the plugin directory |
| `sha256` | none | refuse the program if its hash differs |
| `settings` | none | text values passed to the plugin |
| `secrets` | none | name to reference, resolved and passed to the plugin |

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

## Reloading the config (FR-M03)

`SIGHUP` or `POST /v1/reload` re-reads the config file. The new file is parsed and validated as a whole; if anything is wrong the old config keeps running and the reload fails with `reload_invalid` (422) and the diagnostics.

What happens to each part, matched by `id`:

| Change | Effect |
|---|---|
| New connection or sink | Started. |
| Changed connection | Stopped and started with the new settings. Its points keep their `seq` counters. |
| Changed sink | Restarted on the same queue directory. Samples that arrive meanwhile wait; nothing is lost. If the new settings do not start, the old settings are started again. |
| Removed connection or sink | Stopped. A removed connection publishes a final `stopped` state. Retained messages of removed points stay on the broker. |
| Unchanged | Not touched. |

`node.id`, `node.enterprise`, `node.site`, `node.hierarchy`, `node.standby` and `node.api` cannot change in a running daemon: the reload is refused with `reload_refused` (409). Restart the daemon for those. A second reload while one runs gets `reload_busy` (409). On a standby, a change to the first `mqtt-json` sink needs a restart too: the standby watches its broker.

If a new or changed sink cannot be set up, the whole reload is undone and fails with `reload_undone` (500): the old config runs. If an old sink then does not start again, the code is `internal` (500) and `heptgond` needs a restart.

No two sinks may use the same queue directory, and a reload cannot swap the directories of two running sinks, because each still has
its own open. To swap those of sinks `a` and `b`, reload three times: move `a` to a third directory; then move `b` to the directory
that `a` had; then move `a` to the directory that `b` had. Records stay in the directory where they were queued, so they are
delivered by the sink that uses that directory next.
