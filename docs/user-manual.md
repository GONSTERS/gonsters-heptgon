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

What it cannot do:

- Write to a device, acknowledge an alarm or start anything on a machine.
- Read values from the time when the gateway or the device was off.
- Run on Windows. It needs Linux on x86_64 or aarch64.

The pages need Safari 17.5, Firefox 124, Chrome or Edge 123, or later. They load nothing from the
internet.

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
directory, not here. These accounts cannot create agent tokens, and cannot add or change local
accounts.

If you see **Sign in with SSO**, select it to sign in at your company's sign-in page. Your name is
shown as `oidc:name (identifier)`; the identifier is the one your sign-in provider keeps for you.
**Sign out** does not sign you out of that page. These accounts cannot create agent tokens, and
cannot add or change local accounts.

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

### On Fedora, Red Hat and similar

Step 1 is this command; the other steps are the same.

```
sudo dnf install ./heptgon-<version>.x86_64.rpm ./heptgon-ui-<version>.x86_64.rpm
```

### In containers

Each release from 1.4.0 publishes two images for x86_64 and aarch64:

```
docker pull ghcr.io/gonsters/heptgon:<version>
docker pull ghcr.io/gonsters/heptgon-ui:<version>
```

`deploy/containers/compose.yaml` in the source of Heptgon builds them there and runs them
together. Put `heptgon.yaml` and `heptgon-ui.yaml` (with `listen`, `hosts` and `tls` as in the next
chapter) beside it, readable by everybody (mode 0644), then:

```
docker compose run --rm heptgon-ui user add admin --role engineer
docker compose run --rm heptgon-ui cert create --host gateway.example
docker compose up -d
```

In containers the pages show the state only: there is no first start, and the config is changed in the
file. After `heptgond` restarted by itself, run `docker compose restart heptgon-ui`.

### On Kubernetes or k3s

The Helm chart in `deploy/helm/` runs one gateway, without the web pages:

```
helm install line-a deploy/helm/heptgon --set-file config=line-a.yaml
```

Passwords go into a `Secret` named in `existingSecret`, and the config names them as
`${file:/etc/heptgon/secrets/KEY}`. The pod restarts when the config changes. The chart has not been
installed on a real cluster.

### Try it without a PLC (demo)

From the source folder, with Docker:

```
docker compose -f deploy/demo/compose.yaml up --build -d
```

It runs a simulated machine, the gateway, an MQTT broker (`127.0.0.1:11884`), Prometheus and Grafana
(`http://127.0.0.1:13000`), without the Heptgon web pages. For trying only: the broker and Grafana
accept anyone on that computer. Remove it with `docker compose -f deploy/demo/compose.yaml down -v`.

Examples for Node-RED, Power BI and Ignition are in `examples/integrations/`. Devices that users
report are listed in `docs/device-matrix.md`.

### Update a gateway without internet

1. On a computer with internet: `deploy/offline/bundle.sh 1.4.1 deb amd64 heptgon-update`
   (choose the version, `deb` or `rpm`, and `amd64` or `arm64`).
2. Copy the folder `heptgon-update` to the gateway.
3. On the gateway: `sudo ./heptgon-update/install.sh`. The files are checked against their checksums
   first; if they differ, nothing is installed.

The gateway needs the package `ca-certificates`; a gateway that already runs Heptgon has it.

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

### Check the certificate

The browser warns about a certificate the gateway made itself. Compare its SHA-256 fingerprint with
this one before you go on:

```
sudo openssl x509 -in /var/lib/heptgon-ui/tls/cert.pem -noout -fingerprint -sha256
```

It is valid for 820 days. To renew it, repeat step 2 above.

The service writes a warning to its log 30 days before this certificate ends, and once a day after.
The certificate is read from the file at each check. A new one is used after a restart of
`heptgon-ui`.

### Use your own certificate

Put the certificate (PEM, with the chain, yours first) and its key where the web service can read
them, set `tls.cert` and `tls.key` to these files, and restart `heptgon-ui`. Restart it again after
each renewal.

```
sudo install -o root -g heptgon-ui -m 0644 gateway.pem /etc/heptgon-ui/cert.pem
sudo install -o root -g heptgon-ui -m 0640 gateway.key /etc/heptgon-ui/key.pem
```

### Behind a reverse proxy

- Leave `listen` on `127.0.0.1` if the proxy is on the same computer, and put the public name into
  `hosts`.
- The proxy has to serve HTTPS and pass the `Host` header on unchanged.
- All users of the proxy count as one address: 20 wrong passwords block the sign-in for all of them.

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

### Trend of a point

The details of a point show a small line chart under **Trend**. It holds the values seen while the page
was open, at most 600 of them. Nothing is stored: close the page and the chart starts again. For long
history, use an output such as InfluxDB or PostgreSQL.

### Outputs

Each output with its type: connected or not, its address, waiting values, space used, age of the
oldest value and lost values with the reason.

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

### Settings every connection has

- `interval_ms`: how often to read, 10 to 3600000. A point can have its own.
- `timeout_ms`: longest wait for one read, 5000 unless set. Raise it for a slow device.
- `max_inflight`: reads at the same time, 1 unless set. Many PLCs allow only one.
- `max_reads_per_s`: a limit that protects a weak device. Off unless set.
- `max_batch`: points in one read, 100 unless set.
- `start_jitter_ms`: spreads the first reads, so that not all connections start at once.

## Add points

Every point has `path`, `address` and `type`. Select **Columns** to add what a point needs, such as
`scale`, `deadband` or `unit`. A column that is hidden keeps its values.

### One by one

In **Points**, select **Add a point** and give `path`, `address` and `type`. **Duplicate** copies a
row, **Delete** removes it. Data types: `bool`, `int8` to `int64`, `uint8` to `uint64`, `float32`,
`float64`, `string`, `bytes`, `datetime`, `json`.

Choose the type the device uses, not the one you would like. A value that does not fit is **Bad**
with the reason `type_mismatch`. To get another unit or type, use `scale` or a calculated point.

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

## Settings and addresses by protocol

The examples are what a connection looks like on **Config**, without its `id` and `asset`. In the form
the same names are fields. Addresses with `:`, `|` or `/` stand in quotes.

Most of these protocols have no password and no encryption: keep the machines in a network of their
own. All were tested with simulators only.

### Simulator (sim)

Signals without a machine: `sine`, `ramp`, `counter`, `toggle`, `constant`, `random`.

```
sine:amplitude=1500,offset=1500,period_s=20
counter:step=1
toggle:period_s=15
sine:amplitude=10,fault=bad      always bad, to test what reads the data
```

### Siemens S7 (s7)

1. For S7-1200 and S7-1500, allow PUT/GET access in the PLC, and turn "Optimized block access" off
   for each data block you read.
2. Set `host`, `rack` (0 unless set) and `slot` (1 unless set; an S7-300 usually has 2).

```
connector: s7
s7: { host: 192.0.2.10, rack: 0, slot: 1 }
points:
  - { path: speed, address: DB10.DBD4, type: float32 }
  - { path: running, address: DB10.DBX4.0, type: bool }
  - { path: name, address: DB10.DBB20/16, type: string }
```

```
DB10.DBX4.2    bool
DB10.DBB4      int8 or uint8
DB10.DBW4      int16 or uint16
DB10.DBD4      int32, uint32 or float32
DB10.DBB20/16  STRING of 16 characters
M20.0  MW20  I0.1  Q1.3    flags, inputs, outputs
```

64 bit types and `S5Time` are not supported.

### Modbus TCP and RTU (modbus)

`byte_order`, `word_order` and `address_base` have no safe default: take them from the manual of the
device. `address_base` is 0 or 1, as the manual counts.

```
connector: modbus
modbus: { transport: tcp, host: 192.0.2.9, unit_id: 1, byte_order: big, word_order: big, address_base: 0 }
points:
  - { path: power, address: 'hr:100', type: float32 }
  - { path: running, address: 'hr:102.3', type: bool }
```

Over a serial line (see also "Serial lines"):

