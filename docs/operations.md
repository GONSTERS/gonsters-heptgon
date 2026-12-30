# Operations guide

For people who run `heptgond`. Config keys are in [config.md](config.md), the HTTP API is in
`schemas/api/openapi.yaml`, the delivery rules are in ADR-0006, ADR-0009 and ADR-0010.

## What happens when the broker is away

Every sink has its own durable queue on disk (`$STATE_DIRECTORY/queues/<sink id>`). Samples go
into the queue first and leave it only after the broker acknowledged them (MQTT QoS 1 or 2 ack).

- While the broker is unreachable the queue grows. Nothing is dropped until a limit is reached.
- After the connection returns the backlog is delivered in order, marked `"replay": true` and
  published **non-retained**. Replayed messages never overwrite the newer retained value.
  After the backlog, the newest value of each replayed point of the running process (not of an earlier
  run, before a restart) is published again as retained,
  unless a live sample already did that.
- Delivery is at least once. After a crash a few messages can arrive twice. `ep` and `seq` let
  a consumer drop the duplicates (see [json-uns.md](json-uns.md)).
- A `kill -9` loses nothing that was appended: the data is in the operating system before the
  daemon moves on. A power cut can lose the records of the last `fsync_interval_ms` (see below).

### What the queue does not cover

The queue sits between `heptgond` and the broker. It holds only what was already read.

- While `heptgond` or its host is down, nothing is read, and those values are gone.
- While a source is unreachable its points are published `bad`; the values of that time are gone.
- Nothing is backfilled: `heptgond` reads current values and does not ask a device for its history.
  The `mqtt` ingest subscribes with a clean session, so it gets retained messages after a
  reconnect, not the ones it missed.

## Sizing the queue

Two limits apply, whichever is hit first: `max_bytes` and `max_age_s`. Defaults are 256 MiB and
24 hours.

A record is a few hundred bytes. In the chaos tests (short topics, one float or integer per
record) it was about 200 to 250 bytes including the framing. Use your real topics to measure:
`GET /v1/sinks/<id>` shows `queue.depth` and `queue.bytes`.

```
outage you want to survive  =  records per second  x  seconds  x  bytes per record
records per second          =  sum over points of  (1 / poll interval)   (less with deadband)
```

Example: 500 points at 1 s, 250 bytes per record: 125 KB/s, 450 MB/h. A 4 hour outage needs
about 1.8 GB, so `max_bytes: 2GiB` and `max_age_s: 14400` or more. Leave at least the same
again free on the disk: segment files are deleted only after everything in them is acknowledged.

When the queue is full, `overflow` decides, and it has no default on purpose:

| `overflow` | Keeps | Use when |
|---|---|---|
| `drop_oldest` | the newest data | you want the current picture after an outage |
| `drop_newest` | the oldest data, rejects new records | you want a gapless start of the outage |

Both count every dropped record in `heptgon_queue_dropped_total{reason}` and leave a gap in `seq`.

## Throughput

