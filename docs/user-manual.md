# Heptgon user manual

For people who use and look after a Heptgon gateway. It follows the order of the work: get to know
the pages, set up, add machines, send the data on, keep it running. Commands are typed in a terminal
on the gateway; `sudo` needs an administrator.

## What Heptgon does

Heptgon reads machines and publishes the values to an MQTT broker. It only reads: nothing here, no
page and no AI agent writes to a device.

```
machines  ->  connections  ->  points  ->  queue on disk  ->  broker  ->  SCADA, historian, MES
```

It does not keep history and it is no dashboard. It shows the last value of each point. For trends,
use a system that reads from the broker.

> Heptgon was tested with simulators only, not with real PLCs. Check the first values of every new
> machine against the machine itself.

## Words used here

- **Gateway**: the computer that runs Heptgon.
- `heptgond`: the service that reads and publishes. It works without the web pages.
- `heptgon-ui`: the service that shows these pages. Stopping it does not stop reading.
- **Connection**: one source, for example one PLC.
- **Point**: one value of a source, for example a speed. It has a path, an address and a data type.
- **Asset**: the machine a connection belongs to, for example `line1/press01`.
- Output: one place the values are sent to (a broker). The config calls it `sink`.
- Draft: a changed configuration that is only in your browser until you apply it.
- **Quality**: **Good**, **Uncertain** or **Bad**. A bad point has no value.

## Sign in, roles, language

1. Open the address your administrator gave you, for example `https://localhost:8443`.
2. If the browser warns about the certificate, compare its SHA-256 fingerprint with the one your
   administrator has. Do not go on if they differ.
3. Enter **User name** and **Password**, then select **Sign in**.

- A **Viewer** sees status and values.
- An **Engineer** can also change the configuration, test connections, set passwords, make agent
  tokens and apply proposals.
- The top bar switches the theme and the language. Your name, in the upper right corner, opens the
  menu with **Language**, **Theme** and **Sign out**. **Manual** and **About** are under **Help** in
  the list of pages.
- A session ends after 30 minutes without use, after 12 hours, and when the web service restarts.
- After 5 wrong passwords, sign-in waits 1 minute, then longer, up to 15 minutes.

If your plant has connected a directory (LDAP or Active Directory), sign in with your directory
name and password in the same form. Your name is shown as `ldap:name`. Change that password in the
directory, not here. These accounts cannot create agent tokens.

If you see **Sign in with SSO**, select it to sign in at your company's sign-in page. Your name is
shown as `oidc:name`. **Sign out** does not sign you out of that page.

## First start on a new gateway

An administrator installs the two packages and prepares the web pages once.

1. Install the packages.

```
sudo apt install ./heptgon_<version>_amd64.deb ./heptgon-ui_<version>_amd64.deb
```

2. Create the settings file of the web service.

```
sudo install -o root -g heptgon-ui -m 0640 /etc/heptgon-ui/heptgon-ui.yaml.example /etc/heptgon-ui/heptgon-ui.yaml
```

3. Add TLS to `/etc/heptgon-ui/heptgon-ui.yaml`. The configuration can only be changed over TLS.

```
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
```

4. Make the certificate and the first user (a password of at least 12 characters).

```
sudo heptgon-ui cert create --host localhost
sudo heptgon-ui user add admin --role engineer
```

5. Let the pages change the configuration, then start.

```
sudo heptgon-ui setup
sudo systemctl enable --now heptgon-first-run.path heptgon-ui
sudo systemctl restart heptgon-ui
```

6. Open the pages and sign in. On **Overview**, select **Set up this gateway**.
7. Fill in the gateway: `id`, `enterprise`, `site`, `hierarchy`. These names begin every topic.
8. Fill in the broker: `url`, for example `mqtt://192.168.1.20:1883`, and `mqtt_version`.
9. Keep the simulator as first connection, or choose your machine.
10. Select **Start the gateway**. The page waits until the gateway runs, then opens the connection.

If the gateway already runs from a config file, skip the first run: do steps 2 to 4, run
`sudo heptgon-ui setup`, then `sudo systemctl restart heptgond` and
`sudo systemctl enable --now heptgon-ui`.