```
connector: modbus
modbus: { transport: rtu, device: /dev/ttyUSB0, baud: 19200, parity: even, stop_bits: 1, unit_id: 1, byte_order: big, word_order: big, address_base: 0 }
points:
  - { path: power, address: 'ir:5', type: uint16 }
```

```
co:1          coil (bool)
di:1          discrete input (bool)
hr:100        holding register; 32 bit types use two, 64 bit types four
hr:100.3      bit 3 of a register (bool)
hr:300/8      text in 8 registers
ir:5          input register
```

`max_registers_per_read` (125) and `max_gap` (0) control how neighbouring registers are read together.

### OPC UA (opcua)

```
connector: opcua
opcua: { endpoint: 'opc.tcp://192.0.2.8:4840' }
points:
  - { path: speed, address: 'ns=2;s=Press1.Speed', type: float64 }
```

The address is the node id, such as `ns=2;s=Press1.Speed` or `ns=2;i=1234`. Browsing finds it.

With security, a user and alarms:

```
opcua:
  endpoint: opc.tcp://192.0.2.8:4840
  security_policy: basic256sha256
  security_mode: sign_and_encrypt
  auth: user
  username: heptgon
  password: ${env:OPCUA_PASSWORD}
  client_certificate: /etc/heptgon/opcua/client.pem
  private_key: /etc/heptgon/opcua/client.key
  trust_store: /etc/heptgon/opcua/trusted
  application_uri: urn:heptgon:client
  alarms: { min_severity: 200 }
```

1. Put the certificate of the server into the directory `trust_store`. A server that is not there is
   refused.
2. Trust the client certificate of the gateway on the server. `application_uri` has to be in it.
3. The private key has to be a PEM file without a password.
4. `auth` is `anonymous`, `user` or `certificate`. A user needs a secure mode.

`sampling_ms` and `publishing_ms` (1000) set how fast the server reports changes.

### Mitsubishi (slmp)

1. In the engineering tool, open a TCP port for SLMP (MC protocol) with binary code.
2. Put its number in `port`. One opened port may allow one client only.

```
connector: slmp
slmp: { host: 192.0.2.11, port: 5007 }
points:
  - { path: count, address: D100, type: int16 }
  - { path: running, address: M20, type: bool }
```

```
D100  W1F  R10  ZR1000    word; 32 bit types use two
D200/16                   text of 16 bytes
D100.A                    bit 10 of a word
M20  X1F  Y10  L5         bit
TN0  CN0                  timer, counter
```

`X`, `Y`, `B` and `W` are hexadecimal; on FX5 set `xy_radix: octal`. For a CPU behind another one, set
`network`, `station` and `module_io`.

### Omron (fins)

```
connector: fins
fins: { host: 192.0.2.12 }
points:
  - { path: count, address: D100, type: int16 }
  - { path: alarm, address: D100.05, type: bool }
```

```
D100  CIO10  W10  H10  A448    word; 32 bit types use two
D100.05                        bit 0 to 15
D200/16                        text of 16 bytes
T5  C5                         timer, counter
```

The port is 9600 over TCP; `transport: udp` changes that. BCD values are not converted. For NJ and NX
use `eip`.

### EtherNet/IP (eip)

Set `slot` (usually 0) for a ControlLogix CPU behind an Ethernet module; leave it out for CompactLogix
and Omron.

```
connector: eip
eip: { host: 192.0.2.13, slot: 0 }
points:
  - { path: speed, address: Motor.Speed, type: float32 }
  - { path: count, address: 'Program:Main.Count', type: int32 }
```

```
Speed  Motor.Speed       tag, member of a structure
Line[3].Count            array element
Program:Main.Count       program tag
Status.5                 bit 5 of an integer (bool)
```

The type has to be that of the controller: `INT` is `int16`, `DINT` is `int32`, `REAL` is `float32`.

### Beckhoff (ads)

1. On the TwinCAT system, add a static route for the gateway: its IP address and its AMS net id, which
   is the IP address followed by `.1.1` unless you set `source_net_id`.
2. Set `host` and `target_net_id`. For TwinCAT 2 also `target_port: 801`.

```
connector: ads
ads: { host: 192.0.2.14, target_net_id: 192.0.2.14.1.1 }
points:
  - { path: speed, address: MAIN.speed, type: float64 }
```

The address is the full symbol name: `MAIN.speed`, `GVL.motor.temperature`, `MAIN.values[3]`.

### Keyence (hostlink)

```
connector: hostlink
hostlink: { host: 192.0.2.15, port: 8501 }
points:
  - { path: count, address: DM100, type: int16 }
  - { path: running, address: MR1201, type: bool }
```

`DM`, `EM`, `FM`, `ZF`, `TM` and `W` are words, `DM110.3` is one bit of a word. `R`, `MR`, `LR`, `CR`,
`B` and `VB` are bits: `MR1215` is channel 12, bit 15.

### Panasonic (mewtocol)

The port is the one set in the PLC. `station` is 1 to 99.

```
connector: mewtocol
mewtocol: { host: 192.0.2.16, port: 9094, station: 1 }
points:
  - { path: count, address: DT100, type: int16 }
  - { path: running, address: R10A, type: bool }
```

`DT`, `LD`, `FL`, `WX`, `WY`, `WR` and `WL` are words, `DT110.3` is one bit. `X`, `Y`, `R` and `L` are
contacts: `R10A` is word 10, bit 10.

### IEC 60870-5-104 (iec104)

```
connector: iec104
interval_ms: 10000
iec104: { host: 192.0.2.17, common_address: 1 }
points:
  - { path: breaker, address: '100', type: bool }
  - { path: power, address: '400', type: float32 }
```

The address is the information object address. Each reading asks the station for all values, so choose
a long interval. Single and double points are `bool`, scaled values `int16`, normalised and short
float values `float32`, counters `int32`.

### KNX (knx)

For building and utility values through a KNXnet/IP interface or router.

```
connector: knx
knx: { host: 192.0.2.30, read_at_start: true }
points:
  - { path: room/temperature, address: 3/1/10, type: float32 }
  - { path: pump/running, address: 1/2/3, type: bool }
```

- The address is a group address from the ETS project: `main/middle/sub`.
- The type is chosen by the size of the value: `bool` for 1 bit, `uint8` for 1 byte, `float32` for
  2-byte and 4-byte floating point, `int32` or `uint32` for 4-byte counters, `string` for text.
- Values arrive when a telegram is on the bus. Until then the point is **Bad**. With
  `read_at_start: true` the gateway asks once for each group after connecting; an object answers
  only if its read flag is set in ETS.
- The gateway cannot write to the bus. It takes one of the tunnels of the interface.
- KNX Secure is not supported. Tested only against a simulator written for this project.

### DNP3 (dnp3), experimental

```
connector: dnp3
dnp3: { host: 192.0.2.18, outstation_address: 10, master_address: 1 }
points:
  - { path: level, address: 'ai:0', type: float32 }
  - { path: pump, address: 'bi:0', type: bool }
```

`bi` and `bo` are binary, `ai` and `ao` analog, `counter` counters. The outstation chooses the number
format; if fractions are cut off, set a float variation there.

### M-Bus (mbus)

Over a transparent M-Bus to TCP gateway or a serial line. Battery meters may allow few readings a day.

```
connector: mbus
interval_ms: 60000
mbus: { host: 192.0.2.19, port: 10001 }
points:
  - { path: energy, address: '1:0', type: float64 }
```

`1:0` is the meter with primary address 1 and the first record of its answer. Values come in base
units (Wh, m3, W, degrees C); use `float64`.

### BACnet/IP (bacnet)

```
connector: bacnet
bacnet: { host: 192.0.2.20 }
points:
  - { path: room, address: 'analog-input:1', type: float32 }
```

The address is the object type and instance: `analog-input:1` or `ai:1`, also `ao`, `av`, `bi`, `bo`,
`bv`, `mi`, `mo`, `mv`. Real is `float32`, binary `bool`, multi-state `uint32`.

