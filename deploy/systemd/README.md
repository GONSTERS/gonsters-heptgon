# systemd

`heptgond.service` runs the daemon as the unmanaged-login user `heptgon`, with the sandbox settings described in
`docs/security.md`. The packages (`docs/packaging.md`) install these files:

| File | Installed as |
|---|---|
| `heptgond.service` | `/usr/lib/systemd/system/heptgond.service` |
| `heptgon.sysusers` | `/usr/lib/sysusers.d/heptgon.conf` |
| `heptgon.tmpfiles` | `/usr/lib/tmpfiles.d/heptgon.conf` |

The package `heptgon-ui` installs these. The first has the same sandbox options as `heptgond.service`; `check.sh` compares them.

| File | Installed as |
|---|---|
| `heptgon-ui.service` | `/usr/lib/systemd/system/heptgon-ui.service` |
| `heptgond-ui-token.conf` | `/usr/lib/systemd/system/heptgond.service.d/ui-token.conf` |
| `heptgon-ui.sysusers` | `/usr/lib/sysusers.d/heptgon-ui.conf` |

The service does not start without `/etc/heptgon/heptgon.yaml`. Modbus RTU needs a serial device: see `modbus-rtu.conf.example`.
Check the unit: `deploy/systemd/check.sh` (needs a container with systemd).
