# ADR-0033: MCP server for AI agents

- **Status:** Accepted 2026-12-23 (Phase 6.0 stop gate)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-A01, FR-A02, FR-A03, FR-A04, FR-M07

## Problem

AI agents should diagnose the gateway and prepare config changes. An agent can be wrong, and text from devices and
brokers can contain instructions aimed at it.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Give agents the REST API | Nothing to build | The API token can reload and test any address; no names, no approval |
| Local process over stdio | No network port | The agent must run on the gateway |
| **Streamable HTTP inside `heptgon-ui`** | Same TLS, audit and approval screen as the UI | The UI package is needed for MCP |

## Decision

1. Endpoint `/mcp`, off by default, built with the official Rust SDK `rmcp`.
2. One token per agent with name, scope (`read` or `read and propose`) and expiry; stored hashed, shown once, revocable.
3. Tools are the list in section 9 of the design. There is no tool to apply, approve, roll back, reload, store a secret or
   write to a device. A test compares the tool list with a fixed list.
4. A proposal stores the change, the reason and the hash of the config it was made for. Applying it is a UI action of an
   Engineer and runs through the normal check and diff. If the hash no longer matches, it must be checked again.
5. Test read and browse work on saved connections only, so an agent cannot make the gateway contact a new address.
6. Values, names and error texts from outside are returned in separate fields marked as untrusted. This lowers the risk of
   prompt injection and does not remove it; point 3 is the safeguard.
7. Limits per token: calls per minute, answer size, open proposals.

## Trade-offs and consequences

- An Engineer can approve a bad proposal. The diff shows changed broker addresses and removed connections first.
- Read scope shows the config, including addresses in the plant network, to the agent and its model provider. The screen
  that creates a token says so.

## How the endpoint is protected

`/mcp` is outside the browser session and the CSRF check. In this order:

1. Connections: the limits of the UI server (1,024, 64 per client that is not loopback, time limits for TLS and headers).
2. `Host` must be one of `hosts` (against DNS rebinding). An `Origin`, sent by browsers only, must be this server, also on
   `GET`. Every other route still requires `Origin` on writes.
3. Without TLS only a loopback client gets in. A reverse proxy on the gateway makes every client look local, so it must
   do TLS itself.
4. `Authorization: Bearer <agent token>`, checked on every request (no sessions), so a revoked or expired token fails on
   the next call. The cookie is never used. The token is also refused once the Engineer who made it is removed or is no
   longer an Engineer.
5. 60 requests a minute per agent, handshake included.
6. Only then the body is read: at most 64 KiB within 30 seconds. A call ends after 120 seconds. A string id of more than 128 bytes or
   with control characters is refused.
7. `rmcp` writes the id of a request into its log lines as it is, so the default filter is `info,rmcp=off` and `/mcp`
   logs its refusals itself, without text of the request. A refused token is audited, at most once a minute.

The token and cookie headers are removed before `rmcp` sees the request.

## Compatibility and licensing impact

`rmcp` is Apache-2.0, without default features: `server` and `transport-streamable-http-server` (no macros, stdio or
client). The tests add its `client` and reqwest transport as a development dependency, without TLS. `cargo deny` passes
without a new exception or a change to `deny.toml`.

## Evidence

crates.io, 2026-12-23: rmcp 3.17.0, minimum Rust 1.88.

Phase 6.3, 2026-12-25, rmcp 3.17.0 on Rust 1.100.1, read in the crate sources and tested in `tests/mcp.rs`:

- Stateless with `legacy_session_mode(false)` and `NeverSessionManager`: `GET` and `DELETE` answer 405.
- `subscriptions/listen` is refused because `ServerHandler` accepts no filter, so no stream stays open.
- `rmcp` checks `Host` only against loopback names by default; that check is off because the server's own runs first.
- `just deny` and `just audit` pass.