### SNMP (snmp)

```
connector: snmp
snmp: { host: 192.0.2.21, username: heptgon, auth_password: '${env:SNMP_AUTH}', priv_password: '${env:SNMP_PRIV}' }
points:
  - { path: uptime, address: 1.3.6.1.2.1.1.3.0, type: uint32 }
```

The address is the number of the object, not its name. For version 2c set `version: v2c` and
`community`; it is sent unencrypted. A wrong password shows as a timeout.

### MTConnect (mtconnect)

```
connector: mtconnect
mtconnect: { host: 192.0.2.22, port: 5000 }
points:
  - { path: x, address: Xposition, type: float64 }
```

The address is the `dataItemId`. `device` limits it to one device of the agent.

### MQTT (mqtt)

Takes values from messages that others send to a broker.

```
connector: mqtt
mqtt: { url: 'mqtt://192.0.2.23:1883' }
points:
  - { path: temp, address: 'plant/line1/temp|/value', type: float64 }
```

The address is the topic, then `|` and the place in the JSON message. Without `|` the whole message is
the value. `+` and `#` are allowed. Topics of this gateway's own enterprise and `spBv1.0` are refused,
because that could make a loop.

### Sparkplug B (sparkplug)

```
connector: sparkplug
sparkplug: { url: 'mqtt://192.0.2.23:1883', group_id: plant, edge_node_id: node1 }
points:
  - { path: temp, address: 'press01|Temperature', type: float64 }
```

The address is `metric`, or `device|metric`. After a start there are no values until the edge node sends
its births again: restart it, or ask for a rebirth from its host.

### HTTP (http)

```
connector: http
http: { url: 'https://192.0.2.24/api/status', bearer_token: '${env:PRESS_TOKEN}' }
points:
  - { path: temp, address: '/press/temp', type: float64 }
```

Reads a JSON document with `GET`. The address is a JSON pointer: `/press/temp`, `/items/0/count`.
Passwords and tokens need `https`.

### File (file)

Reads a `.csv` or `.json` file that another program writes.

1. Create the directory once. The gateway reads files only from there.

```
sudo install -d -o root -g heptgon -m 0750 /var/lib/heptgon-ingest
```

2. Give the other program the right to write into a directory below it.
3. Name the file:

```
connector: file
file: { name: line1/values.csv }
points:
  - { path: temp, address: temperature, type: float64 }
```

In a `.csv` file the first line names the columns, and the last complete line is read; the address is the
column. In a `.json` file the address is a JSON pointer. Set `stale_after_s` to notice a writer that
stopped.

### Record and replay

Play recorded signals back to try scripts, alarms and dashboards with real data.

1. Record: add a file output with `format: csv` (see *CSV and Parquet files, and S3*). Each file it
   writes is one recording.
2. Copy a file into the ingest directory of the gateway that replays it.
3. Name it with `replay: true`:

```yaml
connector: file
file: { name: recordings/monday.csv, replay: true }
points:
  - { path: temp, address: 'line1:temp', type: float64 }
  - { path: running, address: 'running', type: bool }
```

The address is the point as the recording names it, or `asset:point` when the recording holds the
same point of several assets. The rows are played as far apart as they were recorded, and one second
after the last row the recording starts again. A quality of `bad` or `uncertain` is played too.
Before the first row of a point its value is bad. A recording is at most 16 MiB and is read when the
connection starts.

Replayed values are published like live ones, with the time of the replay. Give the connection an
asset of its own, so that nobody takes them for the machine.

### SQL database (plugin), experimental

Reads one row from PostgreSQL. The package brings the program.

1. Make a database user that may only `select` from the table.
2. Write a query that gives exactly one row. The address of a point is the name of a column.

```
connector: plugin
plugin:
  path: /usr/lib/heptgon/plugins/heptgon-plugin-sql
  settings:
    host: db.example
    database: plant
    user: heptgon
    query: select speed, state from press_status where id = 1
  secrets: { password: '${env:DB_PASSWORD}' }
points:
  - { path: speed, address: speed, type: float64 }
  - { path: state, address: state, type: string }
```

### Serial lines

Modbus RTU uses a serial line, and so do Host Link, MEWTOCOL, M-Bus and DNP3 with `device` instead of
`host` and `port`:

```
connector: mbus
interval_ms: 60000
mbus: { device: /dev/ttyUSB0, baud: 2400, parity: even, stop_bits: 1 }
points:
  - { path: energy, address: '1:0', type: float64 }
```

1. Let the service use the port: install this file, write your device into it, and restart.

```
sudo install -D -m 644 /usr/share/doc/heptgon/modbus-rtu.conf.example /etc/systemd/system/heptgond.service.d/modbus-rtu.conf
sudoedit /etc/systemd/system/heptgond.service.d/modbus-rtu.conf
sudo systemctl daemon-reload && sudo systemctl restart heptgond
```

2. Prefer a name from `/dev/serial/by-id/`: it stays the same after a restart.
3. Set `baud`, `parity` and `stop_bits` as on the device. The line has 8 data bits.
4. Give one port to one connection only.

Serial lines were tested without real devices.

### Device inventory

Heptgon can ask a device what it is: maker, model, firmware, serial number and name. It only reads.

| Protocol | What the device must allow |
|---|---|
| Siemens S7 | PUT/GET access, as for reading values |
| EtherNet/IP | nothing extra |
| Modbus TCP | "read device identification" (function 43/14); many devices lack it |
| Mitsubishi, Omron, Beckhoff | nothing extra |
| OPC UA | the server answers about itself, not about the machine behind it |
| SNMP | `system` objects; maker, firmware and serial need ENTITY-MIB |

Other protocols, and serial lines, cannot tell.

On the Connections page (Engineer), open **Device inventory**, then **Read device identities** and
**Download the inventory as CSV**. Without the pages: `heptgonctl inventory > inventory.csv`.

The text comes from the device. Treat it as a claim, not as proof. These requests are tested against
simulators only, not against real equipment.

### Find devices on a network

Before you write connections, Heptgon can look which controllers answer:

```
heptgonctl discover 192.168.1.0/24 > found.csv
```

Run it only on a network you are allowed to probe, and best while the line is stopped: some old
devices react badly to any probe.

It asks one address at a time, pauses 500 ms before each connection, and only reads. It takes one
private network of at most /24 per run; a full one takes minutes. It tries Modbus (502), S7 (102),
EtherNet/IP (44818), Mitsubishi (5007), Omron over TCP (9600) and notes an open OPC UA port (4840).
`--protocol s7,modbus` looks for fewer, `--port modbus=1502` for another port, `--delay-ms 2000` is
gentler. There is no button for this in the pages, and agents cannot do it.

## Passwords

A config never holds a password, only a reference to it.

1. Under a password field, select the button to set a new one.
2. Enter **Name to keep it under** and **New password**, then **Save password**.
3. The field now refers to it. Save the form and apply.

Nothing can read a password back. To replace one, save it under a new name and apply.

### Without the pages

In the config file a password is a reference: `${file:/path}` for a file or `${env:NAME}` for a variable
of the service. A file has to belong to the user `heptgon` with mode 0600:

```
sudo install -d -o root -g heptgon -m 0750 /etc/heptgon/secrets
sudo install -o heptgon -g heptgon -m 0600 broker-password /etc/heptgon/secrets/broker-password
```

Then write `password: ${file:/etc/heptgon/secrets/broker-password}`. A new reference has to be added
to the file on the gateway by an administrator; the pages accept only those that are there already and
those they stored. After you change the content of a password file, run
`sudo systemctl restart heptgond`.

## Work on the values

Add these to a point in the form or on **Config**.

### Quality and its reason

- `comm_failure`: no link to the device.
- `timeout`: the device did not answer in time.
- `type_mismatch`: the value does not fit the `type`, or it is larger than 256 KiB.
- `source_reported`: the device itself says the value is missing or wrong.
- `non_finite`: the result is no number, for example after a division by zero.
- `stale`: nothing new from the source for `stale_after_s`. The point is **Uncertain**.
- `config_error`: the point does not suit the device. Check its address.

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

