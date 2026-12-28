# 2026-12-28: checks of the phase 9 work

**What:** automated checks while building phase 9 (fuzzing, Kafka, serial lines, directory sign-in).
Run during development by the maintainer with an AI assistant; not an independent audit.

**Version:** branch `phase-9/sso`, after release 1.3.0, not released.

## How and result

| Check | Command | Result |
|---|---|---|
| Dependency bans, licences, sources | `cargo deny check bans licenses sources` | ok |
| Lints | `cargo clippy --workspace --all-targets -- -D warnings` | ok |
| Fuzzing of the decoders of 17 connectors (ADR-0048) | `fuzz/run.sh`, 60 s per target, about 101 million runs | no findings |
| Directory sign-in against OpenLDAP | `testenv/ldap/run.sh` | passed |
| OpenID sign-in against Dex, and refusals of bad tokens | `testenv/oidc/run.sh` | passed |

## Not checked

`cargo audit` and `cargo deny check advisories`, CI, browser end-to-end tests, Active Directory,
Entra ID, Keycloak, an independent review or penetration test.
