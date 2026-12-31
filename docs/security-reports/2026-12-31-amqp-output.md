# Checks of the AMQP output

- **What:** dependency scan after adding `lapin`, and a test of its TLS check.
- **Version:** branch `phase-11/data`, unreleased.
- **How:** in the dev container, `cargo deny check` and `cargo audit --deny warnings`.
  `cargo test -p heptgon-sink-amqp` with `HEPTGON_TEST_AMQP_HOST` against RabbitMQ 4, with
  `HEPTGON_TEST_AMQP_CA` set to the test CA and then to the system bundle.
- **Result:** none. `advisories ok, bans ok, licenses ok, sources ok`; `cargo audit` reported
  nothing; no `aws-lc` package in `Cargo.lock`. A CA that did not sign the certificate was refused.
- **Not checked:** no review of the `lapin` sources. A wrong host name in the certificate.