### Signal scripts

When an expression is not enough, a point can be computed by a short script that you write. It is a
function: named inputs go in, one value comes out. It cannot read files, use the network or change
anything on a device.

An administrator turns scripts on in the config file, with `node.allow_scripts: true`. The web page
cannot turn them on.

```yaml
node:
  allow_scripts: true               # only in the config file

connections:
  - id: line1
    points:
      - path: energy_kwh
        type: float64
        script:
          inputs: { power: power_kw, run: meter:running }
          code: |
            fn kwh(kw, seconds) { kw * seconds / 3600 }
            state total = 0;
            if run > 0 { total = total + kwh(power, dt); }
            total
```

In the web page, open the connection, and in the points table use **Script** on the row of the
point. Name each input and the point it reads, write the code, and give sample values. **Try the
script** runs it on those values without saving or reading anything. **Add an input**, **Remove the
script** and **Close the script** do what they say. Save the change like any other; the activity
list records it.

The language:

- `let x = a * 2;` names a value. `x = x + 1;` changes it.
- `state total = 0;` keeps a value from one run to the next. It starts again when the gateway
  restarts or the connection is reloaded.
- `dt` is the number of seconds since the last run; it is 0 on the first run and after a bad input.
- `if a > 10 { 1 } else if a > 5 { 2 } else { 3 }`.
- `fn scale(v, k) { v * k }` is your own function. It can call the functions above it, not itself.
- `abs`, `round`, `floor`, `ceil`, `sqrt`, `exp`, `ln`, `min`, `max`, `pow`, the operators of
  `expression`, and comments after `//`.
- The last line is the value of the point.

There are no loops. A script has at most 4096 characters, 16 inputs and 10,000 operations for one
run. A bad input, a result that is not a number, or too many operations give a bad value, and the
states stay as they were. The script runs once every interval of the point.

### OEE and downtime

The gateway can count how well a machine produces from three or four of its signals. Each point
gives one number.

```yaml
- { path: shift/oee, type: float64,
    oee: { running: running, total: parts, good: parts_ok, reset: shift_no,
           ideal_cycle_s: 2.5, value: oee } }
- { path: shift/downtime_s, type: float64,
    oee: { running: running, total: parts, reset: shift_no, ideal_cycle_s: 2.5, value: down_s } }
```

| `value` | The point is |
|---|---|
| `availability` | running time divided by the whole time |
| `performance` | all parts times `ideal_cycle_s`, divided by the running time |
| `quality` | good parts divided by all parts |
| `oee` | good parts times `ideal_cycle_s`, divided by the whole time |
| `run_s`, `down_s` | seconds running, seconds stopped |
| `stops` | how often the machine went from running to stopped |

- The ratios are between 0 and 1. A `performance` above 1 means that `ideal_cycle_s` is too long.
- `running` is true or not zero while the machine produces. `total` and `good` are counters of the
  machine; a counter that goes back to zero is followed. Without `good`, every part is good.
- `reset` is any signal; when it changes, for example to the next shift number, all counts start at
  zero. Planned breaks are not taken out: they count as stopped time.
- Time and parts while a signal is bad are not counted.
- The counts are kept in memory. They start again when the gateway restarts or the connection is
  reloaded.

### Limit alarms

For sources that have no alarms of their own (Modbus, S7 and others), the gateway can raise them from
the value of a numeric point:

```
- { path: temp, address: '40001', type: float64,
    alarm: { high: 80, low: 10, hysteresis: 2, severity: 700 } }
```

- The `high` alarm starts when the value is above `high` and ends when it is down to `high` minus
  `hysteresis`. `low` works the other way.
- Set `high`, `low` or both. `severity` is 1 to 1000, 500 by default.
- Only good values are checked, before the deadband.
- The alarm shows on the **Alarms** page and is published as an event, like an alarm of a source.
  In the point table, add the columns with **Columns**.
- After the config is loaded again, an alarm that still holds is reported again.

### Your own program (processors), experimental

For a calculation over several signals that the functions above cannot do. An administrator installs
the program in `/usr/lib/heptgon/plugins`, owned by root. It runs with the rights of the gateway
service, so install only what you trust. Then add this to the connection on **Config**:

```
processors:
  - id: health
    path: /usr/lib/heptgon/plugins/health.py
    settings: { threshold: '80' }
    interval_ms: 1000
    inputs: [temp, current, 'meter:power']
    outputs:
      - { path: health/score, type: float64 }
      - { path: health/alert, type: bool }
```

The program gets the last value of each input once every `interval_ms`. Its outputs are points like all
others. If it fails or is too slow, they are **Bad** and it is started again. An example in Python is
`examples/processors/health.py` in the source of Heptgon.

### Templates

For several equal machines, write the points once. Each connection names the `template` and fills in
its `params`:

```
templates:
  press:
    points:
      - { path: temperature, address: 'D{base}', type: int16, unit: degC }
      - { path: running, address: 'M{bit}', type: bool }
connections:
  - { id: press01, connector: slmp, asset: line1/press01, slmp: { host: 192.0.2.10, port: 5007 }, template: press, params: { base: '100', bit: '10' } }
  - { id: press02, connector: slmp, asset: line1/press02, slmp: { host: 192.0.2.11, port: 5007 }, template: press, params: { base: '200', bit: '20' } }
```

`{name}` is replaced in `path`, `address` and `description`. The form of such a connection changes its
`params`; the template itself is changed on **Config**.

## Outputs and topics

Several outputs can run at once. Each has its own queue, so one that is away does not hold up the
others.

The form has three steps: **Identity**, **Destination** and **Queue**, and shows the settings of the chosen
`type` only. Rarely changed settings are under **More settings**.

1. Open **Outputs** and select **Add an output**.
2. Give an `id` and choose the `type`. The types are explained below.
3. Fill in the address and the sign-in.
4. Choose `queue.overflow`: `drop_oldest` keeps the newest data, `drop_newest` keeps the oldest.
5. **Save to the draft**, **Check**, apply.
6. See on **Outputs** that it is connected and that no values wait.

TLS works the same everywhere: `ca_file` for a certificate authority of your own, `client_cert_file` and
`client_key_file` if the other side asks for a certificate.

### MQTT with JSON (mqtt-json)

```
- id: uns
  type: mqtt-json
  url: mqtts://broker.example:8883
  username: gateway01
  password: ${env:MQTT_PASSWORD}
  queue: { overflow: drop_oldest }
```

`mqtt://` is without TLS, `mqtts://` with it. More settings: `mqtt_version` (`'3.1.1'` or `'5'`), `qos`
(0 or 1), `retain`, `client_id`, `heartbeat_s` (30).

A password over `mqtt://` to another host is refused, because anyone on the way can read it. Use
`mqtts://`, or, if you accept the risk, set `allow_password_without_tls: true` in the entry. The same
applies to the `mqtt` and `sparkplug` connections and to `fleet` of the web UI. It publishes these topics:

```
enterprise/site/line/asset/data/point      value, retained
enterprise/site/line/asset/meta/point      unit and description
enterprise/site/line/asset/event/type      events and alarms
enterprise/site/_heptgon/gateway/status    state of the gateway
```

A value looks like this:

```
{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}
```

- Check `q` before you use `v`: a bad value is `null`, and `qr` gives the reason.
- `ts` is the time of the value, in UTC.
- `replay` is true for a value that waited in the queue. Such a message is not retained.
- The same message can arrive twice. Topic, `ep` and `seq` together tell copies apart.

### Sparkplug B (mqtt-sparkplug)

For SCADA systems that understand Sparkplug.

```
- id: scada
  type: mqtt-sparkplug
  url: mqtt://broker.example:1883
  group_id: plant
  primary_host_id: scada1
  queue: { overflow: drop_oldest }
```

- `group_id` is enterprise and site unless set, `edge_node_id` the `id` of the gateway. Each asset is a
  device, each point a metric.