## Reach the pages from another computer

By default only the gateway itself can open them. The simplest way is a tunnel from your computer:

```
ssh -L 8443:127.0.0.1:8443 user@gateway
```

Keep that terminal open and open `https://localhost:8443`.

To let other computers reach the gateway directly:

1. In `/etc/heptgon-ui/heptgon-ui.yaml` set the address and the names people type.

```
listen: 0.0.0.0:8443
hosts: [gateway.example, 192.0.2.10]
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
```

2. Remove the old certificate files, make a new one for these names and restart.

```
sudo rm /var/lib/heptgon-ui/tls/cert.pem /var/lib/heptgon-ui/tls/key.pem
sudo heptgon-ui cert create --host gateway.example --host 192.0.2.10
sudo systemctl restart heptgon-ui
```

3. Allow TCP port 8443 in the firewall only for the network of the people who need it.

## The pages

### Overview

The first line says whether all values reach the outputs, and what to do. Three boxes show the
devices, the gateway and the broker. **Needs attention** and **Recent events** follow, and **Data
path** opens the drawing of the whole path. Start every check here.

### Connections

One row per connection with its state, protocol, asset, points, values per second and when it last
answered. Use **Search by name, protocol or asset** or **Only with problems** in long lists. Select a
connection to see its points: value, quality and age. Select a point to see its topic (**Copy
topic**), times, reason and recent values. Old values are never shown as current.

### Assets

A tree: enterprise, site, the levels of the asset, datasets and points, with value, unit, quality and
trend. Select a level to open or close it, or use **Expand** and **Collapse** beside the search box.

To find one, type in **Search by asset or point**. Part of a name is enough, also over levels, such
as `press01/temp`. Select a point to see its age, address and topic beside the table.

Press Ctrl+K (Cmd+K on a Mac) on any page to search connections, points and pages.

### Outputs

Each broker: connected or not, waiting values, space used, age of the oldest value and lost values
with the reason.

### Alarms

Alarms and events reported by OPC UA servers, active ones first. The list starts when the gateway
service starts. It only shows alarms: nothing can be acknowledged from here.

### Activity

Connections and outputs that failed or came back, config changes, clock warnings, and, for an
Engineer, who signed in and what they changed. Older entries are in the logs.

### Gateways

Other gateways seen on a broker. It is off until an administrator turns it on (see "Many gateways").

### Config, Versions, Agents, Proposals

For an Engineer only. They are explained in the sections below.

### About

The versions, and whether a newer release exists if that check is on.

## Add a connection

The form has four steps: **Identity**, **Device**, **Points** and **Test and save**. Select a step or
**Next** to move; **Show all fields on one page** puts them all below each other.

1. Open **Connections** and select **Add a connection**.
2. Choose the `connector` (the protocol of the machine).
3. Give an `id` (short name without spaces or `/`) and an `asset` with as many parts as the
   hierarchy, for example `line1/press01`.
4. Fill in the block of the connector: at least the address of the device. Every field has a help text.
5. Set `interval_ms`, how often to read. 1000 means once a second.
6. Add the points (see the next section).
7. Select **Read values**. The gateway reads up to 50 points once. Nothing is saved or published.
8. Compare the values with the display of the machine.
9. Select **Save to the draft**. **Config** opens.
10. Select **Check**, read the changed lines, then apply.
11. Open the connection on **Connections** and see that the points are **Good**.

To change one, open it and use the edit button; to delete it, select **Remove** in the form, then
check and apply. The last values of a removed connection stay on the broker.

> A test is a second session to the device. A device that allows only one (IEC 104, DNP3, some PLCs)
> may drop the running connection.

## Add points

Every point has `path`, `address` and `type`. Select **Columns** to add what a point needs, such as
`scale`, `deadband` or `unit`. A column that is hidden keeps its values.

### One by one

In **Points**, select **Add a point** and give `path`, `address` and `type`. **Duplicate** copies a
row, **Delete** removes it. Data types: `bool`, `int8` to `int64`, `uint8` to `uint64`, `float32`,
`float64`, `string`, `bytes`, `datetime`, `json`.

### In a dataset

