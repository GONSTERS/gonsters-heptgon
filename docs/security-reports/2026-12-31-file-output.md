# Checks of the file output

- **What:** dependency scan after adding `parquet`, and tests of the S3 signature.
- **Version:** branch `phase-11/data`, unreleased.
- **How:** in the dev container, `cargo deny check` and `cargo audit --deny warnings` (514 crates).
  `cargo test -p heptgon-sink-file`, with `HEPTGON_TEST_S3_HOST` against `versitygw`.
- **Result:** none. `advisories ok, bans ok, licenses ok, sources ok`; `cargo audit` reported
  nothing; no `aws-lc` package in `Cargo.lock`.
- **Not checked:** AWS S3 itself. S3 over TLS (the TLS settings are those of the HTTPS output).
  No review of the `parquet` sources.
