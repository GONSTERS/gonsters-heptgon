# ADR-0054: Notifications by webhook and e-mail, with our own SMTP client

- **Status:** Accepted
- **Date:** 2026-12-31
- **Deciders:** maintainer (plan of Phase 11), implementation
- **Requirements:** NFR-06

## Problem

Problems of the gateway are seen only in its pages, its log and Prometheus. A site without
monitoring needs to be told.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Alertmanager only | nothing to build | needs Prometheus and Alertmanager on every site |
| Webhook only | small | sites that have mail only are left out |
| Webhook and `lettre` | complete SMTP client | with rustls it brings `webpki-roots` (CDLA-Permissive-2.0), which `deny.toml` does not allow |
| Webhook and a small SMTP client of our own | no new dependency, same TLS as the outputs | we keep the code; only `AUTH PLAIN` |

## Decision

`node.notify` sends each problem to a webhook and by e-mail. The SMTP client is in
`crates/heptgond/src/smtp.rs`: implicit TLS or `STARTTLS`, `AUTH PLAIN`, nothing unprotected
except to this host. Addresses are checked by the config, and the text of a server never enters a log.

## Trade-offs and consequences

Servers that need `AUTH LOGIN` or OAuth2 do not work. Revisit if users report one.

## Compatibility and licensing impact

New optional keys under `node.notify`. No new external dependency.

## Evidence

Unit tests against a fake server in `smtp.rs`. Not tried with a real mail server or over TLS.
