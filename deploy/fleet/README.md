# One change for many gateways

`apply.sh` writes the config of several gateways from one directory, over SSH. It adds nothing to
the gateways: no service, no port, no key. Design: [ADR-0053](../../docs/adr/0053-central-configuration.md).

```
fleet/
  shared.yaml            what every gateway has: sinks, processors, templates
  gateways/line-a.yaml   what one gateway has: `node`, and `connections` if they differ
  gateways/line-b.yaml
  inventory              lines of "NAME SSH-TARGET"
```

The two files of a gateway are put together. A top-level key belongs in one of them only: in both
it is refused.

```sh
./apply.sh fleet            # check every config and say which gateways would change
./apply.sh --yes fleet      # write and reload them, one after the other
```

It checks all configs before it touches a gateway. It stops at the first gateway that fails; if the
reload was refused there, the old file is put back. The file before a change stays as
`heptgon.yaml.previous`.

## What it needs

- `heptgonctl` of the same version on your machine and on the gateways.
- An SSH login to each gateway whose user may run `sudo -n`. That is full control of the gateway:
  keep the key as you keep a root password.
- Secrets already on each gateway. Write them in the config as `${env:…}` or `${file:…}`, not in
  clear text.

## Not for

A gateway whose config `heptgon-ui` manages: the script refuses it. A change of `node` needs a
restart, which the script does not do: the reload is refused and the old file is put back.
