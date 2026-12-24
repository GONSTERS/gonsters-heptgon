# Web UI

`heptgon-ui` shows in a browser what a Heptgon gateway is doing: connections, last values, outputs and events. It is optional and
separate: its own package, service and user. If it stops or crashes, `heptgond` goes on reading and publishing.

This version only shows. You change the configuration in `heptgon.yaml` as before. See [what it cannot do](#what-it-cannot-do).

## Install

You need a running `heptgond` ([packaging.md](packaging.md)) and the package `heptgon-ui` of the same version.

```
sudo apt install ./heptgon-ui_<version>_amd64.deb        # or: sudo dnf install ./heptgon-ui-<version>.x86_64.rpm
```

This starts nothing and does not touch `heptgond`. Then, in this order:

**1. Settings.** The example works without a change: only this machine can open the UI.

```
sudo install -o root -g heptgon-ui -m 0640 /etc/heptgon-ui/heptgon-ui.yaml.example /etc/heptgon-ui/heptgon-ui.yaml
```

If `node.api.bind` in `heptgon.yaml` is not `127.0.0.1:8080`, set `api` to the same address.

**2. First user.** There is no default account. The command asks for a password of at least 12 characters.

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

## Users and roles

| Role | May |
|---|---|
| `viewer` | see everything except the sign-ins of others |
| `engineer` | the same, and see who signed in and out (Activity) |

```
sudo heptgon-ui user add maria --role viewer
sudo heptgon-ui user list
sudo heptgon-ui user remove maria
```

Changes count at once, without a restart. Removing a user also ends their sessions.

**Forgotten password:** remove the user and add them again. Nobody can read a password back; only a hash (Argon2id) is stored.

A session ends after 30 minutes without use, after 12 hours, and when `heptgon-ui` restarts. After 5 wrong passwords for an account from
one address, or 20 from one address for any accounts, sign-in from there is blocked for 1 minute, then longer after each further failure,
up to 15 minutes.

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

After you renew it, restart `heptgon-ui`.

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
- The health check is `heptgon-ui health`: it connects to `listen` and accepts only the certificate in the settings.
- **After `heptgond` restarted by itself** (`restart: unless-stopped`) or with `docker restart`, the UI is still on the old network and
  cannot be reached, although Docker shows it as healthy. Run `docker compose restart heptgon-ui`. `docker compose restart heptgon` does
  both.

## Browsers

Safari 16, Firefox 104, Chrome or Edge 107, or later. The pages load nothing from the internet. Languages: English and Indonesian.

## What it cannot do

- **Change anything.** It is read-only in this version: no configuration, no reload, no test read. It never writes to a device.
- **Show history.** It shows the last value of each point. For trends, use a consumer of the broker.
- **Keep events.** Events and sign-ins are in memory: those of `heptgond` are gone when it restarts, sign-ins when `heptgon-ui` restarts.
  The logs keep them (`journalctl -u heptgond`, `journalctl -u heptgon-ui`).
- **Use central accounts** (LDAP, OpenID Connect). Users are local to each gateway.
- **Manage several gateways.** Each has its own UI.

Like the rest of Heptgon, it was tested with simulators only, never with real PLCs.

## When it does not start

`systemctl status heptgon-ui` and `journalctl -u heptgon-ui` show the reason. `sudo heptgon-ui health` asks the running service.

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
sudo systemctl restart heptgond
```

The package `heptgon` stops `heptgond` for its upgrade and does not start it again, so the second command is needed. A running UI
restarts by itself. Settings, users and certificate stay, and so do modes and owners that you set in `/etc/heptgon-ui`. The directory
`/var/lib/heptgon-ui` always belongs to the service: systemd sets it to mode `0700` at each start.

## Remove

```
sudo apt remove heptgon-ui        # or: sudo dnf remove heptgon-ui
```

`heptgond` goes on. The token copy is deleted, and from its next restart `heptgond` writes none. Settings, users and certificate stay, also
with `apt purge`. If you do not want them any more:

```
sudo rm -r /etc/heptgon-ui /var/lib/heptgon-ui
sudo userdel heptgon-ui
```
