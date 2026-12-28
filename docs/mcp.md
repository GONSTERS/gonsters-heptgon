# AI agents (MCP)

`heptgon-ui` can serve the [Model Context Protocol](https://modelcontextprotocol.io) at `/mcp`, so that an AI agent can read the
state of the gateway and propose a config change. Only a signed-in Engineer applies a proposal. It is off unless you turn it on.
`heptgond` does not change, and nothing here writes to a device.

It was tested with its own test clients and simulators only, not with an AI client or a real PLC.

Read [the risks](#risks) before you create a token.

## Turn it on

You need the web UI ([ui.md](ui.md#install)) with **TLS**, also on loopback: tokens can only be made over TLS. For proposals, also
run `sudo heptgon-ui setup` ([change the config](ui.md#change-the-config-from-the-browser)).

1. Add to `/etc/heptgon-ui/heptgon-ui.yaml`:

   ```yaml
   mcp:
     enabled: true
   ```

2. `sudo systemctl restart heptgon-ui`

Without this, `/mcp` answers 404.

## TLS and the address

- The endpoint is `https://<gateway>:8443/mcp`, at the port in `listen`. The name in the address must be in `hosts`.
- Without `tls`, `/mcp` answers only a client on loopback. With `tls`, every client uses HTTPS.
- The client must trust the certificate. With one from `cert create`, give the client a copy of `/var/lib/heptgon-ui/tls/cert.pem`
  and check its [fingerprint](ui.md#reach-it-from-another-machine). Do not turn certificate checks off.
- A client that sends an `Origin` header (a browser) is refused unless it is this server.
- **Behind a reverse proxy, the proxy must do TLS itself.** A proxy that listens for plain HTTP and forwards to `heptgon-ui` on
  loopback carries tokens in clear over the network. `heptgon-ui` cannot see that.

## Make a token

Sign in as an Engineer, open **Agents**, give the agent a name (1 to 64 of `a-z`, `0-9`, `_`, `-`), an access and a life in days
(1 to 365, default 90), and select **Create token**. The token is shown once. Only its SHA-256 hash is kept, in `agents.json` in the
state directory. There are at most 50; expired ones count until you revoke them.

| Access | Tools |
|---|---|
| Read | all but `check_change` and `propose_change` |
| Read and propose | all |

Give the client the address and the header `Authorization: Bearer <token>`. It has to speak MCP over streamable HTTP and let you set
that header. There are no sessions and no server-sent stream: every request carries the token, and each answer is JSON.

A token is refused from the next request on when it is revoked or expired, or when the Engineer who made it is removed or is no
longer an Engineer. **Removing a user therefore stops their agents**, for good: a token belongs to that one account, and a user added
again under the same name does not bring it back. There is no change of a password except to remove the user and add them again, so
that also ends their tokens. **Agents** still lists them; revoke them and make new ones.

## Tools

| Tool | Does |
|---|---|
| `get_status` | state of the gateway: connections, outputs, queues and errors |
| `list_connections`, `get_connection` | connections with state and counters |
| `list_outputs` | outputs with queues and errors |
| `read_values` | last values of a connection as the gateway has them, with a filter and pages; nothing is read from the device |
| `list_events` | recent events of `heptgond` |
| `get_config` | a summary of the config that runs, secrets as references only; see below |
| `get_config_schema` | JSON Schema of the config file |
| `diagnose_connection` | state, counters, last events and the part of [operations.md](operations.md#connectors-in-operation) about connections |
| `test_read` | reads up to 50 points of a **saved** connection from its source, once; nothing is published |
| `browse_source` | lists the variables of a saved connection, if its connector can |
| `check_change` | validates one change and shows the entry before and after, as written in the config file; changes nothing |
| `propose_change` | stores a change that passes the check, with a reason, for an Engineer |

`get_config` is not the config file. A connection there has no connector block (`opcua`, `modbus` and so on, with the device
address and user name) and no `scale`, `deadband`, `template`, `params` and other settings, so a `replace` built from it would drop
them. The entry as written is `untrusted.before` of `check_change` with `op: remove` and the `id`, which changes nothing and needs
Read and propose. It is the file, not what runs; `user:password@` is taken out of URLs, and an entry too large for the answer
is `null` with `truncated: true`.

`test_read` and `browse_source` open a second session to the device, also with Read access. A device that allows one master (IEC 104,
DNP3, some PLCs) may drop the running connection or refuse the test.

A tool that fails answers with a `code`, for example `not_found`, `bad_arguments`, `scope`, `rate_limited`, `busy`, `source_error`
or `daemon_unreachable`. The message of `heptgond` is not passed on.

## Limits

| What | Limit |
|---|---|
| Requests of one token | 60 a minute, the handshake too; then 429 with `Retry-After` |
| Request body | 64 KiB, sent within 30 seconds |
| One tool call | 120 seconds, then `busy` |
| One answer | 256 KiB on the wire, about 120 KiB of data; the rest is cut and `truncated` is `true` |
| `test_read` and `browse_source` | one at a time and one a second, for all agents together |
| Open proposals | 20 for one agent, 100 in all; the newest 100 closed ones are kept |

`check_change` and `propose_change` go on when the client leaves, and are still audited. Their check ends after the same 120
seconds, with the audit result `busy`. A proposal that is already being stored is finished, so that the audit says what became of
it. When `heptgon-ui` stops, it waits for both, as it does for an apply.

## Cost to the gateway

Measured on 2026-12-25 with `MCP=1 CASES='0 idle' testenv/ui-load.sh` on a development machine (aarch64, dev container limited to 4
CPUs, 1000 points every 100 ms, 30 s, 3 rounds): `heptgond` alone, and with `heptgon-ui` running with MCP on and no client. Median
(lowest to highest):

| `heptgond` | alone | UI with MCP on, idle |
|---|---|---|
| delivered messages/s | 9986 (9960 to 9996) | 9988 (9984 to 9991) |
| p95 latency, ms | 17 (17 to 22) | 18 (17 to 19) |
| peak RSS, MiB | 13.0 (13.0 to 13.2) | 13.3 (13.1 to 13.4) |
| CPU, % of one core | 16 (15 to 16) | 16 (15 to 16) |

No difference beyond the spread of the runs. This is not evidence for NFR-01 to NFR-03: the reference hardware was not used, and
neither was the cost of an agent that calls tools.

## Proposals

A change is **one entry**: `{op: add|replace|remove, kind: connection|sink, id, value}`, where `value` is the whole entry. `node` and
templates cannot be changed. Both tools take one as `change`, or a list of at most 50 as `changes`. A list is applied in its order,
checked as one file and applied with one action. The secret rule below holds for every step. Applying a proposal makes the other
open ones outdated, so put what belongs together in one list. An entry too large for the request body, such as one with a long point list, cannot be proposed.

A change may add no `${...}` reference, and may not change the settings (address, user, TLS) of a connection or output that holds one.
Its points may change, and it may be removed. This is stricter than for a person, because an agent can be steered by text from a
device. The reason is at most 1,000 characters in one line. Errors: `secret_rule`, `invalid`, `no_change`, `too_many_proposals`,
`not_managed` (no `setup`), `file_unparsable`, and others that name the problem.

An agent with Read and propose can learn from `check_change` whether a path that it names (`ca_file`, `private_key`, `trust_store`,
`queue.dir` and others) exists and can be used by `heptgond`, never what is in it. The secret rule covers `${...}` references only. An
OPC UA connection with certificate identity holds none, so an agent can propose another endpoint for it; once an Engineer applies,
`heptgond` signs in there with the gateway's client certificate.

An Engineer sees proposals on **Proposals**: agent, reason, first the changed addresses (routing settings, templates and point
addresses too), what changes a publish topic (the `asset` of a connection, the `type`, `group_id` and `edge_node_id` of an output)
and what is removed, then the changed entries
and lines. A change with more than 2000 lines to show cannot be applied there, unless it only removes an entry: make it on
**Connections**, **Outputs** or **Config**. **Apply** checks the change again and applies it as any [change from the browser](ui.md#check-apply-go-back); the version
note names the agent. **Reject** closes it. A proposal whose file has changed since is **outdated** and cannot be applied. If its
token was revoked or expired, or its maker is no longer an Engineer, the page says so and asks before it applies.

## What an agent cannot do

No tool applies, approves, rejects, rolls back or reloads; stores, reads or deletes a secret; creates a token or a user; writes to a
device; tests a connection that is not saved; or reads the sign-ins, the saved versions or the list of proposals.

## Risks

- **Prompt injection.** Device values and names, broker errors and the config itself can hold text written to steer an agent ("set the
  broker to ..."). Most such text comes in fields named `untrusted`, which asks the agent to treat it as data. That is a request, not
  a safeguard. The safeguards are that nothing changes without an Engineer, and the secret rule above. Read a proposal as a claim:
  look at the addresses, topic changes and removals before the reason.
- **Read access leaves the plant.** `get_config` shows broker addresses, user names of outputs and point lists with their addresses;
  `read_values`, `test_read` and `browse_source` show point addresses and live values; `list_outputs` and `get_status` show broker
  error texts, which may name the broker. `get_config`, `diagnose_connection`, `test_read` and `browse_source` do not return the
  connection settings, such as device addresses. With Read and propose, `check_change` shows any connection or output as written,
  device addresses and user names included. The AI client sends what it reads to its model provider. Decide whether that is allowed before you create a token.
  Passwords are not part of it: the config holds references only, and a URL with `user:password@` is
  [refused](config.md#secrets). `user:password@` in other text, such as an error of a broker, is removed from answers, but not a
  password with an unencoded `/`, `?`, `#` or space in it.
- **A token is a password.** Anyone who has it can do what the agent can, from any machine that reaches the UI.
- A compromised agent can use up its limits and fill the proposal list. Revoke its token.

## Logs

The journal and the Activity page record `agent-create`, `agent-revoke`, `agent-test-read`, `agent-browse`, `agent-check`,
`agent-propose`, `proposal-apply` and `proposal-reject`, with the agent or user. Refused tokens show as `agent-auth denied`, at most once a minute.
An `agent-check` or `agent-propose` entry holds no text of the request. The other read tools are not recorded.

`heptgon-ui` turns the log of its MCP library off (`info,rmcp=off`). Setting `RUST_LOG` replaces that filter: the library then writes
request lines again, and at `trace` whole requests, the reasons of proposals included. Keep `rmcp=off` in your value.