- With `primary_host_id` nothing is sent until that host is online. Leave it out if you are not sure.
- A host may ask for a rebirth. Every other command is ignored.
- Alarms are not sent over Sparkplug.

### HTTPS (http-push)

Sends the JSON messages in POST requests, as a list of `topic` and `payload`.

```
- id: ingest
  type: http-push
  url: https://ingest.example.com/v1/uns
  password: ${env:INGEST_TOKEN}
  queue: { overflow: drop_oldest }
```

- A `password` without `username` is sent as a bearer token, with `username` as basic sign-in.
- The other side answers with a 2xx code when it has stored the data. After 400, 413 or 422 the refused
  message is dropped; after anything else it is sent again.

### Kafka (kafka)

```
- id: stream
  type: kafka
  url: kafkas://broker.example:9093
  topic: heptgon
  sasl: scram-sha-512
  username: heptgon
  password: ${env:KAFKA_PASSWORD}
  queue: { overflow: drop_oldest }
```

- The topic has to exist. The user needs the rights `Write` and `Describe` on it.
- `sasl` is `plain`, `scram-sha-256` or `scram-sha-512`. `kafka://` is without TLS and sign-in.
- The key of a record is the MQTT topic, the value the JSON message.
- Tested with Apache Kafka without TLS only.

### InfluxDB (influxdb)

```
- id: influx
  type: influxdb
  url: https://influx.example:8086/api/v2/write?org=plant&bucket=uns
  password: ${env:INFLUX_TOKEN}
  queue: { overflow: drop_oldest }
```

The measurement is `heptgon` with the tags `asset` and `point`. Numbers are in the field `value`, others
in `value_bool` or `value_text`. Tested with InfluxDB 2.7.

The web form asks for the **InfluxDB version** and the **Sign-in**, and writes the URL for you:

```
1.x   https://HOST:8086/write?db=DATABASE                  user name and password
2.x   https://HOST:8086/api/v2/write?org=ORG&bucket=BUCKET API token
3.x   https://HOST:8181/api/v2/write?bucket=DATABASE       API token
```

With a token, leave `username` out: `password` holds the token. Only 2.7 is tested.

### PostgreSQL and TimescaleDB (postgresql)

1. Create the table and a user that may only insert:

```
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
```

2. Add the output:

```
- id: db
  type: postgresql
  url: postgresql://db.example:5432/plant
  username: heptgon
  password: ${env:DB_PASSWORD}
  table: heptgon_samples
  queue: { overflow: drop_oldest }
```

TLS is required; `?sslmode=disable` at the end of the `url` turns it off. TimescaleDB was not tested.

### SQL Server and Azure SQL (mssql)

SQL Server 2016 or later, at database compatibility level 130 or higher.

1. Create the table, the index and a login that may only insert:

```
create table dbo.heptgon_samples (
  time       datetimeoffset(3) not null,
  asset      nvarchar(255)     not null,
  point      nvarchar(255)     not null,
  value      float,
  value_bool bit,
  value_text nvarchar(max),
  quality    nvarchar(16)      not null,
  seq        bigint            not null,
  epoch      nvarchar(32)      not null
);
create unique index heptgon_samples_once on dbo.heptgon_samples (asset, point, time, epoch, seq)
  with (ignore_dup_key = on);
grant insert on dbo.heptgon_samples to heptgon;
```

The index with `ignore_dup_key` is needed: without it a sample that is sent again is rejected.

2. Add the output:

```
- id: sqlserver
  type: mssql
  url: mssql://db.example:1433/plant
  username: heptgon
  password: ${env:DB_PASSWORD}
  table: dbo.heptgon_samples
  queue: { overflow: drop_oldest }
```

TLS is required. Name the certificate authority of the server with `ca_file`; it is trusted in
addition to those of the system. `?sslmode=disable` at the end of the `url` turns TLS off, and the
password can then be read on the network. A client certificate and Windows sign-in are not
supported. Tested with SQL Server 2022. Azure SQL was not tested.

### CSV and Parquet files, and S3 (file)

```
- id: hist
  type: file
  url: file:///var/lib/heptgon/export
  format: parquet
  rotate_s: 3600
  queue: { overflow: drop_oldest }

- id: lake
  type: file
  url: s3://plant-data/line1
  region: eu-central-1
  username: AKIAEXAMPLE
  password: ${env:S3_SECRET}
  queue: { overflow: drop_oldest }
```

| Key | Meaning |
|---|---|
| `url` | `file:///folder`, or `s3://bucket` with an optional folder |
| `format` | `csv` (default) or `parquet` |
| `rotate_s` | A file is finished this long after its first sample: 10 to 86400 seconds, default 300 |
| `region` | Required with `s3://` |
| `s3_endpoint` | Another server with the S3 API, like `https://minio.plant:9000` |
| `username`, `password` | With `s3://`: the access key id and the secret key. The key needs only `s3:PutObject` |

The columns are `time`, `asset`, `point`, `value`, `value_bool`, `value_text`, `quality`, `seq` and
`epoch`. A file also ends at 32 MiB of collected samples. Its name starts with the id of the output
and the time it was finished.

A sample is acknowledged once it is synced to the spool, in `spool/ID` under the state folder
(`/var/lib/heptgon`). While a file cannot be stored, the output counts as disconnected, the file is
kept and tried again, and new samples wait in the queue. Files in the spool stay there if you remove
the output.

- A sample can be in two files after a failure. Remove duplicates by `asset`, `point`, `time`,
  `epoch` and `seq`.
- In CSV, a text value that starts with `=`, `+`, `-` or `@` gets a `'` in front, so that a
  spreadsheet does not run it as a formula. Parquet keeps the text as it is.
- The service may write only to `/var/lib/heptgon`, which only the user `heptgon` and root can
  read. For another folder add `ReadWritePaths=` with `sudo systemctl edit heptgond`, and give the
  user `heptgon` the right to write there.
- `s3_endpoint` with `http://` sends the data without TLS.
- S3 was tested with `versitygw`, a server with the same API. AWS itself was not tested.
### RabbitMQ and other AMQP 0-9-1 brokers (amqp)

1. Create the user, and bind a queue to the exchange. Messages that no queue is bound for are
   dropped by the broker.
2. Add the output:

```
- id: rabbit
  type: amqp
  url: amqps://rabbit.example:5671/plant
  username: heptgon
  password: ${env:AMQP_PASSWORD}
  exchange: amq.topic
  queue: { overflow: drop_oldest }
```

- The messages are those of JSON UNS. The routing key is the topic with `.` instead of `/`, so
  bind for example `enterprise.site.#`.
- The exchange has to exist. It is `amq.topic` when `exchange` is not set. The path of the `url` is
  the virtual host.
- A message is acknowledged once the broker confirmed it, so it can arrive twice after a failure.
- With `amqp://` there is no TLS, and no user name and password: the broker uses `guest`, which
  RabbitMQ accepts only from the same computer. Name a private certificate authority with `ca_file`.
- A client certificate is not supported. AMQP 1.0 is a different protocol and is not supported.
- Tested with RabbitMQ 4.

### OPC UA server (opcua-server)

For a SCADA or MES system that reads over OPC UA. The gateway is the server; the other system
connects to it and reads. Nothing can be written.

1. Make a certificate for the server. It has to name the application URI, which is
   `urn:heptgon:` followed by the node id:

```
openssl req -x509 -newkey rsa:2048 -nodes -days 825 -subj /CN=heptgon \
  -addext "subjectAltName=URI:urn:heptgon:edge-01,IP:192.0.2.10" \
  -keyout opcua.key -out opcua.pem
sudo install -m 0640 -g heptgon opcua.pem opcua.key /etc/heptgon/certs/
```

2. Add the output, with the address of the gateway on the network of that system:

```
- id: ua
  type: opcua-server
  url: opc.tcp://192.0.2.10:4840
  username: scada
  password: ${env:OPCUA_PASSWORD}
  server_cert_file: /etc/heptgon/certs/opcua.pem
  server_key_file: /etc/heptgon/certs/opcua.key
  queue: { overflow: drop_oldest }
```

