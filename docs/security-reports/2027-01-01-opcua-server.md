# Checks of the OPC UA server output

- **What:** dependency scan after enabling the server of `async-opcua`, and tests of the refusals.
- **Version:** branch `phase-11/protocols`, unreleased.
- **How:** in the dev container, `cargo deny check`, `cargo audit --deny warnings`,
  `cargo test -p heptgon-sink-opcua` (a real client of the same library), and a start of
  `heptgond` with the output and a self-signed certificate.
- **Result:** no findings. `advisories ok, bans ok, licenses ok, sources ok`; `cargo audit` exit 0.
  A write by a client was refused, a wrong password got no session, and only `Basic256Sha256`
  with signing and encryption is offered.
- **By design, to know:** the server accepts any client certificate (the password says who the
  client is), and the library logs a warning about it. It listens on the address of the `url`,
  which is normally not localhost.
- **Not checked:** no review of the `async-opcua` sources, no fuzzing of the server, no other OPC UA
  client, no limit test of sessions and subscriptions beyond the defaults of the library, no
  lock-out after repeated wrong passwords.
