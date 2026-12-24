# ADR-0032: UI login, roles and TLS

- **Status:** Accepted 2026-12-23 (Phase 6.0 stop gate)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-U02, FR-U09, FR-M05, NFR-06

## Problem

An Engineer in the UI decides what the gateway reads and where it publishes. The service is reached from other machines
on a plant network that often has no identity provider.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Share the daemon's API token | Nothing to build | One shared secret, no names in the audit, changes at each start |
| Rely on a reverse proxy | Any identity provider | Every user must build one before the first login |
| OpenID Connect | Central accounts | Needs a provider and network access; can be added later |
| **Local accounts with server-side sessions** | Works offline, names in the audit | Passwords to manage on each gateway |

## Decision

1. Accounts are created with `heptgon-ui user add`. No default account. Passwords have at least 12 characters and are
   stored as Argon2id hashes.
2. Roles: Viewer reads. Engineer also tests, edits, applies, rolls back, sets secrets, and manages agent tokens and
   proposals. The server checks the role on every request.
3. Sessions are random 256-bit ids kept in the server's memory; a restart signs everybody out. Cookie: `HttpOnly`,
   `SameSite=Strict`, `Secure` with TLS. End after 30 idle minutes or 12 hours.
4. State-changing requests need a matching `Origin`. The `Host` header must be on a configured list, against DNS rebinding.
5. Failed logins are slowed per account and address together, and per address for all accounts. Not per account alone: then
   anybody could lock an Engineer out. The answer does not tell whether the account exists.
6. Content security policy `default-src 'self'` with no inline script; no framing.
7. Default address is loopback. Any other address needs a certificate, or the service does not start. TLS 1.2 or 1.3 with
   rustls. `setup` can create a self-signed certificate and prints its SHA-256 fingerprint.

## Trade-offs and consequences

- A self-signed certificate causes a browser warning; the fingerprint lets the user check it once.
- No central accounts. OpenID Connect needs its own ADR.
- A stolen Engineer session can redirect published data. It cannot write to a device or read a secret.

## Compatibility and licensing impact

Candidates: `argon2` (MIT OR Apache-2.0), `rcgen` (MIT OR Apache-2.0), `tokio-rustls` (MIT OR Apache-2.0). `cargo deny`
and `cargo audit` decide in Phase 6.1.

## Evidence

crates.io, 2026-12-23: argon2 0.6.0, rcgen 0.14.12, tokio-rustls 0.26.6. No code yet.