3. Open the port in the firewall for that system only.
4. In the client, choose `Basic256Sha256`, sign and encrypt, and the user name and password. Trust
   the certificate of the gateway.

- The points are under `Objects`, in folders that follow the topic:
  `enterprise/site/line/asset/point`.
- Any client with the password can read all points. The gateway does not check which certificate
  the client shows.
- A point appears after its first value. After a restart the server is empty until values arrive.
- Only the present value is served: no history and no alarms.
- Tested with the client of the `async-opcua` library only.

### AWS IoT Core

1. Create a thing with a certificate in AWS. Its policy has to allow `iot:Connect` for the client id, and
   `iot:Publish` and `iot:RetainPublish` for your topics.
2. Copy the certificate and the key to the gateway, readable by the group `heptgon`.
3. Add the output. `retain` has to be off: AWS takes one retained message a second for each topic.

```
- id: aws
  type: mqtt-json
  url: mqtts://PREFIX-ats.iot.REGION.amazonaws.com:8883
  client_id: THING_NAME
  retain: false
  client_cert_file: /etc/heptgon/aws/client.pem
  client_key_file: /etc/heptgon/aws/client.key
  queue: { overflow: drop_oldest }
```

Recovery after a long loss of the network was not confirmed with AWS.

### Azure

Not tested. For the MQTT broker of Event Grid use `mqtt-json` with `mqtt_version: '5'`, the client name as
`username` and a client certificate. For Event Hubs use `kafka` with `sasl: plain`, the user
`$ConnectionString` and the connection string as password. IoT Hub does not work: it takes only
topics of its own.

### The queue

```
queue:
  overflow: drop_oldest
  max_bytes: 2GiB
  max_age_s: 86400
  fsync: interval
  inflight: 32
  replay_max_msgs_per_s: 10000
```

- `max_bytes` (256 MiB) and `max_age_s` (86400, one day): what is over a limit is dropped and counted.
- `fsync`: `interval` can lose about one second at a power cut, `always` nothing, but it is slow and wears
  flash storage. `never` leaves it to the system.
- `inflight`: messages on the way at once. Raise it to 256 if the queue grows while the broker is well.
- `replay_max_msgs_per_s`: speed of sending stored values. Keep it well above the number of values a
  second.

### UNS catalogue

The catalogue lists what the gateway publishes: each topic, its type and its unit. It is made from the
config file. It has no device address and no password. Give it to the people who build on the data.

On the Outputs page, open **UNS catalogue**, then **Download the catalogue as CSV** or
**Download the catalogue as AsyncAPI**. Without the pages:

```
heptgonctl catalogue /etc/heptgon/heptgon.yaml > catalogue.csv
heptgonctl catalogue /etc/heptgon/heptgon.yaml --format asyncapi > asyncapi.json
```

## Check, apply, go back

### Change the whole config

1. Open **Config**.
2. Edit the text. Indent with spaces.
3. Select **Check**. It shows what would be added, removed or restarted. Nothing changes yet.
4. Optionally write a **Note for this version (optional)**.
5. Select the apply button. If the gateway cannot load the new config, the old file is put back.

If the file changed meanwhile, select **Open the new file** and copy your changes over.

### What a config looks like

```
node:
  id: edge-01
  enterprise: acme
  site: plant1
  hierarchy: [line, asset]
sinks:
  - id: uns
    type: mqtt-json
    url: mqtt://192.0.2.20:1883
    queue: { overflow: drop_oldest }
connections:
  - id: press01
    connector: s7
    asset: line1/press01
    interval_ms: 1000
    s7: { host: 192.0.2.10 }
    points:
      - { path: spindle/speed, address: DB10.DBD0, type: float32, unit: rpm }
```

`node` names the gateway, `sinks` are the outputs, `connections` the sources. A wrong or unknown key is an
error, and **Check** gives its line.

A draft is only in the browser: it is gone when you close or reload the page. A form that changes an entry
removes the comments inside it.

### Go back to an earlier version

1. Open **Versions**. The last 50 are kept.
2. Compare a version with the current file.
3. Select **Use this version**, then check and apply it.

### Change enterprise, site or hierarchy

1. Edit the `node:` block on **Config** and apply. A new hierarchy also needs new `asset` paths.
2. An administrator runs `sudo systemctl restart heptgond`.

Every topic moves. Old retained messages stay on the broker.

A change of `node.id` or `node.api` is not possible from the pages: edit
`/etc/heptgon/managed/heptgon.yaml` as root, then restart.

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

### How long it takes to catch up

Divide the waiting values by the sending speed minus the new values a second. After 4 hours at 500
values a second, 7.2 million wait; at 10,000 a second that takes about 13 minutes. New values wait
behind the old ones.

### When the disk is full

New values are lost and counted, the gateway goes on sending what it has. Free some space or lower
`max_bytes`. Leave as much space free as the queue may use.

## Clock

Times come from the gateway unless the source sends its own. Keep the gateway and the PLCs on the
same time server (NTP). To be warned when the gateway differs, add:

```
node:
  time: { ntp_server: 192.168.1.1 }
```

Heptgon warns. It never sets a clock.

## Watch the gateway from outside

The gateway gives its numbers in the format of Prometheus, on the gateway only:

```
sudo sh -c 'curl -s -H "Authorization: Bearer $(cat /var/lib/heptgon/api-token)" http://127.0.0.1:8080/metrics'
```

Set an alarm on these:

- `heptgon_sink_connected` is 0 for 5 minutes: the broker is away.
- `heptgon_queue_oldest_age_seconds` rises: data does not get out.
- `heptgon_queue_dropped_total` rises: data was lost.
- `heptgon_connection_state` with `state="online"` is 0: a device is away.
- `heptgon_clock_steps_total` rises: the clock jumped.

The service restarts itself when it hangs for a minute. The queue is kept.

### Notifications by webhook and e-mail

The gateway can tell another system (a webhook of Teams, Slack or n8n, for example) about problems:

```
node:
  notify:
    url: https://hooks.example/heptgon
    token: ${env:HOOK_TOKEN}   # optional, sent as a bearer token
    after_s: 60
```

It is sent once when a problem starts (`raised`) and once when it ends (`cleared`): a connection or
output down for longer than `after_s` seconds, a queue more than 80% full, and a certificate that
expires soon. The body is JSON with `node`, `kind`, `target`, `state`, `message` and `ts`. A send that
fails is tried again. A `token` needs `https`, or a webhook on the gateway itself. After a restart of
the gateway, problems that are still there are reported again.

It can also be sent by e-mail, alone or with the webhook:

```
node:
  notify:
    email:
      url: smtp://mail.example:587    # STARTTLS; smtps://...:465 for TLS from the start
      username: gateway
      password: ${env:MAIL_PASSWORD}
      from: gateway@example.com
      to: [ops@example.com]
```

The connection is always encrypted, unless the mail server is on the gateway itself. The only login is
`AUTH PLAIN`; a server that asks for OAuth2 does not work. It has not been tried with a real mail server.

### Data quality report

For a record of data quality, at a handover for example:

```
sudo heptgonctl quality -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token > quality.csv
```

One line for each point since the gateway started: the number of readings, the good percentage, how
many were uncertain and bad, how often it went stale, and how often it turned bad. The counts start
again at zero when the gateway restarts.

### Certificates that expire soon

From 30 days before the end, the gateway writes a warning to its log once a day for each certificate
that the config names: the CA and client certificates of outputs and connections, the OPC UA client
certificate, and the certificate of the OPC UA server. The metric is
`heptgon_certificate_expiry_timestamp_seconds`, and the alert rule `HeptgonCertificateExpiring` is in
the alerts file. The certificate of the Heptgon web pages is not in this metric: `heptgon-ui` writes
its own warning to its log (see "Check the certificate").

### Charts with Prometheus and Grafana

Heptgon does not install them. The packages bring an alert file, a dashboard and a scrape example in
`/usr/share/doc/heptgon/monitoring/`. Prometheus has to run on the gateway itself.

