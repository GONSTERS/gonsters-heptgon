# Checks of the SQL Server output and its driver

- **What:** dependency scan for the new `tiberius` driver (ADR-0055), and a test of its TLS check.
- **Version:** branch `phase-11/data`, unreleased.
- **How:** in the dev container, `cargo deny check` (cargo-deny 0.22.3) and
  `cargo audit --deny warnings` (cargo-audit 0.23.0, 1720 advisories, 501 crates).
  `cargo test -p heptgon-sink-mssql` with `HEPTGON_TEST_MSSQL_HOST` against SQL Server 2022, with
  `HEPTGON_TEST_MSSQL_CA` set to the test CA and then to the system bundle.
- **Result:** none. `advisories ok, bans ok, licenses ok, sources ok`; `cargo audit` reported
  nothing. `Cargo.lock` has no `aws-lc` package. A certificate from a CA that was not trusted was
  refused.
- **Not checked:** the source of `tiberius` was not reviewed beyond the patched lines. No fuzzing of
  the TDS decoder. Azure SQL and a certificate with a wrong host name were not tried.
