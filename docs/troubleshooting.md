# Troubleshooting

Start with `heptgonctl status` (exit 0 ok, 3 degraded, 1 unreachable) and the log (`journalctl -u heptgond`, or `docker logs`).
Exit codes of `heptgond`: 0 clean stop, 2 configuration or connector error (a restart cannot fix it), 1 any other failure (systemd starts it again).
For the web UI see [ui.md](ui.md#when-it-does-not-start).

## The daemon does not start

| Symptom | Cause | What to do |
|---|---|---|
| exit 2, message names a key | the config is invalid; every problem is listed | `heptgonctl validate /etc/heptgon/heptgon.yaml --check-secrets` |
| exit 2, "secret ... not set" or "file must not be readable by group or others" | a `${env:...}` is unset, or the secret file mode is wider than `0600` | set the variable (systemd: `Environment=` or `EnvironmentFile=`), `chmod 600` the file |
| exit 1, "cannot start the management API", "Address already in use" | another process holds `api.bind` | change `node.api.bind`, or stop the other process |
| exit 1, "cannot start the management API", "HEPTGON_SHARED_TOKEN_FILE" | the token copy for the web UI cannot be written | check the directory in the message; the package `heptgon-ui` sets it up ([ui.md](ui.md)) |
| systemd: unit does not start, "ConditionPathExists" | `/etc/heptgon/heptgon.yaml` is missing | create it from `/etc/heptgon/heptgon.yaml.example` |
| systemd: "Permission denied" on the config or a certificate | the file is not readable by user `heptgon` | config and certificates: `chown root:heptgon`, mode `0640`; a private key: `chown heptgon:heptgon`, mode `0600`, so that `heptgon-ui` cannot read it |
| container exits at once | no config mounted | mount it at `/etc/heptgon/heptgon.yaml` |

## Nothing arrives on the broker

1. `heptgonctl sinks`: is `connected` true? If not, the broker URL, TLS (`ca_file`), user and password, or a firewall.
2. `queue.depth` rising and `oldest_age` growing: the broker is unreachable or refuses publishes (check the broker's ACL and its log: a user without publish rights on the topic tree is refused).
   The log line `no acknowledgement from the broker within 30 s` means the broker took a publish and
   never answered: it drops messages over a limit ([AWS IoT Core](aws.md)). The gateway connects again
   and sends them as replay.
3. The queue is empty and nothing arrives: the connections are not producing. `heptgonctl connections`.
4. Topics: the JSON topic starts with `{enterprise}/{site}/...`, Sparkplug with `spBv1.0/{group}/...`. Subscribe to `{enterprise}/#` and `spBv1.0/#` first.
5. After an outage the backlog arrives with `"replay": true` and without the retained flag; that is expected ([operations.md](operations.md)).

## A connection is not online

`heptgonctl connections ID` shows `state` and `error_code`:

| `error_code` | Meaning | Check |
|---|---|---|
| `connect_failed` | TCP or session setup failed | host, port, firewall, the device allows another client (many PLCs allow few connections) |
| `timeout` | the device did not answer in `timeout_ms` | network latency, a slow device, raise `timeout_ms` |
| `protocol` | the device answered something unexpected | unit id (Modbus), rack and slot (S7), port and binary code (SLMP), the point address |
| `auth` | credentials or certificate refused | OPC UA: trust the client certificate on the server and the server's on the client |
| `config` | the connection options are wrong for the device | `heptgonctl test-read ID` shows the detail |

`heptgonctl test-read ID POINT` reads once and publishes nothing; use it to check an address before you put it in the config.
Per connector hints and the simulator gaps: [connectors/](connectors/README.md).

## Values look wrong

- Quality `bad` with a reason: the point could not be read; the reason says why (`qr` in JSON, not sent in Sparkplug).
- How many points are bad now: `points_now` of each connection in `heptgonctl status --json`. It counts the points by the quality of their last reading; `unread` ones have had none since the start or since their connection was changed.
- Wrong number on Modbus: byte order or word order, or `address_base` is off by one.
- Wrong number on S7: the offset or the data type (`DBD` is 32 bit, `DBW` is 16 bit), or the block is an optimised block (not readable by absolute address).
- A value that never changes: `deadband` is too wide; `heartbeat_s` republishes an unchanged value.
- Duplicate messages after a crash: delivery is at least once; use `ep` and `seq` to drop them ([json-uns.md](json-uns.md)).

## Memory or disk grows

- `heptgon_queue_bytes` grows: the broker is slow or away. The queue is bounded by `max_bytes` and `max_age_s`; see [operations.md](operations.md).
- `heptgon_process_resident_memory_bytes` grows without bound: this is a bug; capture `/metrics` twice an hour apart and open an issue.
- The state directory fills the disk: lower `max_bytes`, or give the queue its own filesystem. Disk full is handled (see operations.md) but delivery quality drops.

## Reload did not apply

`heptgonctl reload` prints the result. A config with any error keeps the old config running and says why. Settings that cannot change at runtime
need a restart; the list is in [config.md](config.md#reloading-the-config-fr-m03).

## Collecting data for an issue

`heptgonctl status --json`, `heptgonctl connections --json`, `heptgonctl sinks --json`, `heptgonctl config` (secrets show as references),
the log around the problem, and the version (`heptgond --version`). Check the output for anything private before you post it in a public issue.