One sink on the test broker on the same host delivered 10,000 and 20,000 samples/s with the default `queue.inflight: 32`
and about 34,000 samples/s at an offered 50,000: the QoS 1 window is the limit, the queue grows and, at `max_bytes`, drops the
oldest records. With `inflight: 256` it delivered 50,000 samples/s with a p95 latency of 19 ms. If `heptgon_queue_depth` keeps growing
while the broker is healthy, raise `inflight` (check the broker's own limits).

### How long a backlog takes

The queue is one, in order: live records wait behind the backlog.

```
seconds to drain  =  records queued  /  (delivery rate  -  records added per second)
```

The delivery rate is at most `queue.replay_max_msgs_per_s` (default 10,000, `0` for no limit). With
QoS 1 it is also roughly at most `queue.inflight` divided by the round trip time to the broker:
at 20 ms, about 1,600/s with `inflight: 32` and 12,800/s with `inflight: 256`.

Example: 500 records/s and a 4 hour outage queue 7.2 million records. At 10,000/s they drain in
about 13 minutes. These figures are arithmetic, not a measurement: watch `heptgon_queue_depth`
on your network. The broker and the consumers must take the burst too; if they cannot, lower the
limit, but keep it above the rate at which records are added.

## Durability (`fsync`)

| `fsync` | Power cut loses | Cost |
|---|---|---|
| `always` | nothing that was appended | one sync per record, slowest, wears flash |
| `interval` (default, 1000 ms) | up to `fsync_interval_ms` of records | low |
| `never` | whatever the OS had not written | lowest |

A process crash or `kill -9` loses nothing in any mode. On flash storage keep `interval` or
`never` and prefer a longer interval.

## Disk full and damaged queues

- **Disk full.** Appends that fail are dropped and counted as `io_error`. The queue shows as
  `degraded` and `GET /readyz` returns `ready: false`. The daemon keeps running and keeps
  delivering what is queued. As soon as the broker acknowledges records their space comes back,
  and the state clears on the next successful write. Free space on the queue disk or lower
  `max_bytes`.
- **Damaged records.** A torn tail from a crash is cut off when the daemon starts. A damaged
  record in the middle of a closed segment is skipped and counted in
  `heptgon_queue_corrupt_records_total`. The first one of a run is logged with the segment name.
  A damaged record in the open segment also costs the records after it in that segment.
- **Missing queue directory.** It is created again, empty. Records that were in it are gone.

## Availability and many assets

`heptgond` has no cluster and no failover between brokers. For one gateway that takes over from
another, see [Active and standby](#active-and-standby).

With many assets, run one gateway per area or line:

```
devices of area A  --  gateway A  --\
devices of area B  --  gateway B  ---+--  broker  --  historian, SCADA, MES
devices of area C  --  gateway C  --/
```

- One gateway that fails then affects its own area only.
- Give every gateway its own `node.id`, and do not let two of them publish the same assets.
- Availability of the broker is the broker's job (for example a broker cluster behind one address).
- Two gateways that read the same devices at once publish everything twice and take two of the
  device's connection slots. A spare therefore runs as a standby, or stays stopped with the
  configuration and the secrets already on it.
- Start with the areas you have, measure CPU, memory and `heptgon_queue_depth`, and add a gateway
  when one is not enough. The limit is often how fast the devices answer.

## Metrics

`GET /metrics` (needs the API token) returns Prometheus text. The full list is in ADR-0012.
There are no per-point labels, so the series count depends on connections and sinks only.

A scrape job, alert rules for the conditions below and a Grafana dashboard are in
[deploy/monitoring/](../deploy/monitoring/README.md) (in the packages:
`/usr/share/doc/heptgon/monitoring/`). Give Prometheus the token of `api.metrics_token_file`
([config.md](config.md)), which reads the metrics and nothing else, not the API token.

What to alert on:

| Condition | Metric | Meaning |
|---|---|---|
| `heptgon_sink_connected == 0` for 5 min | `sink_connected` | broker unreachable, queue is growing |
| `heptgon_queue_oldest_age_seconds` rising | `queue_oldest_age_seconds` | data is not reaching the broker |
| `heptgon_queue_bytes` near `max_bytes` | `queue_bytes` | next step is data loss |
| `rate(heptgon_queue_dropped_total[5m]) > 0` | `queue_dropped_total{reason}` | data was dropped |
| `heptgon_connection_state{state="online"} == 0` | `connection_state` | source unreachable |
| `rate(heptgon_connection_read_errors_total[5m])` | `connection_read_errors_total{code}` | source errors by stable code |
| `heptgon_connection_replaced_total` | `connection_replaced_total` | pushed values replaced by a newer one before they were read (subscription connectors, ADR-0015) |
| `rate(heptgon_processor_errors_total[5m]) > 0` | `processor_errors_total` | a processor program fails; its points are bad ([processors.md](processors.md)) |
| `heptgon_process_resident_memory_bytes` growing | `process_resident_memory_bytes` | memory is bounded by design, growth is a bug |

`GET /readyz` is true when the config loaded, the queues work and the sinks run. It stays true
during a broker outage: use the metrics above for that.

## Watchdog

Under systemd, `heptgond` reports when it is ready and then pings the watchdog only while its data path
moves: the 250 ms timer gets the point state and every output has room for one more sample. After
60 s without a ping systemd restarts it (`Restart=on-failure`). Samples already in the queue are kept.

A broker outage does not cause a restart: the queue still takes the samples. To change the time,
add a drop-in with `[Service]` and `WatchdogSec=`; `0` turns the watchdog off.

Not detected: a reload that never ends, and one connection that hangs (its own timeouts handle that).
Without systemd, for example in a container, there is no watchdog; check `/healthz`.

## Clock

Every `ets`, and every `ts` of a source without time stamps, comes from the clock of the gateway. Run
NTP or PTP on the host. `heptgond` reports, as events and metrics:

- a step of more than 2 s (`heptgon_clock_steps_total`, `heptgon_clock_last_step_seconds`). Alert on
  an increase.
- a clock before 2026, for example after a dead RTC battery (`heptgon_clock_plausible` is 0).

With `node.time.ntp_server` set, `heptgond` also asks that server every `interval_s` (300 s) and
reports a difference of more than `max_offset_ms` (500 ms) as `clock offset`, with
`heptgon_clock_offset_seconds`. A server that does not answer is reported once. Use the server your
host synchronises with; the request is plain SNTP (UDP 123), is not authenticated and is off unless
configured.

It also watches the clocks of the devices: when a source time stamp moves, it should be close to the
gateway time. A difference of more than `node.time.max_source_offset_s` (60 s) is reported as
`source_clock offset` for the connection, with `heptgon_source_clock_offset_seconds{connection}`.
Only sources that send time stamps can be checked (for example OPC UA; not S7 or Modbus). A source
that replays old data, such as file ingestion, is reported too.

`heptgond` never sets a clock. Keep the gateway and the devices on the same time server with the
tools of the host and of the PLC.

## Support bundle and backup

`heptgonctl support-bundle -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token` writes one JSON file: versions, status,
running config, events, metrics, config problems and the last 1000 log lines. It asks for no point
value, and the API gives secrets as references only. It does hold device addresses and names, so read
it before you send it. Run it as a user who can read the API token.

`sudo heptgonctl backup --out /root/heptgon-backup.tar` writes `/etc/heptgon/` (config and
certificates) and, with the web UI, `/etc/heptgon-ui/` and `/var/lib/heptgon-ui/` to one archive
with owners and modes. It holds secrets and keys: the file is readable by its owner only; keep every
copy as safe as the gateway. It is not encrypted. `--dir` takes other directories instead. Secret
files that the config names outside these directories are not included, nor are environment
variables. This covers the passwords stored from the web UI, in `/var/lib/heptgon/secrets`: keep
them elsewhere too. The queue in `/var/lib/heptgon/` is data in transit and is not backed up.

To restore, install the same version, stop the services, run
`sudo tar -C / -xpf heptgon-backup.tar`, check with `heptgonctl validate` and start them again.
The archive keeps numeric owners only: on another machine, `chown` the files to the `heptgon` and
`heptgon-ui` users again. `backup` ends with code 3 if a file had to be left out.

## Reloading the config

`kill -HUP <pid>`, `heptgonctl reload` or `POST /v1/reload` re-read
the config file. The file is checked as a whole first; if anything is wrong the old config
keeps running. Connections and sinks are matched by `id`. Details and what cannot change at
runtime are in [config.md](config.md#reloading-the-config-fr-m03). Every reload writes an
`audit` log event with the SHA-256 of the file before and after.

## Commands

```
heptgonctl status                    # exit 0 ok, 3 degraded, 1 unreachable
heptgonctl connections [ID]
heptgonctl sinks [ID]                # includes the queue
heptgonctl test-read ID [POINT...]   # one read, nothing is published, exit 3 if a point is not good
heptgonctl reload
heptgonctl config                    # secrets are shown as references
```

The management API takes 64 connections at a time and closes one that sends no request for
10 seconds. Config checks run one at a time, and the certificate and key files of all connections
may take 64 MiB together.

All take `--config FILE` (for the API address and token file), `--addr`, `--token-file` and
`--json`. They only talk to loopback addresses.

## Active and standby

A second gateway can stand by for one that reads the same devices (FR-R06). Give it the same
`enterprise`, `site`, `sinks` and `connections`, its own `node.id`, and:

```yaml
node:
  id: edge-02
  standby:
    of: edge-01            # node id of the active gateway
    takeover_after_s: 30   # 10 to 3600, default 30
```

The standby connects to the broker of its first `mqtt-json` sink, subscribes to
`{enterprise}/{site}/_heptgon/edge-01/status`, and reads no device. It starts its connections when
that status has been offline, or silent, for `takeover_after_s` (never less than three heartbeats
of the active one), and stops them when the active one publishes a new status. Data goes to the
same topics, with another `seq` and epoch, which consumers must expect as after a restart. The
standby publishes its own node status all the time.

Know before relying on it:

- There is a gap: from the failure to the takeover, plus the time to connect to the devices.
- The queue of the failed gateway stays on its disk. It is sent, marked as replayed, when that
  gateway runs again.
- If the active gateway loses only the broker, it goes on reading while the standby reads too.
  Both collect; the devices carry the load of both; consumers get the values twice, the older
  ones marked as replayed.
- When it reconnects, the active gateway publishes its last values again as retained messages and
  can replace newer ones of the standby until the next read. Set `retained_refresh: false` on the
  `mqtt-json` sink of the active gateway to stop this. Its retained values are then older until a
  point publishes again, which can take long for a point with a deadband.
- A standby that cannot reach the broker changes nothing: it does not take over.
- The clocks of the two gateways are not compared.
- With a Sparkplug sink, a host sees two edge nodes, the standby one without values.
- Both configs have to be kept the same by hand. The standby compares them and warns: a log
  line and an event when they start or stop to differ, `heptgon_standby_config_differs{section}`
  and a note on the Gateways screen. The sections are `hierarchy` (enterprise, site, hierarchy),
  `sinks` (address, kind, QoS, retain) and `connections`. Node ids, client ids, broker users and
  certificates are left out. Only hashes are published, in the node status. An active gateway
  older than this publishes none, and nothing is compared.
- A change of `node.standby` needs a restart.
- Its broker user needs to subscribe to the status topic of the active one.
- The status is not signed: whoever may publish to that topic can hold off a takeover. Let only
  the broker user of the active gateway publish there.

## The web UI

`heptgon-ui` ([ui.md](ui.md)) shows status, last values, queues and events in a browser, and after `heptgon-ui setup` an Engineer can
[change the config](ui.md#change-the-config-from-the-browser) there. It is optional: metrics and alerts do not
need it, and stopping, upgrading or removing it does not touch `heptgond`.

```
systemctl status heptgon-ui
journalctl -u heptgon-ui             # sign-ins, and why it did not start
sudo heptgon-ui health               # exit 0: the running service answers
sudo heptgon-ui setup                # hands heptgon.yaml to the UI; `setup --undo` (UI stopped) gives it back
```

After `setup` the file is `/etc/heptgon/managed/heptgon.yaml`. Edit it there as root, then reload. An apply from the browser can
take a few minutes when a reload fails; stopping the UI waits for it (`TimeoutStopSec` of the unit).

AI agents reach it at `/mcp` when `mcp.enabled` is set ([mcp.md](mcp.md)). Revoke a token on the **Agents** page; it counts from the
next request. Their actions are in the journal with `actor=agent:<name>`. If you set `RUST_LOG` for `heptgon-ui`, keep `rmcp=off` in it
([why](mcp.md#logs)).

It asks `heptgond` through the local API, at most 8 requests at a time, and gives the same answer to all browsers for one second, so
many open pages cost little more than one. When `heptgond` restarts, the UI finds the new token by itself.

## The Sparkplug B sink

It has its own queue (`queues/<sink id>` under the state directory), its own delivery loop and its own
metrics, so everything above applies to it with these differences (details in `docs/sparkplug.md`):

- **Replay is flagged, not retained.** After an outage the backlog goes out after the births as DDATA with
  `is_historical = true`. Nothing is ever retained.
- **QoS 1 by default**, which deviates from the specification so that a record leaves the queue only after
  the broker acknowledged it. `qos: 0` follows the specification and can lose what was in flight.
- **A primary host** (`primary_host_id`) holds back the births. `awaiting_host` in `heptgonctl sinks`
  and `heptgon_sparkplug_awaiting_host` show it. If nothing is published and the queue grows, check that
  the host's `STATE` topic says online.
- **A rebirth** can be requested by a host; at most one per `rebirth_min_interval_s`. Counted in
  `heptgon_sparkplug_rebirth_requests_total{result}`.
- **Ignored commands** (everything except the rebirth request) show in `heptgon_sparkplug_ignored_commands_total`.
  A host that sends them is misconfigured: Heptgon never acts on them.
- A broker that is down for the Sparkplug sink does not touch the JSON sink, and the other way round.
- **Reload** changes only the devices whose points changed. The node is not reborn.

## Running the chaos tests

They need the test broker and `mosquitto_sub`. Inside the dev container:

```
just testenv-up                                   # on the host
HEPTGON_REQUIRE_BROKER=1 cargo test -p heptgond --test chaos
```

The disk-full test needs a small filesystem and is skipped without one. CI mounts a 1 MiB
tmpfs. Locally, start the dev image with one:

```
docker run --rm --user 1000:1000 --tmpfs /mnt/small:size=1m,uid=1000,gid=1000 \
  --add-host host.docker.internal:host-gateway -v "$PWD":/workspace -w /workspace \
  -e HEPTGON_CHAOS_SMALL_FS=/mnt/small -e HEPTGON_REQUIRE_SMALL_FS=1 \
  -e HEPTGON_REQUIRE_BROKER=1 -e HEPTGON_TEST_MQTT_HOST=host.docker.internal \
  heptgon-dev:local cargo test -p heptgond --test chaos
```

The Sparkplug chaos tests (outage, `kill -9`, overflow, disk full, reload under load) use the same
setup and the same tmpfs:

```
HEPTGON_REQUIRE_BROKER=1 cargo test -p heptgond --test chaos_sparkplug
```

The end-to-end tests with the independent decoder run from the host with
`testenv/sparkplug/run-e2e.sh` (see `testenv/sparkplug/README.md`).

## Running the tests of the web UI

They need the test broker and `mosquitto_sub` too. Inside the dev container:

```
cargo build -p heptgond
HEPTGON_REQUIRE_BROKER=1 cargo test -p heptgon-ui --test isolation   # kill -9 of the web UI loses no sample
just ui-e2e                                                          # the pages in Chromium, with both services
```

The dev image has no browser. `just ui-e2e` needs these two commands once, in `crates/heptgon-ui/web` after `npm ci`:
`npx playwright install --only-shell chromium`, and as root `npx playwright install-deps chromium`.

`testenv/ui-load.sh` (inside the dev container) measures throughput, latency, memory and CPU of `heptgond` without the UI, and with
the UI and one and ten browsers. Its numbers count for the machine it ran on. `MCP=1` turns the MCP endpoint on, and
`CASES='0 idle'` compares no UI with a UI that nobody asks.

## Connectors in operation

- **A source is down.** Every point of that connection is published with quality `bad`, no value and
  a reason (`comm_failure` or `timeout`). The connection state in `heptgonctl connections` goes
  `degraded` or `retrying` and back to `online`; reconnects use exponential backoff. When the source is
  back, values are `good` again.
- **A configuration error is permanent.** A wrong address, a point that does not fit the PDU, a
  missing certificate: the connection goes to `stopped` with the error code and is not retried until
  the config is reloaded. The message names the connection and the problem, never a secret.
- **Check before you trust.** `heptgonctl test-read <connection>` reads once through a temporary
  connection and publishes nothing; `heptgonctl browse <connection>` lists OPC UA variables. Both
  are rate limited to one call per second per connection, run one at a time for each, wait at most
  10 seconds, and are refused for a serial connection, whose port the running connection holds. The API also does both for a connection of a config that
  is not saved (`POST /v1/config/test-read`, `/v1/config/browse`), one at a time. A test is a second session: a device
  that allows one master may drop the running one or refuse the test.
- **Secrets.** Passwords are `${env:NAME}` or `${file:/path}` references. Private keys and
  certificates are files read at start. None of them is logged or shown by the API. `PUT /v1/secrets/{name}` with
  `{"value":"..."}` keeps a password in the daemon's state directory; `GET /v1/secrets` gives that directory and the names, never
  a value ([schemas/api/openapi.yaml](../schemas/api/openapi.yaml)). A replaced value is used after `heptgond` or the entry that
  names it restarts.
- **Read-only.** There is no write path. If you need to be sure on the wire, point the connector at
  a test server that logs requests (`testenv/check-no-writes.sh`).

### Serial ports

Modbus RTU opens a serial device, and so do Host Link, MEWTOCOL, M-Bus and DNP3 when configured
with `device`. The packaged `heptgond.service` sets
`PrivateDevices=true`, so the service does not see the host's serial ports. The package ships a
drop-in that opens them ([packaging.md](packaging.md)):

```
sudo install -D -m 644 /usr/share/doc/heptgon/modbus-rtu.conf.example \
  /etc/systemd/system/heptgond.service.d/modbus-rtu.conf
sudoedit /etc/systemd/system/heptgond.service.d/modbus-rtu.conf   # name your device
sudo systemctl daemon-reload && sudo systemctl restart heptgond
```

This loosens the sandbox: the service gets the devices the drop-in lists, and the `dialout` group.
Prefer a stable name such as `/dev/serial/by-id/...` for `device`. The drop-in has not been tested
on hardware, and RTU itself only against a pseudo-terminal
([modbus.md](connectors/modbus.md#simulator-gaps)).

### Connector chaos tests

They need the broker and the test servers (see [testenv/simulators/README.md](../testenv/simulators/README.md)):

```
HEPTGON_REQUIRE_BROKER=1 HEPTGON_REQUIRE_SIMS=1 HEPTGON_TEST_MQTT_HOST=host.docker.internal \
  HEPTGON_TEST_MODBUS=host.docker.internal:15020 HEPTGON_TEST_OPCUA=host.docker.internal \
  HEPTGON_TEST_S7=host.docker.internal:11102 cargo test -p heptgond --test chaos_connectors
```

For each connector: a broker outage is replayed without a gap in `seq`; the server link is cut and
restored 20 times with bad then good values every time; secrets stay out of the log and the API.