1. Below the table enter **Dataset name**, then select **Add a dataset**.
2. Select the button beside the dataset to add a point to it.
3. A dataset without a point is not saved.

### From a spreadsheet or CSV

Open **Import from a file or paste**.

1. Make columns with the headings `path`, `address`, `type`. Optional: `unit`, `description`,
   `interval_ms`, `heartbeat_s`, `stale_after_s`, `bit`, `scale_factor`, `scale_offset`,
   `deadband_abs`, `deadband_percent`, `range_min`, `range_max`.
2. Copy the cells with the heading row into **Paste cells with a header row, or CSV**, or choose a
   file.
3. Select **Add to the points** or **Replace the points**.

```
path,address,type,unit
spindle/speed,DB10.DBD0,float32,rpm
spindle/running,DB10.DBX4.0,bool,
```

### From Siemens TIA Portal (S7)

1. Tags: open the PLC tag table and export it as `.sdf` or `.xlsx`.
2. Data block: it needs "Optimized block access" off. Right click it, "Generate source from blocks",
   with all dependent blocks. You get a `.db` file.
3. In the form of an `s7` connection, choose the file at
   **Or choose a CSV file or a TIA Portal file (.sdf, .xlsx, .db)**. For a `.db` file enter the
   number first in **Data block number, for a .db file**.
4. Read the list of what was left out, then add or replace the points.
5. Compare a few addresses with the offsets in TIA Portal.

On the gateway the same is `heptgonctl import --tia-tags tags.sdf` or
`heptgonctl import --tia-db press.db --db-number 10`.

### By browsing (OPC UA)

1. In the form of an `opcua`, `eip` or `ads` connection, select **Browse**. `eip` lists the tags of
   a Logix controller, `ads` the symbols of the PLC; structures are left out.
2. Tick the variables you need. Choose a data type where the server gives none.
3. Add the ticked ones to the points. Browsing stops at 2,000 nodes or 6 levels.

## Addresses by protocol

### Simulator (sim)

Signals without a machine: `sine`, `ramp`, `counter`, `toggle`, `constant`, `random`.

```
sine:amplitude=1500,offset=1500,period_s=20
counter:step=1
toggle:period_s=15
```

### Siemens S7 (s7)

Settings: `host`, `rack` (0), `slot` (1). For S7-1200 and S7-1500, allow PUT/GET access in the PLC
and use data blocks without optimized access.

```
DB10.DBX4.2    bool
DB10.DBW4      int16 or uint16
DB10.DBD4      int32, uint32 or float32
DB10.DBB20/16  string of 16 characters
M20.0  MW20  I0.1  Q1.3
```

### Modbus TCP and RTU (modbus)

Settings: `transport` (`tcp` or `rtu`), `host` and `port`, or `device` and `baud`; `unit_id`,
`byte_order`, `word_order`, `address_base` (0 or 1, as the manual of the device counts).

```
co:1          coil (bool)
di:1          discrete input (bool)
hr:100        holding register
hr:100.3      bit 3 of a register (bool)
hr:300/8      text in 8 registers
ir:5          input register
```

A serial port also needs the service drop-in `modbus-rtu.conf.example` from
`/usr/share/doc/heptgon/`.

### OPC UA (opcua)

Settings: `endpoint` (`opc.tcp://host:4840`), `security_policy`, `security_mode`, `auth`. For alarms
add `alarms`.

```
ns=2;s=Press1.Speed
ns=2;i=1234
```

### Mitsubishi (slmp)

```
D100  W1F  R10       word
D200/16              text
D100.A               bit 10 of a word
M20  X1F  Y10        bit
```

`X`, `Y`, `B` and `W` are hexadecimal; on FX5 set `xy_radix: octal`.

### Omron (fins) and EtherNet/IP (eip)

```
D100  CIO10  W10  H10        fins words
D100.05                      fins bit
Speed  Motor.Speed           eip tag
Line[3].Count                eip array element
Program:Main.Count           eip program tag
```

### Beckhoff (ads)

Add a route on the TwinCAT system for the gateway first. Settings: `host`, `target_net_id`.

```
MAIN.speed
GVL.motor.temperature
```

### Keyence (hostlink) and Panasonic (mewtocol)

