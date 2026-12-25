# OPC UA connector

An OPC UA client that reads, browses and subscribes. It never writes and never calls a method:
the library is used through Read, Browse, CreateSubscription, CreateMonitoredItems, Publish and
session setup only, and a test greps the source for Write and Call (FR-M07).
Requirements: FR-C06, FR-C04, FR-C05. Library: `async-opcua` ([ADR-0017](../adr/0017-opc-ua-library.md),
MPL-2.0, client feature only).

## Options

See [config.md](../config.md#connection-options) (`opcua:` block): `endpoint`, `security_policy`,
`security_mode`, `auth`, `username`/`password`, `client_certificate`, `private_key`,
`trust_store`, `application_uri`, `sampling_ms`, `publishing_ms`, `queue_size`.

## Security

- Policies: `none`, `basic256sha256`, `aes128sha256rsaoaep`, `aes256sha256rsapss`, with modes
  `sign` or `sign_and_encrypt`. `none` goes with `none`. Only `basic256sha256` was exercised in
  tests; the others are accepted by the library and untested here.
- **Fail closed.** A server certificate that is not in `trust_store` is refused; there is no
  "trust on first use". The connector keeps no copy of your files: it reads them when the daemon
  starts and pins the SHA-256 fingerprints of the certificates in `trust_store`.
- The private key must be an unencrypted PEM file, so protect it with file permissions. There is no
  passphrase option (the library cannot read an encrypted key).
- A user name and password are never sent over an unsecured channel: `auth: user` needs a security
  policy and mode.
- `application_uri` must be in the client certificate's subject alternative names.
- The private key, the password and certificate text never appear in logs, errors, status or the
  config dump (a chaos test checks the log and the API for them).

## Addresses

A node id in text form: `ns=2;s=Press1.Speed`, `ns=2;i=1234`, `i=2258`. `heptgonctl browse <id>`
(or `GET /v1/connections/{id}/browse`) lists the variables under the Objects folder (depth 6, at
most 2000 nodes) and gives each address to copy. `data_type` is read from the node's `DataType`
and `ValueRank` attributes; it is empty for anything but a built-in scalar or one dimensional array, and when the server does not answer
in time.

## Quality

The status code of the value decides: `Good` gives `good`; `Uncertain*` gives `uncertain`; `Bad*`
gives `bad`, reason `source_reported`. The status code itself is not carried (the reason list has
no payload). The timestamp is the **source** timestamp the server reports, never the server's
publish time; if the server gives none, the sample uses the time of receipt and says so (`tsrc`).
A node id that does not exist is `bad`, reason `config_error`.

## Subscription

With a subscription, each point is a monitored item (`sampling_ms`, `queue_size`, published every
`publishing_ms`) and only changes produce samples. If the session ends the stream closes and the
supervisor reconnects and subscribes again; the server's first value after that is a new sample.

## Simulator gaps

Tested against `asyncua` only (a Python OPC UA server, LGPL, in a container). Not shown:
other vendors' stacks, certificate chains and revocation, user token policies other than
anonymous, large address spaces and long browses, method calls (deliberately absent), history and
events (out of scope). The test server does not enforce access-level bits, so a refused point is
tested as a missing node id. Behaviour against real PLC-embedded servers (limited sessions, short
session timeouts) is not covered.
