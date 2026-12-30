# Web UI

`heptgon-ui` shows in a browser what a Heptgon gateway is doing: connections, last values, outputs and events. It is optional and
separate: its own package, service and user. If it stops or crashes, `heptgond` goes on reading and publishing.

An Engineer can also [change the configuration](#change-the-config-from-the-browser) there, over TLS, after you run `heptgon-ui setup`.
See [what it cannot do](#what-it-cannot-do).

AI agents can read the gateway and propose changes over MCP, off by default: [mcp.md](mcp.md).

## Install

You need a running `heptgond` ([packaging.md](packaging.md)) and the package `heptgon-ui` of the same version. If the gateway has no
config yet, install both packages and follow [First run](#first-run-on-an-empty-install) instead.

```
sudo apt install ./heptgon-ui_<version>_amd64.deb        # or: sudo dnf install ./heptgon-ui-<version>.x86_64.rpm
```

This starts nothing and does not touch `heptgond`. Then, in this order:

**1. Settings.** The example works without a change: only this machine can open the UI.

```
sudo install -o root -g heptgon-ui -m 0640 /etc/heptgon-ui/heptgon-ui.yaml.example /etc/heptgon-ui/heptgon-ui.yaml
```

If `node.api.bind` in `heptgon.yaml` is not `127.0.0.1:8080`, set `api` to the same address. A wrong `api` gives the API token of `heptgond` to
whatever program listens there.

**2. First user.** There is no default account. The command asks for a password of at least 12 characters. Run it with `sudo` from your
own shell, as shown, not from a shell of the user `heptgon-ui`.

```
sudo heptgon-ui user add admin --role engineer
```

**3. Restart `heptgond` once.** Only then does it give the UI a copy of its API token. Reading stops for a moment, so choose the time.

```
sudo systemctl restart heptgond
```

**4. Start the UI.**

```
sudo systemctl enable --now heptgon-ui
```

Open <http://localhost:8443> on this machine. From your own computer you can use an SSH tunnel, without any other change:
`ssh -L 8443:127.0.0.1:8443 <gateway>`, then open <http://localhost:8443>.

If other people have accounts on the gateway or on your computer, set `tls` also for `localhost`
([certificate](#reach-it-from-another-machine), with `--host localhost`), and open `https://localhost:8443`. Without it, the browser gives
the session cookie also to another program on `localhost` whose page you open, on any port.

## First run on an empty install

With no `/etc/heptgon/heptgon.yaml`, an Engineer writes the first config in the browser. Install the packages `heptgon` and `heptgon-ui`,
then do these steps in a terminal:

1. **Settings**, as in step 1 of [Install](#install).
2. **TLS**, also on `localhost`, because the config can be read and written only over TLS. Add these lines to
   `/etc/heptgon-ui/heptgon-ui.yaml`:

   ```yaml
   tls:
     cert: /var/lib/heptgon-ui/tls/cert.pem
     key: /var/lib/heptgon-ui/tls/key.pem
   ```

   Then run `sudo heptgon-ui cert create --host localhost`. To use the UI from another machine, follow
   [Reach it from another machine](#reach-it-from-another-machine) instead.
3. **First user:** `sudo heptgon-ui user add admin --role engineer`
4. **Hand over and start:**

```
sudo heptgon-ui setup
sudo systemctl enable --now heptgon-first-run.path heptgon-ui
sudo systemctl restart heptgon-ui
```

The restart matters only if the UI was already running. Do not start `heptgond` yourself.

Then open <https://localhost:8443>, sign in and choose **Set up this gateway** on **Overview**. The page asks for:

- **This gateway:** `id`, `enterprise`, `site`, `hierarchy`.
- **Broker:** `url` and `mqtt_version`. No password or `${...}` reference can be given yet; add it on **Outputs** after the gateway runs.
- **First connection:** a simulator with three points, so that values flow before a machine is connected. Any other connector except SNMP,
  which needs a secret, can be chosen instead: the page then shows its settings and an empty points table. The address is not tried before
  the gateway runs, and no password can be given yet; add it afterwards on **Connections**. More machines are added there too.

**Start the gateway** writes `/etc/heptgon/managed/heptgon.yaml` once; an existing file is never replaced. `heptgon-first-run.path` sees
the file, runs `systemctl enable --now heptgond` and turns itself off. The page then opens the connection.

If `heptgond` does not answer after 30 seconds, the page says so and keeps waiting. Look with `sudo systemctl status heptgond` and
`journalctl -u heptgond`. Correct the file as root in `/etc/heptgon/managed/heptgon.yaml`, then run
`sudo systemctl enable --now heptgond`: the path unit does not start it a second time.

To give up before a file is written, run `sudo systemctl stop heptgon-ui`, `sudo heptgon-ui setup --undo` and
`sudo systemctl disable --now heptgon-first-run.path`.

Containers have no first run: the UI container does not see the config file.

## Change the config from the browser

Two things are needed. Without them the pages **Config** and **Versions** and the [forms](#forms) say why they cannot be used, or cannot save.

1. **TLS**, also when you open the UI on `localhost`: set `tls` ([certificate](#reach-it-from-another-machine), with
   `--host localhost`). Without it the config file can be neither read nor changed.
2. **The config file has to belong to the UI:**

```
sudo heptgon-ui setup
sudo systemctl try-restart heptgon-ui
```

The file moves to `/etc/heptgon/managed/heptgon.yaml`, owned by `heptgon-ui` and readable by the group `heptgon`, and a link stays at
`/etc/heptgon/heptgon.yaml`. `heptgond` and `heptgonctl` use it as before. `sudo heptgon-ui setup --undo` puts the file back with its
old owner and mode. Stop the UI first (`sudo systemctl stop heptgon-ui`). Both commands want settings that only root can write. Removing the package keeps the link and the file. Both commands can be run again after an interruption.

To edit by hand, edit `/etc/heptgon/managed/heptgon.yaml` as root. An editor that replaces the link with a plain file makes
`heptgond` read that one. `setup` again takes it over. Another path: `config_file` in the settings (the unit then needs
`ReadWritePaths=` for its `managed` directory).

In containers this is not set up. `compose.yaml` mounts `heptgon.yaml` only in the `heptgon` container, so the UI does not see it:
the **Config** page says that the config file does not exist, and `heptgon-ui` warns at its start that it cannot read it. Both are
expected there.

### Forms

An Engineer can change one connection or one output without writing YAML:

| To | Use |
|---|---|
| add a connection | **Connections**, **Add a connection** |
| change or remove one | the page of the connection, `Edit <id>` |
| add, change or remove an output | **Outputs**, **Add an output** or `Edit <id>` |

A form changes the draft, not the gateway. **Save to the draft** (or **Remove**) opens **Config**, where you check and apply the draft as
below. If you leave a form with input that is not in the draft, the page asks first. If the server ends your session meanwhile, the page
holds the input in memory and puts it back when you sign in again. It is lost if another user opens a form first, if anybody signs out, if you
reload or close the page, or if the entry has changed by then. A typed and unsaved password or map name is not held.

- A field is named like its key in [config.md](config.md), and its help is in English. The fields follow the `connector` that you choose;
  the settings block of the connector that you leave is taken out of the entry.
- A text with line breaks has a text box of several lines. A name typed under a map but not added stops **Save to the draft**.
- Saving a form without a change leaves the text as it is. A changed entry is written anew, and **comments inside it are lost**. Text
  outside it, comments above it too, stays byte for byte. **Remove** also takes the comments indented under the entry, up to a blank line. An anchor, alias or merge key inside a changed entry is written out as its
  values, so the entry no longer follows the shared block. The changed lines on **Config** show this before you apply.
- A form cannot edit a list that is written as `[...]`, or an entry without an id of its own. It refuses a change that would alter more
  than the entry, for example because another entry uses a YAML anchor of it. Edit these as text on **Config**.
- Forms do not change `node`, or the templates themselves. For a connection with a `template`, the form edits `template` and `params`.
  It only shows the points: those that run now, and those written in the entry.
- A `password` field holds a reference, not a password. What is typed there is masked unless it is a `${...}` reference. It takes a `${env:...}` or `${file:...}` reference that the
  file already has, or one of a password set [under the field](#passwords). Anything else is refused at check.

### Points table

The form of a connection has its points in a table, 200 rows on a page, with a filter by path and buttons to add, duplicate and delete a
row. **Enter** and **Shift+Enter** go down and up, as do the arrow keys; left and right go to the next cell when the caret is at the end
of the text.

To add many points, paste cells from a spreadsheet or CSV text **with a header row** into the box, or choose a CSV file (UTF-8, at most
1 MiB). Then **Add to the points** or **Replace the points**. The columns are those of `heptgonctl import`:
`path`, `address` and `type` (required), `unit`, `description`, `interval_ms`, `heartbeat_s`, `stale_after_s`, `bit`, `scale_factor`,
`scale_offset`, `deadband_abs`, `deadband_percent`, `range_min`, `range_max`. If the text cannot be read, the page says why, with the line where it
can, and nothing is added. The table accepts two points with the same path, and the check refuses them. The page warns about such
paths only after **Add to the points** or **Replace the points**, not after an edit in the table.

### Passwords

Under each field that takes a password, an Engineer can **Set a new password**: a name (`a-z`, `0-9`, `_`, `-`, at most 64) and the
password (1 to 4096 bytes, no line breaks). The gateway keeps it as a file in the secret store of `heptgond` (`/var/lib/heptgon/secrets`
in the packages), and the field gets the reference `${file:/var/lib/heptgon/secrets/<name>}`. Save the form and apply the draft as usual.

- The page lists the names, never a password. Nothing reads a password back, and nothing in the browser deletes one. To delete one, remove
  its file as root once no config and no saved version that you want names it.
- A temporary file that a crash left in the store is removed when `heptgond` starts.
- The store holds at most 256 names. A new name past that is refused; a name that is there can still be replaced.
- A password that is typed and not saved stops **Save to the draft** and tests, and leaving the form asks first.
- **Replacing a password changes no text**, after a question that names it. To have the new password used by Apply, save it under a new
  name instead. Every connection and output that uses the name keeps the old one until it is restarted. **Apply** restarts nothing if the text did not change, and neither does `systemctl reload heptgond`. Run
  `sudo systemctl restart heptgond` (reading stops for a moment), or change that entry and apply.
- The password crosses the network only over TLS. Your browser may offer to keep it; that is up to the browser.

### Try before saving

The form of a connection can use the device before anything is saved. It works on the draft with the form applied, and saves and
publishes nothing.

- **Read values** connects, reads the first 50 points once and disconnects. It shows value, quality and reason. A change of the form
  drops the result.
- **Browse** (OPC UA without `template` only) lists the variables of the server. Tick some and add them to the points table; the path is
  made from the name, and the data type is the one that the server declares for the node. For a node without a usable one (a structure, a
  matrix, a type of the server's own), choose it yourself. A node whose address is already in the table cannot be
  ticked. A new connection needs no point to be browsed. Browse stops at 2,000 nodes or 6 levels, so the list can be incomplete.
- **A test is a second session to the device.** A device that allows only one master (IEC 104, DNP3, some PLCs) may drop the running
  connection or refuse the test.
- A test of an `mqtt` connection proves only the sign-in: it does not subscribe, so the points read as bad or stale. It uses a client id
  of its own.
- One test at a time on the gateway, at most one a second. The connection's `timeout_ms` counts for at most 10 seconds in a test; a
  browse can take about a minute.
- A serial port that a running connection uses is refused. Another serial port that the draft names is opened.
- A password reference from the config file (not one of the store) is sent by a test only if the connector settings (`mqtt`, `opcua` or
  `snmp`) are the same as those of a connection in the file; MQTT topics may differ. After another change, apply first, or set a new
  password under the field.

### Check, apply, go back

On **Config**, an Engineer edits the whole file as text. **Check** asks `heptgond` whether it would load the text, shows which
connections and outputs would be added, removed or restarted, and the changed lines. Nothing changes. **Apply** saves the text as
typed (Windows line ends and comments stay) and has `heptgond` reload it. If that fails, the old file is put back (not if somebody edited the
file meanwhile or it cannot be written; the page then says so), the page gives the
reason, and if `heptgond` may need a restart, the command for it.

- A draft lives in the browser page only. It is gone when you close or reload the page.
- If the file changed after your draft started (by hand, or by another Engineer), nothing is overwritten. Open the new file; your
  draft stays below it to copy from. Only one apply runs at a time.
- **New references.** A draft may use the `${env:...}` and `${file:...}` references that the file on the gateway already has, and those
  of the [secret store](#passwords). Add any other one as root in `/etc/heptgon/managed/heptgon.yaml`, then
  `sudo systemctl reload heptgond`.
- `node.id`, `node.enterprise`, `node.site`, `node.hierarchy` and `node.api` need a hand edit and a restart.
- Removing a connection does not clear its retained messages on the broker.
- The limits are those of `heptgond`: at most 1 MiB, and see [config.md](config.md#secrets) for the files that the config names.
- **Versions** holds the last 50 texts, in `/var/lib/heptgon-ui/versions`, with who saved them, when, and an optional note. To go
  back, compare a version, **Use this version**, then check and apply it like any draft. A version that uses a secret reference that
  is neither in the current file nor in the secret store is refused: put it back by hand first.
- If the service or the machine stops between saving and reloading, the file is new and `heptgond` still runs the old one. The
  **Config** page says that `heptgond` does not run this file, and the log of `heptgon-ui` says so at its start. Check and apply it,
  or go back to a version.
- A hand edit that was not reloaded shows the same way, also one that is not valid YAML, with its line. Apply and rollback over a
  broken file stay refused: fix it by hand.

Read [what this gives an Engineer](security.md#changing-the-config) before you give somebody the role.

## Agents and proposals

On **Agents** an Engineer creates and revokes the tokens of AI agents; on **Proposals** they apply or reject what agents propose. Both
need TLS. See [mcp.md](mcp.md), and read its [risks](mcp.md#risks) first.

## Manual and About

The menu under your name has **Manual**, the [user manual](user-manual.md) ([Indonesian](user-manual.id.md)) in the language of the
pages, and **About**, with the versions of `heptgond` and of the pages. Both work offline.

## Users and roles

| Role | May |
|---|---|
| `viewer` | see everything except the sign-ins of others |
| `engineer` | the same, see who signed in and out and who changed the config (Activity), read and change the config file, test a connection, set passwords, create agent tokens and apply proposals |

```
sudo heptgon-ui user add maria --role viewer
sudo heptgon-ui user list
sudo heptgon-ui user remove maria
```

The name `unknown` is reserved: the list of sign-ins uses it for names that nobody has.

Changes count at once, without a restart. Removing a user also ends their sessions. It also stops the
[agents](mcp.md#make-a-token) whose tokens they created.

**Forgotten password:** another Engineer sets a new one on **Users**, or remove the user and add them again on the gateway. This ends the [agent tokens](mcp.md) the user made. Nobody can read a password back; only a hash (Argon2id) is stored.

A session ends after 30 minutes without use, after 12 hours, and when `heptgon-ui` restarts. After 5 wrong passwords for an account from
one address, or 20 from one address for any accounts, sign-in from there is blocked for 1 minute, then longer after each further failure,
up to 15 minutes.

## Sign-in with a directory (LDAP, Active Directory)

The web UI can let the people of a directory sign in with the same form. Local accounts keep working,
also when the directory cannot be reached. Keep at least one local Engineer for that case.

```yaml
sso:
  ldap:
    url: ldaps://dc.plant.example            # or ldap://... with `starttls: true`
    # ca_file: /etc/heptgon-ui/ldap-ca.pem   # default: the certificates of the system
    user_dn: '{user}@plant.example'          # the name to bind with
    search_base: 'dc=plant,dc=example'
    user_filter: '(userPrincipalName={user}@plant.example)'   # the same attribute as the bind
    # group_attribute: memberOf              # the default
    engineers: ['cn=heptgon-engineers,ou=groups,dc=plant,dc=example']
    viewers: ['cn=heptgon-viewers,ou=groups,dc=plant,dc=example']
```

For OpenLDAP, `user_dn` is for example `uid={user},ou=people,dc=example`, and `user_filter` is
`(uid={user})`. The server needs the `memberof` overlay, or another attribute that lists the groups on
the entry of the person. If people may read only their own entry, set `search_base` to that entry:
`uid={user},ou=people,dc=example`.

How it works:

- A name in the users file is always a local account. The directory is asked for other names only.
- Heptgon binds as the person, finds exactly one entry and reads its groups. It uses no service
  account and stores no directory password.
- A person in none of the listed groups cannot sign in. Groups are compared by their full
  distinguished name, without regard to case. Nested groups are not followed.
- The entry that `user_filter` finds must be the account that signed in: its distinguished name equals
  `user_dn`, or, for Active Directory (`{user}@domain`), its `userPrincipalName` or `sAMAccountName` fits.
  Otherwise nobody is signed in.
- The audit and the screen show the account as `ldap:name`.
- The role is read at sign-in and holds until the session ends (30 minutes without use, 12 hours at
  most). To stop someone at once, restart `heptgon-ui`.
- Such an account has no password to change here, cannot create agent tokens, and cannot add or
  change local accounts.
- A password is sent over TLS only. Plain `ldap://` without `starttls` is accepted for a server on the
  same machine.

Tested against OpenLDAP 2.4 ([testenv/ldap/run.sh](../testenv/ldap/run.sh)). Active Directory has not
been tested.

## Sign-in with single sign-on (OpenID Connect)

With an OpenID Connect provider (Microsoft Entra ID, Keycloak, Dex and others) the sign-in page shows
**Sign in with SSO**. It can be set up beside the directory above or alone. Local accounts keep working.

At the provider, register a web application with the redirect address
`https://<a name of hosts>:8443/api/oidc/callback`, then:

```yaml
sso:
  oidc:
    issuer: https://id.plant.example/realms/plant   # exactly as the provider names itself
    client_id: heptgon
    client_secret_file: /etc/heptgon-ui/oidc-secret # leave out for a public client
    redirect_url: https://gateway.plant.example:8443/api/oidc/callback
    # ca_file: /etc/heptgon-ui/oidc-ca.pem          # default: the certificates of the system
    # scopes: [openid, profile]                     # the default
    # user_claim: preferred_username                # the default; only `sub` if it is missing
    # role_claim: groups                            # the default
    engineers: [heptgon-engineers]
    viewers: [heptgon-viewers]
```

The provider must put the groups or roles of the person into the ID token, in the claim
`role_claim`. Many providers need this turned on, or a further scope. The values are compared exactly.
The secret file must be readable by the user `heptgon-ui` and by nobody else.

- The flow is authorization code with PKCE. Heptgon stores no token of the provider.
- The audit and the screen show the account as `oidc:name (sub)`: the name from `user_claim` and the
  identifier that the provider never gives to anybody else. People can often change their name, not
  their `sub`. If the name is missing, the account is `oidc:sub`.
- The role holds until the session ends, as with a directory. **Sign out** ends the session of Heptgon
  only: if the person is still signed in at the provider, **Sign in with SSO** lets them in again.
- Such an account has no password to change here, cannot create agent tokens, and cannot add or
  change local accounts.

Keep at least one local engineer: it works when the directory or provider is away, and only a local
engineer adds and changes local accounts.

Tested against Dex 2.41 ([testenv/oidc/run.sh](../testenv/oidc/run.sh)). Other providers have not been
tested.

## Reach it from another machine

On any address except loopback, the UI needs a certificate, or it does not start.

**1.** `sudoedit /etc/heptgon-ui/heptgon-ui.yaml`: remove the line `listen: 127.0.0.1:8443` and use these lines with your own names.
`hosts` are the names and addresses that people type into the browser, without the port; any other is refused.

```yaml
listen: 0.0.0.0:8443
hosts: [gateway.example, 192.0.2.10]
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
```

**2.** Create a certificate for the same names, and restart the UI:

```
sudo heptgon-ui cert create --host gateway.example --host 192.0.2.10
sudo systemctl restart heptgon-ui
```

**3.** If this machine has a firewall, allow TCP port 8443 from the network of the people who use the UI, not from everywhere.

**4.** Open `https://gateway.example:8443`. The browser warns, because nobody but this gateway vouches for the certificate. Before you go
on, open the certificate in the browser and compare its **SHA-256 fingerprint** with the one that `cert create` printed. If they differ,
do not sign in: something else answers. To see the fingerprint again (needs the package `openssl`):

```
sudo openssl x509 -in /var/lib/heptgon-ui/tls/cert.pem -noout -fingerprint -sha256
```

The certificate is valid for 820 days. To replace it, remove both files, then do step 2 again:
`sudo rm /var/lib/heptgon-ui/tls/cert.pem /var/lib/heptgon-ui/tls/key.pem`

**Your own certificate.** Set `tls.cert` (PEM, with the chain, your certificate first) and `tls.key` to its files. The user `heptgon-ui`
must be able to read them, and nobody else may read the key:

```
sudo install -o root -g heptgon-ui -m 0644 gateway.pem /etc/heptgon-ui/cert.pem
sudo install -o root -g heptgon-ui -m 0640 gateway.key /etc/heptgon-ui/key.pem
```

After you renew it, restart `heptgon-ui`. Until then it uses the old one, and `heptgon-ui health` fails.

### Behind a reverse proxy

Leave `listen` on loopback if the proxy is on the same machine, and put the public name into `hosts`. The proxy must pass the `Host`
header on unchanged and must serve the UI over HTTPS only: without `tls` here, the session cookie is not marked `Secure`.

`heptgon-ui` ignores headers such as `X-Forwarded-For`, because anybody can send them. So all users of the proxy count as one address:

- 20 wrong passwords by anybody block sign-in for everybody behind the proxy.
- If the proxy is on another machine, all its users share 64 connections.

## Containers

Two images from one file. [`deploy/containers/compose.yaml`](../deploy/containers/compose.yaml) runs them together:

```
docker build -f deploy/containers/Dockerfile -t heptgon:dev .
docker build -f deploy/containers/Dockerfile --target ui -t heptgon-ui:dev .
```

Copy `compose.yaml` into an empty directory. Beside it, put your `heptgon.yaml` and this `heptgon-ui.yaml`. Both must be readable by
everybody (mode `0644`), because the containers do not run as root.

```yaml
state_dir: /var/lib/heptgon-ui
listen: 0.0.0.0:8443
hosts: [gateway.example, 192.0.2.10]
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
```

Then, in that directory, the user first: Docker starts a container that ends again and again, also when it ends because there is no user.

```
docker compose run --rm heptgon-ui user add admin --role engineer
docker compose run --rm heptgon-ui cert create --host gateway.example --host 192.0.2.10
docker compose up -d
```

- `heptgon-ui` runs as uid 10002, with a read-only root filesystem and no capabilities. It shares two things with `heptgond`: the
  network, because the API listens on loopback, and the directory with the token copy, which is in memory and read-only for the UI.
- The health check is `heptgon-ui health`: it connects to `listen` and accepts only the certificate in the settings. It does not check
  whether that certificate has expired.
- **After `heptgond` restarted by itself** (`restart: unless-stopped`) or with `docker restart`, the UI is still on the old network and
  cannot be reached, although Docker shows it as healthy. Run `docker compose restart heptgon-ui`. `docker compose restart heptgon` does
  both.

## Browsers

Safari 17.5, Firefox 124, Chrome or Edge 123, or later. The pages load nothing from the internet. Languages: English and Indonesian.

## What it cannot do

- **Set up an empty install in containers.** There the config file has to exist and be valid first.
- **Write to a device.** A test connects, reads or browses, and disconnects.
- **Show history.** It shows the last value of each point. For trends, use a consumer of the broker.
- **Keep events.** Events and sign-ins are in memory: those of `heptgond` are gone when it restarts, sign-ins when `heptgon-ui` restarts.
  The logs keep them (`journalctl -u heptgond`, `journalctl -u heptgon-ui`). Only the newest 500 of each are in memory, so many sign-ins
  can push older ones out of Activity. The journal is the record of who signed in, not this list.
- **Manage several gateways.** Each has its own UI. **Gateways** only [shows the state](#many-gateways-on-one-screen) of the others.

Like the rest of Heptgon, it was tested with simulators only, never with real PLCs.

## When it does not start

`systemctl status heptgon-ui` and `journalctl -u heptgon-ui` show the reason. `sudo heptgon-ui health` asks the running service: exit code 0 if it
answers, 1 if not, 2 if the settings cannot be used. It does not notice an expired certificate.

| Exit code | Meaning | What to do |
|---|---|---|
| 2, "there are no users" | the first user is missing | step 2 of [Install](#install), then `sudo systemctl start heptgon-ui` |
| 2, names a key or a file | settings, certificate or key cannot be used | correct what the message names; systemd does not try again by itself |
| 1, "cannot listen on" | another program uses the address, or this machine does not have it | change `listen`, or stop the other program; systemd tries again every 5 seconds |
| 1, other | for example a damaged `users.json` | the message names the file |

| Symptom | Cause | What to do |
|---|---|---|
| systemd: "ConditionPathExists" was not met | no `/etc/heptgon-ui/heptgon-ui.yaml` | step 1 of [Install](#install) |
| "cannot read: Permission denied" for the settings | the group `heptgon-ui` cannot read the file, or `sudo` is missing | the command in step 1 sets owner and mode |
| the page says "The gateway service is not answering" | `heptgond` is down, or `api` is not its address | `systemctl status heptgond`, compare `api` with `node.api.bind` |
| the same, and the journal of `heptgon-ui` says that the token file does not exist | `heptgond` was not restarted after the installation | step 3 of [Install](#install) |
| the browser shows "unknown_host" | the name in the address bar is not in `hosts` | add it, restart `heptgon-ui` |

## Upgrade

Both packages must have the same version. Give both in one command; with `heptgon` alone, `apt` removes `heptgon-ui` (your files stay).

```
sudo apt install ./heptgon_<version>_amd64.deb ./heptgon-ui_<version>_amd64.deb
# or: sudo dnf install ./heptgon-<version>.x86_64.rpm ./heptgon-ui-<version>.x86_64.rpm
sudo systemctl restart heptgond
```

The package `heptgon` stops `heptgond` for its upgrade and does not start it again, so the second command is needed. A running UI
restarts by itself. Settings, users and certificate stay, and so do modes and owners that you set in `/etc/heptgon-ui`. The directory
`/var/lib/heptgon-ui` always belongs to the service: systemd sets it to mode `0700` at each start.

**Containers:** build or load both images of the new version, then run `docker compose up -d` in the directory of `compose.yaml`. If the
images have new names, set `HEPTGON_IMAGE` and `HEPTGON_UI_IMAGE`. Queues, users and certificate are in volumes and stay.

## Remove

```
sudo apt remove heptgon-ui        # or: sudo dnf remove heptgon-ui
```

`heptgond` goes on. The token copy is deleted, and from its next restart `heptgond` writes none. Settings, users and certificate stay, also
with `apt purge`. If you do not want them any more:

```
sudo apt purge heptgon-ui         # Debian and Ubuntu only
sudo rm -r /etc/heptgon-ui /var/lib/heptgon-ui
sudo userdel heptgon-ui
```

Without `apt purge` first, a later installation counts as an upgrade: it prints no next steps and does not close `/etc/heptgon-ui` to others.

## Checking for a new release

Off by default. In `/etc/heptgon-ui/heptgon-ui.yaml`:

```yaml
update:
  check: true
  # url: https://api.github.com/repos/GONSTERS/gonsters-heptgon/releases/latest
```

Restart `heptgon-ui`. The **About** screen then says whether a newer release exists. The service
asks when that screen is opened, at most once in six hours, over HTTPS with the certificates of the
system, and sends only the name `heptgon-ui`. It does not use a proxy. Nothing is downloaded or
installed: an administrator upgrades the packages as in [packaging.md](packaging.md). `url` points
to a mirror that answers like the GitHub API (`{"tag_name": "v1.3.0"}`).

## Many gateways on one screen

Off by default. In `/etc/heptgon-ui/heptgon-ui.yaml`:

```yaml
fleet:
  url: mqtts://broker:8883              # mqtt:// with a password is refused to another host
  username: monitor                     # optional
  password_file: /etc/heptgon-ui/broker-password
  ca_file: /etc/heptgon-ui/broker-ca.pem   # default: the system certificates
  topic_roots: ['dharma/dpp']           # enterprise/site; default every one: '+/+'
```

A password over `mqtt://` to another host needs `allow_password_without_tls: true` here.

Restart `heptgon-ui`. The **Gateways** screen lists every node whose status is retained under those
roots by the JSON UNS sink: state, version, and the connections that are not online. A node whose
online message is older than three heartbeats shows **No recent message**; the clocks of the
gateways and of this host have to agree.

The UI only subscribes. It publishes nothing and calls no other gateway. Give it a broker user that
may only subscribe to `{enterprise}/{site}/_heptgon/#`. Anyone who may publish there can make the
screen show what they like. At most 200 gateways are kept. A node with only a Sparkplug sink is
not listed.

## Changing enterprise, site or hierarchy

Edit the `node:` block on the **Config** screen and apply it. `heptgond` cannot reload these three
keys, and `heptgon-ui` may not restart it: the file is saved, the screen says so, and an
administrator runs:

```
sudo systemctl restart heptgond
```

Every topic moves with these names, and the retained messages of the old topics stay on the broker.
A change of `hierarchy` also needs every `asset` to have the new number of levels, in the same edit.
`node.id` and `node.api` are still refused.