```
DM100  DM110.3  MR1201       Keyence
DT100  DT110.3  R10A         Panasonic
```

Host Link, MEWTOCOL, M-Bus and DNP3 also work over a serial line: give `device` (for example
`/dev/ttyUSB0`), `baud`, `parity` and `stop_bits` instead of `host` and `port`. The service needs
access to the port, as for Modbus RTU. Serial lines have been tested with simulators only.

### Energy and buildings (iec104, dnp3, mbus, bacnet)

```
400                IEC 104 information object address
ai:0  bi:0  counter:1      DNP3
1:0                M-Bus: primary address and record
analog-input:1     BACnet
```

### Other sources

```
1.3.6.1.2.1.1.3.0          snmp: object identifier
Xposition                  mtconnect: dataItemId
plant/line1/temp|/value    mqtt: topic and JSON pointer
press01|Temperature        sparkplug: device and metric
/press/temp                http: JSON pointer
temperature                file: column or JSON pointer
```

For `sql` use the `plugin` connector with the program `heptgon-plugin-sql`. It only runs a `select`.

## Passwords

A config never holds a password, only a reference to it.

1. Under a password field, select the button to set a new one.
2. Enter **Name to keep it under** and **New password**, then **Save password**.
3. The field now refers to it. Save the form and apply.

Nothing can read a password back. To replace one, save it under a new name and apply.

## Work on the values

Add these to a point in the form or on **Config**.

### Scale, bit, deadband

```
scale: { factor: 0.1, offset: 0 }   # raw 455 becomes 45.5
bit: 3                              # one bit of an integer, type bool
deadband: { abs: 0.5 }              # publish only changes of 0.5 or more
heartbeat_s: 60                     # send an unchanged value again
stale_after_s: 10                   # mark uncertain when the source is silent
```

### Datasets

```
- { dataset: motor, path: speed, address: 'DT100', type: int16 }
```

The point becomes `motor/speed`. Its topic moves, and the old retained message stays on the broker.

### Calculated points

```
- { path: temp_f, type: float64, expression: 'temp_c * 9 / 5 + 32' }
- { path: temp_avg, type: float64, aggregate: { of: temp_c, function: mean, window_s: 60 } }
- { path: temp_smooth, type: float64, filter: { of: temp_c, function: lowpass, tau_s: 10 } }
- { path: cycle/force, type: float32, sample: { of: force, on: cycle_done, edge: rising } }
- { path: energy_per_part, type: float64, expression: '[meter:power] / parts' }
```

- `expression` can use `+ - * / %`, comparisons, `&& || !`, `abs`, `min`, `max`, `round`.
- `aggregate` can use `min`, `max`, `mean`, `count`, `stddev`, `rms`, `range`, `delta` over a
  time window.
- `filter` smooths one point at every reading: `lowpass` (with `tau_s`), `mean` or `median` (with
  `samples`), or `rate` for the change per second.
- `sample` takes a value at the moment a trigger changes (`rising`, `falling`, `change`).
- `[connection:point]` uses a point of another connection.
- A calculated point can use another calculated point, but not in a circle. A bad input gives a
  bad result.
- In the points table, **Columns** adds `filter`, `aggregate`, `expression` and `sample`.
- For your own program over several signals, add `processors` to the connection in the config
  file (experimental). The program is installed on the gateway by an administrator.

### Templates

For several equal machines, write the points once under `templates` and let each connection name the
`template` with its own `params`.

## Outputs and topics