1. Make a token that reads the numbers and nothing else. Do not give Prometheus the API key.

```
openssl rand -hex 32 | sudo tee /etc/heptgon/metrics-token >/dev/null
sudo chown root:heptgon /etc/heptgon/metrics-token
sudo chmod 0640 /etc/heptgon/metrics-token
```

2. Add it to the config of the gateway, then `sudo systemctl restart heptgond`.

```
node:
  api:
    metrics_token_file: /etc/heptgon/metrics-token
```

3. Give Prometheus a copy that only it can read, as `/etc/prometheus/heptgon-metrics-token`.
4. Add this job to the config of Prometheus, copy `heptgon-alerts.yml` beside it and name it under
   `rule_files`. Restart Prometheus.

```
scrape_configs:
  - job_name: heptgon
    static_configs:
      - targets: ["127.0.0.1:8080"]
    authorization:
      credentials_file: /etc/prometheus/heptgon-metrics-token
```

5. In Grafana add Prometheus as a data source, then import `heptgon-dashboard.json` and choose that
   source.
6. In Prometheus, the target `heptgon` has to be `UP`. The alerts are shown there; sending them out
   needs Alertmanager, which is not part of these files.

To look from another computer, keep Grafana on `127.0.0.1` and use a tunnel:

```
ssh -L 3000:127.0.0.1:3000 user@gateway
```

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

Other settings are `ca_file` and `topic_roots`, a list such as `['acme/plant1']`. The broker user only
needs to read `enterprise/site/_heptgon/#`. A gateway that sends Sparkplug only is not shown.

### Many machines

Run one gateway for each area or line, each with its own `node.id`. If one fails, only its area is
missing. Two gateways must not publish the same asset, except as a standby.

### One change for many gateways

`deploy/fleet/apply.sh` writes the config of several gateways over SSH. Put what all have in one file
and what one has in its own:

```
fleet/shared.yaml
fleet/gateways/line-a.yaml
fleet/gateways/line-b.yaml
fleet/inventory
```

`inventory` has one line `NAME SSH-TARGET` for each gateway. The first command checks every config and
says what would change; the second writes and reloads them one after the other, and stops at the first
that fails.

```
./deploy/fleet/apply.sh fleet
./deploy/fleet/apply.sh --yes fleet
```

- The SSH user needs `sudo` without a password. That is full control of the gateway: keep that key as
  you keep a root password.
- Secrets have to be on each gateway already, named as `${env:…}` or `${file:…}`.
- It refuses a gateway whose config the web pages manage, and a change of `node`, which needs a
  restart.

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

- It needs an `mqtt-json` output, and its broker user has to be able to read the status of the first one.
- What waited in the queue of the first gateway is sent when that gateway runs again.
- When the first gateway is back, the standby stops reading by itself.
- On the first gateway, set `retained_refresh: false` on its `mqtt-json` output. Otherwise, after a
  lost network, it can replace newer retained values of the standby until it reads them again.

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

### What an agent can do

- **Read**: status, connections, outputs, last values, events, a summary of the config, a test reading and
  browsing. A test is a second session to the device.
- **Read and propose**: also check a change and propose it.
- It can never apply, see or set a password, make a user or write to a device.
- One token may send 60 requests a minute and have 20 open proposals.

Text from a device can try to steer an agent. Read each proposal as if a stranger wrote it.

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

### Sign in with a directory (LDAP, Active Directory)

1. Make two groups in the directory, one for each role.
2. Add this to `/etc/heptgon-ui/heptgon-ui.yaml` with your names, then restart `heptgon-ui`.

```
sso:
  ldap:
    url: ldaps://dc.plant.example
    ca_file: /etc/heptgon-ui/ldap-ca.pem
    user_dn: '{user}@plant.example'
    search_base: 'dc=plant,dc=example'
    user_filter: '(userPrincipalName={user}@plant.example)'   # the same attribute as the bind
    engineers: ['cn=heptgon-engineers,ou=groups,dc=plant,dc=example']
    viewers: ['cn=heptgon-viewers,ou=groups,dc=plant,dc=example']
```

3. Sign in with a member of a group. Who is in neither group cannot sign in.

For OpenLDAP, `user_dn` is for example `uid={user},ou=people,dc=example` and `user_filter`
`(uid={user})`. Groups inside groups are not followed. Keep one local **Engineer** for the time when the
directory is away. Tested with OpenLDAP, not with Active Directory.

### Sign in with SSO (OpenID Connect)

1. At the provider, register a web application with the address in `redirect_url` below.
2. Let the provider put the groups of a person into the ID token, as `groups`. For another name set
   `role_claim`.
3. Save the client secret in a file that only the user `heptgon-ui` can read.
4. Add this, then restart `heptgon-ui`.

```
sso:
  oidc:
    issuer: https://id.plant.example/realms/plant
    client_id: heptgon
    client_secret_file: /etc/heptgon-ui/oidc-secret
    redirect_url: https://gateway.example:8443/api/oidc/callback
    engineers: [heptgon-engineers]
    viewers: [heptgon-viewers]
```

Tested with Dex. Entra ID, Keycloak and others were not tested.

A role from a directory or SSO holds until the session ends. To stop somebody at once, restart
`heptgon-ui`.

## Keep it secure

1. Put the machines in a network of their own, and let only the gateway reach them.
2. Use `mqtts://` and give each gateway its own broker user that may publish only its own topics.
3. Open port 8443 only for the people who need it. Give the role **Viewer** unless somebody has to change
   things: an **Engineer** can send data and stored passwords to another address.
4. Do not add anybody to the group `heptgon` on the gateway.
5. Protect backups like the gateway. Neither the queue nor the stored passwords are encrypted on disk.
6. Install new versions soon, and look at **Activity** now and then for sign-ins you do not know.

Who signed in and who changed what is also in the log:

```
journalctl -u heptgon-ui | grep audit
```

Found a weakness? Report it in private on GitHub, under "Security" of the Heptgon project, not in a public
issue.

## Backup, upgrade, remove

### Backup and restore

```
sudo heptgonctl backup --out /root/heptgon-backup.tar
```

It holds the config, certificates, settings, users and versions. It does not hold the queue or the
passwords stored from the pages, which are in `/var/lib/heptgon/secrets`: note those elsewhere. The file
is not encrypted and holds keys. Keep it as safe as the gateway.

To restore, install the same version first, then:

```
sudo systemctl stop heptgon-ui heptgond
sudo tar -C / -xpf /root/heptgon-backup.tar
heptgonctl validate /etc/heptgon/heptgon.yaml
sudo systemctl start heptgond heptgon-ui
```

### Upgrade

1. Make a backup.
2. Install both packages of the same version in one command.
3. Restart the gateway service.

```
sudo apt install ./heptgon_<version>_amd64.deb ./heptgon-ui_<version>_amd64.deb
sudo systemctl restart heptgond
```

Use `dnf install` with both `.rpm` files on Fedora and similar. Values are not read between the two
commands. What waits in the queue stays.

### Your own apt or dnf repository

With a repository, a gateway installs and upgrades Heptgon with `apt` or `dnf`, and checks the
signature by itself. It is optional: without one, download the files of a release and install them.
Heptgon hosts no package repository. `deploy/repo/build-repo.sh` turns the packages of a release into
a signed repository for your own web server.

Whoever has the secret key can give every gateway that uses the repository any package. Protect it
with a strong passphrase, keep a backup offline, never send it to anyone and never commit it.

#### 1. Make the signing key (once)

On Linux, install `gnupg`. On macOS, the passphrase window needs `pinentry-mac`; without it the key
generation can end with `agent_genkey failed: Timeout`.

```
brew install gnupg pinentry-mac
mkdir -p -m 700 ~/.gnupg
echo "pinentry-program $(brew --prefix)/bin/pinentry-mac" >> ~/.gnupg/gpg-agent.conf
gpgconf --kill gpg-agent
```

Make the key. The name and the address are published with the public key.

