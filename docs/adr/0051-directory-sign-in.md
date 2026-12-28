# ADR-0051: Sign-in with a directory (LDAP) or an OpenID provider

- **Status:** Accepted
- **Date:** 2026-12-28
- **Deciders:** maintainer (asked for OIDC/LDAP); details decided while building
- **Requirements:** FR-U02, FR-U09

## Problem

Plants want people to use the account they already have. Local accounts (ADR-0032) must keep working
when the directory cannot be reached.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Bind as the person, read their groups | no service account, nothing secret stored | the server must let people read their own entry |
| Service account searches, then binds | works when names are not predictable | one more secret to store and rotate |
| Reverse proxy does the sign-in | no code here | needs a proxy; roles would rest on headers |

## Decision

`ldap3` with rustls (ring). The same login form. A name of the users file is never asked of the
directory. Otherwise: simple bind as `user_dn`, one subtree search that must find exactly one entry,
role from `group_attribute` (`engineers` wins over `viewers`, no group is refused). Passwords go over
TLS only, except to loopback. An empty password is refused before asking. Failed attempts count in
the same limiter; a directory that cannot be asked does not count. The session name is `ldap:<name>`,
which no local account can have.

## Trade-offs and consequences

- The role is fixed until the session ends (at most 12 hours). Disabling a person in the directory
  does not end a running session.
- A wrong password of a local name and of a directory name take different times, so timing may show
  which names are local accounts.
- No agent tokens for directory accounts: a token must end with its owner, and the UI cannot see that
  a directory account is gone.
- No nested groups, no referrals, one server.

### OpenID Connect

Authorization code with PKCE (S256), written on the HTTPS client the UI already has. The
`openidconnect` crate was not used: it brings `rsa`, which has an open advisory. The ID token is taken
from the token endpoint over TLS, so its signature is not checked (OpenID Connect Core 3.1.3.7);
`iss`, `aud`/`azp`, `exp` and `nonce` are. `state` is kept in memory for 10 minutes, works once and
must come back with the cookie of the browser that started (`SameSite=Lax`). Pending sign-ins are
limited to 20 per address and 1000 in all. No UserInfo call, no refresh token, no logout at the
provider.

## Compatibility and licensing impact

New optional `sso.ldap` and `sso.oidc` in the settings of `heptgon-ui`; without it nothing changes. `ldap3` 0.12 is
MIT/Apache-2.0; `cargo deny check bans licenses sources` passes.

## Evidence

`sh testenv/ldap/run.sh` (OpenLDAP, `osixia/openldap:1.5.0`): plain loopback, StartTLS and LDAPS;
engineer, viewer, no group, wrong password, unknown name; a certificate of another authority is
refused; a session through the web server cannot change a password or create a token. Active
Directory was not tested.

`sh testenv/oidc/run.sh` (Dex v2.41.1, mock connector): a whole sign-in. The same file tests wrong
`nonce`, `aud`, `iss`, `exp` and group, a reused `state` and another browser against a provider in the
test. Entra ID and Keycloak were not tested.