1. Open **Outputs** and select **Add an output**.
2. Choose `type`: `mqtt-json` (JSON with one topic per point), `mqtt-sparkplug` (Sparkplug B) or
   `http-push` (the JSON messages in HTTPS POST requests). For `http-push` the `url` is
   `https://host/path`, a `password` without `username` is sent as a bearer token, and
   [config.md](config.md#https-push-sink-type-http-push) says what the endpoint has to answer.
   `influxdb` and `postgresql` write the samples into a database: see
   [config.md](config.md#influxdb-output-type-influxdb). `kafka` writes the JSON messages into one
   topic of Apache Kafka: the `url` is `kafkas://host:9093`, see
   [config.md](config.md#kafka-output-type-kafka).
3. Enter `url` (`mqtt://host:1883`, or `mqtts://host:8883` with TLS), `username`, `password`,
   `ca_file`, and for mutual TLS `client_cert_file` and `client_key_file`.
4. Choose `queue.overflow`: `drop_oldest` keeps the newest data, `drop_newest` keeps the oldest.
5. **Save to the draft**, **Check**, apply.

To send to a cloud broker, follow [aws.md](aws.md) (AWS IoT Core: set `retain` to off) or
[azure.md](azure.md) (not tested against Azure).

The JSON output publishes these topics:

```
enterprise/site/line/asset/data/point      value, retained
enterprise/site/line/asset/meta/point      unit and description
enterprise/site/line/asset/event/type      events
enterprise/site/_heptgon/gateway/status    state of the gateway
```

A value looks like this. Check `q` before you use `v`.

```
{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}
```

## Check, apply, go back

### Change the whole config

1. Open **Config**.
2. Edit the text. Indent with spaces.
3. Select **Check**. It shows what would be added, removed or restarted. Nothing changes yet.
4. Optionally write a **Note for this version (optional)**.
5. Select the apply button. If the gateway cannot load the new config, the old file is put back.

If the file changed meanwhile, select **Open the new file** and copy your changes over.

### Go back to an earlier version

1. Open **Versions**. The last 50 are kept.
2. Compare a version with the current file.
3. Select **Use this version**, then check and apply it.

### Change enterprise, site or hierarchy

1. Edit the `node:` block on **Config** and apply. A new hierarchy also needs new `asset` paths.
2. An administrator runs `sudo systemctl restart heptgond`.

Every topic moves. Old retained messages stay on the broker.

## How much is kept

No list grows without end. When a list is full, the oldest entry goes.

- Activity: the last 500 events of the gateway and the last 500 audit entries of the web service. Both are empty again after a restart. For older ones use `journalctl`, as long as the system keeps its journal.
- Config versions: the last 50.
- Proposals: at most 100 open ones, 20 for each agent. A new one is refused when that is reached. Of the applied and rejected ones the newest 100 stay; older ones are deleted and not archived.
- Alarms: 500. A cleared alarm goes first. The list is empty again after a restart.
- Agents: 50. A new one is refused until you revoke one.
- Gateways on the screen of many gateways: 200.

Long lists are shown in parts:

- Points and browse results: 200 on a page.
- Activity: 100 first, then more when you ask.
- Assets: 200 points on a page, from at most 10 connections.

Config versions, proposals, alarms, agents, connections and gateways have no pages.

## When the broker is away

Values wait in a queue on disk and are sent when the broker is back, marked `replay`. Nothing is
lost until a limit is reached: `max_bytes` (256 MiB) or `max_age_s` (24 hours).

Estimate the space: points per second, times seconds of outage, times about 250 bytes. For 500
points each second and a 4 hour outage that is about 1.8 GB.

While the gateway or a device is off, nothing is read, and those values are not recovered.

## Clock

Times come from the gateway unless the source sends its own. Keep the gateway and the PLCs on the
same time server (NTP). To be warned when the gateway differs, add:

```
node:
  time: { ntp_server: 192.168.1.1 }
```

Heptgon warns. It never sets a clock.

## Many gateways and standby

### See many gateways

1. In `/etc/heptgon-ui/heptgon-ui.yaml` add the broker, then restart `heptgon-ui`.

```
fleet:
  url: mqtts://broker:8883
  username: monitor
  password_file: /etc/heptgon-ui/broker-password
```

2. Open **Gateways**.

### A standby gateway

Give a second gateway the same config, another `node.id`, and:

```
node:
  id: edge-02
  standby: { of: edge-01, takeover_after_s: 30 }
```

It reads nothing until `edge-01` is gone for that time. There is a gap during the change, and if the
first gateway only loses the broker, both read for a while.

Keep both configs the same by hand. If they differ, **Gateways** says which part under the standby
(`hierarchy`, `sinks` or `connections`), and the standby logs it.

## AI agents

An agent can read the gateway and propose changes. Only an Engineer applies them. Whatever an agent
reads goes to its AI provider: decide first whether that is allowed.

### Turn it on

1. TLS and `sudo heptgon-ui setup` must be done.
2. Add to `/etc/heptgon-ui/heptgon-ui.yaml`, then `sudo systemctl restart heptgon-ui`.

```
mcp:
  enabled: true
```

### Give an agent access

1. Open **Agents**.
2. Enter **Name**, choose **Access** (**Read** or **Read and propose**) and the number of days.
3. Select **Create token**, copy the token (shown only once), then **I have copied it**.
4. In the AI client set the address `https://gateway:8443/mcp` and the header
   `Authorization: Bearer <token>`.

To stop an agent, revoke its token on **Agents**.

### Review a proposal

1. Open **Proposals** and open one.
2. Look first at changed addresses, changed topics and removals. Read the reason as a claim.
3. Select **Apply** or **Reject**.

## Users

An **Engineer** opens **Users** to see who may sign in.

1. To add a person, give a name, a role and a password of at least 12 characters, then select
   **Add a user**.
2. Change a role in the list. **Set password** gives a new password. **Remove user** ends the access.
3. Everyone changes their own password with **Change password**, in the menu under their name.

A new password ends that person's other sessions and the agent tokens they made. The last
**Engineer** cannot be removed. The same can be done on the gateway:

```
sudo heptgon-ui user add maria --role viewer
sudo heptgon-ui user list
sudo heptgon-ui user remove maria
```

Forgotten password: another **Engineer** selects **Set password**. With no **Engineer** left who can
sign in, remove the user on the gateway and add them again.

## Backup, upgrade, remove

### Backup and restore

```
sudo heptgonctl backup --out /root/heptgon-backup.tar
```

The file holds passwords and keys and is not encrypted. Keep it as safe as the gateway. To restore:
install the same version, stop both services, then
`sudo tar -C / -xpf /root/heptgon-backup.tar`, run `heptgonctl validate` and start them.

### Upgrade

1. Make a backup.
2. Install both packages of the same version in one command.
3. Restart the gateway service.

```
sudo apt install ./heptgon_<version>_amd64.deb ./heptgon-ui_<version>_amd64.deb
sudo systemctl restart heptgond
```

### Remove

```
sudo apt remove heptgon-ui
```

The gateway service goes on. Settings, users and certificate stay.

## When something is wrong

### A connection has no link

1. Read the message on **Overview** or on the connection.
2. Check power and cable, then `ping` the device from the gateway.
3. Check `host`, `port`, and for S7 `rack` and `slot`, for Modbus `unit_id`.
4. Check that no firewall blocks and the device has a free session.
5. Run `heptgonctl test-read <connection>` on the gateway.

### A point is bad or wrong

1. Select the point and read its reason.
2. Check the address and `type` against the manual of the device.
3. Number far too large or odd: check `byte_order`, `word_order` or `address_base` (Modbus).

### Nothing arrives at the broker

1. Open **Outputs**: is it connected, do values wait, what is the last error?
2. Check `url`, user, password, certificate and the rights of the user on the broker.
3. Sparkplug with a primary host: the host has to be online.
4. The log says `no acknowledgement from the broker within 30 s`: the broker drops messages over a
   limit. For AWS IoT Core set `retain` to off ([aws.md](aws.md)).

### The pages do not work

```
systemctl status heptgond heptgon-ui
journalctl -u heptgon-ui
sudo heptgon-ui health
```

- "The gateway service is not answering": `heptgond` is stopped, or `api` in the settings is not
  its address.
- The browser says `unknown_host`: add the name you typed to `hosts`.
- **Config** cannot save: TLS is off, or `sudo heptgon-ui setup` was not run.

### Ask for help

```
sudo heptgonctl support-bundle -c /etc/heptgon/heptgon.yaml
```

The file holds device addresses and names. Read it before you send it.

## Commands

```
heptgonctl status                 state of the gateway
heptgonctl connections [ID]       connections and their counters
heptgonctl sinks [ID]             outputs and queues
heptgonctl test-read ID [POINT]   one read, nothing is published
heptgonctl browse ID              variables of an OPC UA server, tags of eip and ads
heptgonctl reload                 read the config file again
heptgonctl validate --config F    check a config file
```
