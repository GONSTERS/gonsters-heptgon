# Check: e-mail notification against a real mail server (2027-01-01)

Scope: `crates/heptgond/src/smtp.rs` against Mailpit (`axllent/mailpit:latest`, a temporary container),
three times: no TLS, `STARTTLS` required with login, TLS from the first byte with login. The mail
server certificate was signed by a throw-away CA given as `ca_file`.

Command, per mode:
`HEPTGON_SMTP_TEST="<plain|starttls|tls> <host> 1025 [ca.pem]" cargo test -p heptgond --bins a_real_server -- --ignored`

Result: passed in all three; each mail arrived once. No findings.

Not checked: a public provider, `AUTH` methods other than `PLAIN`, a certificate that must be refused
(covered by the TLS code shared with webhooks, not run here).