```
gpg --quick-generate-key "Heptgon packages <you@example.com>" rsa4096 sign 2y
gpg --list-secret-keys --keyid-format long
```

The 40 characters under `sec` are the fingerprint, `KEY_ID` below.

Back up the key and the revocation certificate in `~/.gnupg/openpgp-revocs.d/` to offline media, then
remove `heptgon-key-backup.asc` from the computer.

```
gpg --armor --export-secret-keys KEY_ID > heptgon-key-backup.asc
```

#### 2. Get the packages

```
mkdir -p ~/heptgon-repo/packages && cd ~/heptgon-repo
gh release download vX.Y.Z --repo GONSTERS/gonsters-heptgon --dir packages -p '*.deb' -p '*.rpm' -p SHA256SUMS
(cd packages && sha256sum -c SHA256SUMS --ignore-missing)
```

Every line must end with `OK`. On macOS use `shasum -a 256` in place of `sha256sum`.

#### 3. Build the repository

On Debian or Ubuntu, with `apt-utils`, `createrepo-c`, `rpm` and `gnupg` installed and the key in your
keyring, from a copy of this project:

```
./deploy/repo/build-repo.sh ~/heptgon-repo/packages ~/heptgon-repo/repo KEY_ID
```

On another system, use a Debian container. Export the key for it (still protected by the passphrase):

```
gpg --armor --export-secret-keys KEY_ID > ~/heptgon-repo/secret.asc
docker run --rm -it -v "$PWD/deploy/repo:/s:ro" -v ~/heptgon-repo:/w debian:bookworm-slim bash
```

Run `docker run` from the folder of the project. In the container:

```
apt-get update && apt-get install -y --no-install-recommends apt-utils createrepo-c rpm gnupg pinentry-curses
export GPG_TTY=$(tty)
gpg --import /w/secret.asc
sh /s/build-repo.sh /w/packages /w/repo KEY_ID
exit
```

Then remove the export: `rm ~/heptgon-repo/secret.asc`.

The result ends with `repository written to`. The output folder must not exist before.

#### 4. Publish it

`repo` is a tree of static files: copy it to any web server with HTTPS. With GitHub Pages of a
repository of your own (the files become public):

```
cd ~/heptgon-repo/repo && touch .nojekyll
git init -b gh-pages && git add -A && git commit -m "apt and dnf repository"
git remote add origin https://github.com/OWNER/REPOSITORY.git
git push -f origin gh-pages
```

Then, on GitHub: "Settings, Pages, Deploy from a branch", branch `gh-pages`, folder `/`.

Publish the fingerprint of the key in a second place, not only in the repository.

#### 5. Use it on a gateway

Replace `https://packages.example` with your address. Compare the fingerprint first.

Debian, Ubuntu:

```
sudo curl -fsSo /usr/share/keyrings/heptgon.asc https://packages.example/heptgon.asc
gpg --show-keys /usr/share/keyrings/heptgon.asc
printf 'Types: deb\nURIs: https://packages.example/apt\nSuites: stable\nComponents: main\nSigned-By: /usr/share/keyrings/heptgon.asc\n' |
  sudo tee /etc/apt/sources.list.d/heptgon.sources
sudo apt update && sudo apt install heptgon heptgon-ui
```

Fedora and relatives, file `/etc/yum.repos.d/heptgon.repo`:

```
[heptgon]
name=Heptgon
baseurl=https://packages.example/rpm/$basearch
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=https://packages.example/heptgon.asc
```

Then `sudo dnf install heptgon heptgon-ui`.

#### For each new release

Do steps 2 to 4 again with new `packages` and `repo` folders. Gateways then upgrade with
`sudo apt update && sudo apt upgrade`, or `sudo dnf upgrade`.

### Be told about new versions

Add this to `/etc/heptgon-ui/heptgon-ui.yaml` and restart `heptgon-ui`. **About** then asks GitHub at most
every six hours. Nothing is installed by itself.

```
update:
  check: true
```

### Remove

```
sudo apt remove heptgon-ui
```

The gateway service goes on. Settings, users and certificate stay.

To remove everything, also run `sudo apt purge heptgon-ui heptgon`, then delete `/etc/heptgon`,
`/etc/heptgon-ui`, `/var/lib/heptgon` and `/var/lib/heptgon-ui`. This also deletes values that were not
sent yet.

### Licences of the components

Heptgon is under Apache-2.0. The licence and copyright texts of the components inside the programs are
in `THIRD-PARTY-LICENSES`, next to `LICENSE` and `NOTICE`: in `/usr/share/doc/heptgon/` and
`/usr/share/doc/heptgon-ui/` of the packages and images, and in the tarball. The minimal Debian image
leaves documentation out when it installs a package; read the file from the package then, with
`dpkg-deb`.

## When something is wrong

### A connection has no link

1. Read the message on **Overview** or on the connection.
2. Check power and cable, then `ping` the device from the gateway.
3. Check `host`, `port`, and for S7 `rack` and `slot`, for Modbus `unit_id`.
4. Check that no firewall blocks and the device has a free session.
5. Read once on the gateway:

```
sudo heptgonctl test-read press01 -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token
```

The code says where to look:

- `connect_failed`: address, port, firewall, or the device takes no further client.
- `timeout`: slow network or device. Raise `timeout_ms`.
- `protocol`: a setting such as `unit_id`, `rack`, `slot`, or the wrong port.
- `auth`: user, password or certificate.
- `config`: a setting does not suit the device.

### A point is bad or wrong

1. Select the point and read its reason.
2. Check the address and `type` against the manual of the device.
3. Number far too large or odd: check `byte_order`, `word_order` or `address_base` (Modbus).
4. All S7 points bad: PUT/GET is off, or the data block has "Optimized block access".
5. A value that never changes: `deadband` is too wide.

### Nothing arrives at the broker

1. Open **Outputs**: is it connected, do values wait, what is the last error?
2. Check `url`, user, password, certificate and the rights of the user on the broker.
3. Sparkplug with a primary host: the host has to be online.
4. The log says `no acknowledgement from the broker within 30 s`: the broker drops messages over a
   limit. For AWS IoT Core set `retain` to off ([aws.md](aws.md)).

Look at everything the gateway sends with any MQTT client: subscribe to `enterprise/#`, with your own
name, or to `spBv1.0/#`.

### The gateway does not start

```
journalctl -u heptgond -n 50
sudo heptgonctl validate /etc/heptgon/heptgon.yaml
```

- A key is named: correct it in the config file.
- "secret ... not set" or "must not be readable by group or others": the variable is missing, or the
  password file needs mode 0600 and the owner `heptgon`.
- "Address already in use": another program has the port in `node.api.bind`.
- "Permission denied": the user `heptgon` cannot read the config or a certificate.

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
sudo heptgonctl support-bundle -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token
```

The file holds status, config and log, with device addresses and names but no passwords. Read it before
you send it.

## Commands

Commands that ask the running gateway need the config and its key file. Add both options to each:

```
sudo heptgonctl status -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token
```

```
heptgonctl status                 state of the gateway
heptgonctl connections [ID]       connections and their counters
heptgonctl sinks [ID]             outputs and queues
heptgonctl test-read ID [POINT]   one read, nothing is published
heptgonctl browse ID              variables of an OPC UA server, tags of eip and ads
heptgonctl reload                 read the config file again
heptgonctl config                 the config that runs, without passwords
heptgonctl support-bundle         one file for support
```

These work without a running gateway:

```
heptgonctl validate FILE          check a config file
heptgonctl import --csv FILE      make points from a CSV file
heptgonctl backup --out FILE      save config and settings
heptgonctl schema                 all settings, for an editor
heptgon-ui user add|list|remove   users of the pages
heptgon-ui cert create            a new certificate
heptgon-ui setup [--undo]         let the pages change the config, or stop it
heptgon-ui health                 does the web service answer?
```

`--json` gives the answer for a script. `status` ends with 0 if all is well, 3 if something is wrong and
1 if the gateway does not answer.
