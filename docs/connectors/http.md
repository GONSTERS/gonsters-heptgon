# HTTP polling connector

Reads a JSON document over HTTP or HTTPS ([ADR-0038](../adr/0038-http-polling.md)). **Read only:**
the only request is `GET`. Requirements: FR-C08, FR-C05, FR-M07.

```yaml
connector: http
http: { url: 'https://10.0.0.80/api/status', bearer_token: '${env:PRESS_TOKEN}', ca_file: /etc/heptgon/plant-ca.crt }
points:
  - { path: temperature, address: '/press/temp', type: float64 }
  - { path: running, address: '/press/running', type: bool }
```

A point address is a JSON Pointer: `/press/temp`, `/items/0/count`.

## Values

Numbers must fit the declared type exactly (`float32` is rounded). `true` and `false` are `bool`,
strings are `string`. `null` and a missing member give bad quality (`source_reported`); another
kind of value gives `type_mismatch`. The server sends no time, so there is no source timestamp.

## Limits

One connection for each scan. At most 1 MiB and 100,000 JSON values. No redirects, no paging, no `POST`.

## Security

The connector connects to whatever the URL names. Treat the right to edit the configuration as the
right to make this host send `GET` requests there. Credentials are refused on `http://`.

## Fidelity

Tested against servers written for this project. Test against your device before you rely on it.
