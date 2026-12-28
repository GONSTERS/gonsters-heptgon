# 2026-12-28: checks of the phase 9 work

**What:** automated checks while building phase 9 (fuzzing, Kafka, serial lines, directory sign-in).
Run during development by the maintainer with an AI assistant; not an independent audit.

**Version:** branch `phase-9/sso` up to commit `ac19925`, after release 1.2.0 (the version in the files is 1.3.0),
not released.

## How and result

| Check | Command | Result |
|---|---|---|
| Known vulnerabilities in dependencies | `cargo audit --deny warnings` (cargo-audit 0.23.0, 1695 advisories, 491 crates) | ok, with the ignore listed in [SECURITY.md](../../SECURITY.md) |
| Advisories, bans, licences, sources | `cargo deny check` (cargo-deny 0.22.3) | first run failed, see below; ok after the fix |
| Lints | `cargo clippy --workspace --all-targets -- -D warnings` | ok |
| Fuzzing of the decoders of 17 connectors (ADR-0048) | `fuzz/run.sh`, 60 s per target, about 101 million runs | no findings |
| Directory sign-in against OpenLDAP | `testenv/ldap/run.sh` | passed |
| OpenID sign-in against Dex, and refusals of bad tokens | `testenv/oidc/run.sh` | passed |

## Finding

`cargo deny` failed on RUSTSEC-2026-0543: `chrono` is unmaintained. This is not a vulnerability. The
advisory is refused for direct dependencies only, and the new Kafka output had added `chrono` as one.
It now takes `chrono` from `rskafka`; `chrono` stays in the build through `rskafka` and `async-opcua`.
`deny.toml` is unchanged. Checked after the change: `cargo deny check advisories`, `cargo audit`,
clippy, and one record sent to Apache Kafka 4.1.0 (plain listener) with the right time stamp.

## Not checked

CI, browser end-to-end tests, Active Directory,
Entra ID, Keycloak, an independent review or penetration test.
