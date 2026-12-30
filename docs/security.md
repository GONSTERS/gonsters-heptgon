# Security

Reporting and handling of vulnerabilities, and the records of security checks: [SECURITY.md](../SECURITY.md).

What Heptgon protects, how, and what it does not do. For the reporting process see [SECURITY.md](../SECURITY.md).

## Model

Heptgon runs next to machines, on a plant network. It reads from devices and publishes to a broker. It never writes to a device
(no write method exists in the connector SDK; the Modbus, S7 and SLMP crates have source tests that fail on a write function code, the other protocol clients can only build read requests, and most test servers count write and control requests).
The things worth attacking are the broker credentials, the device credentials, the management API token and the data in flight.

Most fieldbus protocols here (Modbus, S7, SLMP, FINS, EtherNet/IP, ADS, IEC 104, BACnet/IP, DNP3 without Secure Authentication, SNMPv2c, MTConnect, M-Bus) have **no
authentication or encryption**: anyone on the path can read or forge values, and Heptgon cannot detect it. Segment and
firewall the plant network. SNMPv3 support is our own implementation and has had no independent security audit.

| Asset | Protection | Where checked |
|---|---|---|
| Device (southbound) | read-only by construction; `testenv/check-no-writes.sh` counts write and control requests on the test servers: 0 | Phase 3 report, CI chaos job |
| Broker link | TLS with server verification always on, TLS 1.2 or 1.3 only (rustls safe defaults), system roots or your `ca_file`. There is no option to switch verification off | `tls_rejects_an_untrusted_broker` in `crates/heptgon-sink-json/tests/broker.rs` |
| OPC UA link | certificates are pinned by SHA-256 in a trust store; an unknown certificate is refused | `untrusted_certificates_fail_closed` in `crates/connectors/opcua/tests/opcua_sim.rs` |
| Secrets in config | only references (`${env:NAME}`, `${file:/abs/path}`); a plain value is refused and never echoed; a secret file readable by group or others is refused | `heptgon-config` tests, `secrets_never_print` |
| Secret store | passwords set through the API or the web UI: one file each in `<state_dir>/secrets` (directory `0700`, files `0600`, owned by the user of `heptgond`), at most 256, written atomically, links never followed; names can be listed, no call returns or deletes a value; not encrypted | `crates/heptgond/src/secrets.rs` and its tests, `crates/heptgon-ui/web/e2e/secrets.spec.ts` |
| Secrets at run time | never logged, never in `/v1/config`, `/v1/status`, `/metrics` or the audit trail | `secrets_never_appear_in_logs_or_the_api` in `crates/heptgond/tests/chaos_connectors.rs` |
| Management API | listens on a loopback address only (the config refuses anything else); bearer token written fresh at every start with mode `0600`; only if `HEPTGON_SHARED_TOKEN_FILE` is set, a second copy with mode `0640` (every member of the file's group can then manage the daemon), in a directory that only the daemon's user and root may write; `heptgonctl` never sends the token to a non-loopback address; `heptgon-ui` sends the token and passwords only after the other side has shown that it holds the token (`/v1/proof`), so another process that took the port gets nothing | `crates/heptgon-config/src/load.rs`, `crates/heptgond/tests/shared_token.rs`, `heptgonctl` tests |
| Metrics token | optional (`api.metrics_token_file`): a second token, written by the administrator, at least 32 characters, that opens `GET /metrics` and nothing else, so a monitoring process never holds the management token | `the_metrics_token_opens_the_metrics_and_nothing_else` in `crates/heptgon-api` |
| Web UI (optional, `heptgon-ui`) | a service of its own; see [below](#the-web-ui) | `deploy/packaging/smoke.sh`, `crates/heptgon-ui/tests/` |
| Process | runs as a non-root user; systemd sandbox; container with read-only root and no capabilities | `deploy/systemd/heptgond.service`, `deploy/containers/smoke.sh` |
| Supply chain | `cargo deny` (licences, bans, sources) and `cargo audit` are required checks; CycloneDX SBOM per release; release artifacts signed (keyless) with build provenance | CI, `docs/release-process.md` |

## The web UI

`heptgon-ui` ([ui.md](ui.md)) is optional and is the only part that other machines can reach, if you configure that. `heptgond` does not
depend on it and runs on when it stops.

| What | Protection |
|---|---|
| Network | loopback by default; any other address needs a certificate, or it does not start; TLS 1.2 or 1.3; only the names in `hosts` are answered |
| Accounts | local, no default account, passwords of at least 12 characters stored as Argon2id hashes in `/var/lib/heptgon-ui` (`0700`) |
| Directory accounts | optional (`sso.ldap`): a bind as the person over TLS, the role from their groups, no service account and no stored password; the role holds until the session ends ([ui.md](ui.md#sign-in-with-a-directory-ldap-active-directory)) |
| Single sign-on | optional (`sso.oidc`): authorization code with PKCE, `state` tied to the browser, issuer, audience, expiry and nonce of the ID token checked; no token is kept ([ui.md](ui.md#sign-in-with-single-sign-on-openid-connect)) |
| Sessions | in memory; end after 30 minutes without use, after 12 hours and at a restart; cookie `HttpOnly`, `SameSite=Strict`, and `Secure` with TLS |
| Guessing passwords | after 5 failures for an account from one address, or 20 from one address, sign-in is blocked for 1 to 15 minutes |
| Load | 1024 connections in all, 64 from one address (not on loopback), 2 password checks at a time |
| To the daemon | `GET`; for an Engineer over TLS `POST /v1/config/check` and `POST /v1/reload` ([changing the config](#changing-the-config); the [forms](#what-the-forms-ask) send nothing), `POST /v1/config/test-read` and `/v1/config/browse` ([tests](#tests-of-a-draft)) and `GET` and `PUT /v1/secrets` ([passwords](#passwords-from-the-browser)); and at its own start, with no session and also without TLS, one `POST /v1/config/check` of the config file, to see whether it differs from what runs; nothing writes to a device |
| Process | own user, the same systemd sandbox as `heptgond`; container with read-only root and no capabilities |

**The token copy.** The UI needs the API token of `heptgond`. The package makes `heptgond` write a second copy to
`/run/heptgon/ui-token`, mode `0640`, group `heptgon`, in a directory that only `heptgond` and root can write (`0750`). Who can read this
copy can read everything the API gives, reload the configuration, set and replace stored secrets, and start `test-read` and `browse`,
which send reads to devices.
The same calls for a draft (`POST /v1/config/test-read` and `/v1/config/browse`) take a config in the request: whoever holds the
token can have `heptgond` connect to any address and send there any secret that the draft names and `heptgond` may read.

- Only `heptgond`, root and the running UI service have the group `heptgon`. The unit gives it to the service
  (`SupplementaryGroups=`); the account `heptgon-ui` is not a member. **Do not add people or other services to the group `heptgon`.**
- The group can also read `/etc/heptgon`, and so can the UI service: `heptgon.yaml` (secrets are only references in it) and other files
  there with group rights. It cannot read `/var/lib/heptgon` or a secret file, which must have mode `0600`.
- A new token is written at every start of `heptgond`. Removing the package deletes the copy.
- `heptgon-ui` sends the token to whatever program listens on the address `api` in its settings, so this must be the address of `heptgond`.

Not limited: behind a reverse proxy all users count as one address ([ui.md](ui.md#behind-a-reverse-proxy)).

### Changing the config

After `sudo heptgon-ui setup` the user `heptgon-ui` owns `heptgon.yaml` (in `/etc/heptgon/managed`, mode `0640`, group `heptgon`), so
a compromised `heptgon-ui` process can change what the gateway reads and where it sends it. Without `setup` the pages cannot save.

| What | Protection |
|---|---|
| Who | a session with the role `engineer`, over TLS also on loopback, the `Origin` check, recent input; Viewers cannot read the file or its versions |
| What is written | only a text that `heptgond` checked, only if the file is still the one the draft started from, atomically; a failed reload puts the old text back, unless the file was edited meanwhile or cannot be written, which the page says |
| Secrets | a config that `heptgond` accepts holds references only, and so do its versions; a password typed into the file by hand is refused, but stays in the file and in a "found on disk" version; a draft that adds a `${file:...}` or `${env:...}` reference other than one of the [secret store](#passwords-from-the-browser) is refused before `heptgond` sees it, on check, apply, test read and browse |
| Versions | the last 50, in `/var/lib/heptgon-ui/versions` (`0700`) |
| Trail | `config-file` and `config-versions` (reads of the file and of versions), `config-check`, `config-apply`, `config-restore` with the user, in the journal and on the Activity page; for the [forms](#what-the-forms-ask) only refusals |

#### AI agents

Off unless `mcp.enabled` is set ([mcp.md](mcp.md)). `/mcp` has no session cookie and no CSRF header; it has these:

| What | Protection |
|---|---|
| Who | a bearer token of one agent: 32 random bytes, stored as a SHA-256 hash (`agents.json`), 1 to 365 days, at most 50; refused once revoked, expired, or the account of its creator is removed or no Engineer (another account of the same name does not count) |
| Transport | TLS, or a loopback client; `Host` checked, an `Origin` only of this server. A reverse proxy must do TLS itself |
| What | a fixed tool list: reads, test read and browse of saved connections, check and propose. No tool applies, reloads, rolls back, touches a secret or writes to a device |
| Changes | only an Engineer applies; an agent may add no secret reference and change no setting of an entry that holds one |
| Load | 60 requests a minute per token, 64 KiB per request, 256 KiB per answer, 120 s per call, 20 open proposals per agent and 100 in all |
| Trail | token creation and revocation, test reads, browses, checks, proposals, apply and reject, and refused tokens (at most one a minute); other reads are not audited |

Not prevented: prompt injection through device text, config and plant addresses reaching the model provider of the AI client, and
misuse of a stolen token within its access. An agent with Read and propose can learn from a check whether a path it names
(`ca_file`, `private_key`, `trust_store`, `queue.dir`) exists and can be used by `heptgond`, never its content. The secret rule does
not cover an OPC UA connection with certificate identity, which holds no `${...}` reference: an agent can propose another endpoint for
it, and once an Engineer applies, `heptgond` signs in there with the client certificate. See [the risks](mcp.md#risks).

#### The first config

On an install without a config, `POST /api/first-run` writes the first file ([ui.md](ui.md#first-run-on-an-empty-install)). `heptgond`
does not run then, so it checks nothing: `heptgon-ui` checks the text with the parser of `heptgond`.

| What | Protection |
|---|---|
| Who | as for the config file: `engineer`, TLS also on loopback, the `Origin` check, recent input |
| When | only while the link of `setup` points at nothing; the file is created once and nothing that is there is replaced |
| What is written | only a config that the parser accepts, mode `0640`; every `${env:...}` and `${file:...}` reference is refused; what is typed cannot add a key |
| Trail | `first-run` with the user, in the journal and on the Activity page |
| Start | `heptgon-first-run.path` (enabled by the operator, never by a package) runs fixed commands as root: enable and start `heptgond`, then turn itself off |

`setup --undo` writes the config back as a new file, so a file that `heptgon-ui` still holds open no longer reaches it.

#### What the forms ask

The forms and the points table of the web UI ([ui.md](ui.md#forms)) use four routes of `heptgon-ui`. They read no config file, write
nothing and send nothing to `heptgond`: they work on the text that the browser sends, and the result goes through check and apply like
a hand-written draft.

| Route | Does |
|---|---|
| `GET /api/config/schema` | gives the JSON Schema of the config file |
| `POST /api/config/items` | lists the connections, outputs and template names of a draft, as written |
| `POST /api/config/change` | returns the draft with one connection or output added, replaced or removed |
| `POST /api/config/csv` | returns the points of a CSV text |

| What | Protection |
|---|---|
| Who | as for the config file: `engineer`, TLS also on loopback, recent input, and on `POST` the `Origin` check. A refusal for role, TLS or missing input is audited as `config-schema`, `config-items`, `config-change` or `config-csv`; a success is not audited |
| Size | a draft or CSV text of at most 1 MiB, as is a new entry (nested at most 32 deep) and the resulting draft; more is answered with 413 |
| Load | 2 drafts or CSV texts are worked on at once; another waits up to 5 seconds and is then answered with 503 `busy` |
| Secrets | the answers hold what the draft holds; nothing of a draft or CSV text is logged, though an error answer may quote it |

A password typed into a form, although it is refused at check, is in the draft in the browser and is sent to `heptgon-ui`, like one
typed on the **Config** page. It is not saved to the file.

#### Passwords from the browser

`GET /api/secrets` gives the store's directory and the names; `PUT /api/secrets/{name}` sets or replaces one. Both need an `engineer`
over TLS with recent input, and `PUT` the `Origin` check. A name is `[a-z0-9_-]{1,64}`, a value 1 to 4096 bytes without line breaks,
the body at most 32 KiB; a new name past 256 is answered with 409. A value goes one way: no answer, log, audit entry, config file or
version holds it, and there is no call to read it. A draft may name `${file:<dir>/<name>}` of a name that the store has now, spelled
exactly so.

#### Tests of a draft

`POST /api/config/test-read` and `/api/config/browse` (same access, with the `Origin` check) have `heptgond` connect with one connection
of the draft, read or browse, and disconnect. One at a time and at most one a second.

A test sends a password at once and leaves no version behind. So a reference that is not of the store is sent only if the tested
connection's `mqtt`, `opcua` or `snmp` settings equal those of a connection in the file (MQTT topics are not compared). Otherwise the
test is refused. Check and apply do not have this rule.

What this does **not** prevent. Give `engineer` only to people you would trust with the config file itself.

- **Secrets the config already uses can be sent elsewhere.** An Engineer can change the `url` of a sink or connection that already
  has a `password`, apply it, and `heptgond` then sends that password to the new address. The same holds for a secret moved to another
  field.
- **A stored secret may be sent anywhere by an Engineer**, by a test or by apply: any connection or output of a draft may name it. Put
  into the store only what may be used that way.
- **An Engineer can replace a stored secret** that others use. It takes effect when its user restarts.
- **The refusal of new references is in `heptgon-ui`.** It does not limit a compromised `heptgon-ui` process, which holds the API token
  and owns the file: it can name any file or variable that `heptgond` may read.
- **Plain paths in a draft are not restricted** (`ca_file`, `client_certificate`, `private_key`, `trust_store`, `queue.dir` and any
  other path), in a test read or browse too. An OPC UA connection with certificate identity holds no secret reference, so a draft can
  have a test sign in to another server with the gateway's client certificate (the key itself is not sent). A test can open a serial
  port that the draft names, unless a running Modbus RTU connection uses it. An Engineer can learn from a check whether such a path exists and can be read, have `heptgond` sign in to a chosen
  OPC UA server with any certificate and key it can read, and point an output at any directory `heptgond` may write, including an old
  queue, whose records are then published to the broker of that output.
- **`POST /v1/config/check` answers whoever holds the API token** whether environment variables, files and directories exist on the
  gateway (never their contents). The browser reaches it only as an Engineer.

## Audit trail

Every management action writes one structured log line with the target `audit`:

```
{"level":"INFO","fields":{"message":"audit","actor":"3fa91c2e","action":"reload","result":"ok", ...},"target":"audit"}
```

| `action` | When | Fields besides `actor`, `result` |
|---|---|---|
| `reload` | SIGHUP or `POST /v1/reload` (`actor` is `signal` for SIGHUP) | `config_sha256_before`, `config_sha256_after` |
| `test-read` | `POST /v1/connections/{id}/test-read` | `target` = connection id |
| `browse` | `GET /v1/connections/{id}/browse` | `target` = connection id |
| `draft-test-read`, `draft-browse` | `POST /v1/config/test-read` and `/v1/config/browse` | `target` = connection id of the draft (empty if it does not look like one) |
| `secret-set` | `PUT /v1/secrets/{name}` | `target` = the name (empty if it is not a valid one), never the value |
| `config-view` | `GET /v1/config` | |
| `config-check` | `POST /v1/config/check` (`result` is `failed` for an invalid, refused or oversized file) | |
| `auth` | a request with a missing or wrong token (`result` = `denied`, level `warn`, no `actor`) | |

`actor` is the first 8 hex digits of the SHA-256 of the API token, never the token. No request body, no header and no wrong token is logged.
A restart of `heptgond` makes a new token. If a page of the web UI is open at that moment, a few `auth` lines with `denied` can follow from
requests that still had the old one. Lines at other times, or many of them, have another cause.
Read access to status, metrics and lists is not audited (they are polled constantly and change nothing).
With `--log-format json` filter on `"target":"audit"`; under systemd: `journalctl -u heptgond -o cat | grep '"target":"audit"'`.
`heptgon-ui` logs sign-ins and sign-outs in the same way, with the user name and the address, but as text: `journalctl -u heptgon-ui | grep audit`.
It does the same for the config, with the user and the result: `config-file` and `config-versions` for every read of the file and of
its versions, also a successful one, and `config-check`, `config-apply` and `config-restore`. Tests and passwords are
`config-test-read:<id>`, `config-browse:<id>` (without `:<id>` if it is not a valid id), `secret-list` and `secret-set:<name>`. What it asks of `heptgond` carries the same `actor` as every other use of the token.
Ship the journal to your log system for retention: Heptgon does not rotate or sign its logs.

## Hardening checklist

1. Install from the package or the image, not from a build tree. Run as `heptgon`, never as root.
2. Keep `/etc/heptgon/heptgon.yaml` mode `0640` `root:heptgon`, unless you let the web UI change it ([changing the config](#changing-the-config)). Put passwords in files with mode `0600` and reference them with `${file:...}`.
3. Use `mqtts://` to the broker, with a `ca_file` for a private CA. Give the gateway its own broker user with publish rights on its own topic tree only (`{ent}/{site}/#`, `spBv1.0/{group}/#`) and, if you use MQTT ingest, subscribe rights on the source topics only.
4. Do not expose the API. It is loopback only; reach it with `heptgonctl` on the host or through an SSH tunnel.
5. Give OPC UA a dedicated client certificate and trust only the server certificates you expect.
6. Rotate secrets by changing the file, variable or stored secret and restarting `heptgond`. A reload restarts only entries whose text changed, so it does not pick up a new value behind the same reference.
7. If you use the web UI: open its port only to the network of its users, compare the fingerprint of a self-signed certificate once, give people `viewer` unless they need more (an `engineer` can change the config), do not run `heptgon-ui setup` if nobody should change it from a browser, and keep the group `heptgon` empty.
8. Watch the `auth` audit entries and the metrics in [operations.md](operations.md).

## What Heptgon does not do

- The broker is verified by TLS; the gateway proves itself by user name and password, a client certificate (`client_cert_file`), or both. A key file is read by `heptgond` and never logged or returned by the API; keep it `0600`, owned by `heptgon:heptgon`. Do not make it readable by the group `heptgon`: `heptgon-ui` runs with that group to read the API token. An agent can propose another address for an entry with a client certificate, as for OPC UA certificates: read the change before you apply it.
- No encryption of stored secrets or the queue files on disk. Protect the state directory (`0700`, owned by `heptgon`) and use disk encryption if the device can be stolen.
- Modbus TCP, S7, SLMP and plain MQTT carry no security of their own. Put them on an isolated network segment. OPC UA security is only as good as the policy you configure.
- No remote management API and no write-back to devices; both need a separate decision. The web UI changes only the config file.
- No compatibility claim with real PLCs: all device tests run against simulators (see [connectors/](connectors/README.md)).

## Damaged answers

`hostile_answers_do_not_panic_any_connector` (chaos suite) damages the answers of every polled connector's
test server (flipped bytes, 0xFF runs, cut chunks) and requires no panic and good values afterwards. It is
not coverage-guided fuzzing and does not measure memory use. MQTT ingest is not covered. A protocol without
a checksum can deliver a damaged value as good.

## Size limits on what a device sends

An MTConnect document with more than 64 `xmlns`, or with more than 256 `=` between two `<`, is refused
before it is parsed: without this, one 8 MB answer could use all memory of the gateway or hold a CPU for
half a minute (NFR-06). An SNMPv3 engine ID outside 5 to 32 bytes is ignored.
