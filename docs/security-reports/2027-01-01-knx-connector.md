# Review of the KNX connector

- **What:** review of a new parser of network data and a new outgoing frame set.
- **Version:** branch `phase-11/protocols`, unreleased.
- **How:** `cargo test -p heptgon-connector-knx` (a test interface over UDP, random bytes into the
  parsers), `cargo clippy -- -D warnings`, and a read of `frame.rs` for frames that write.
- **Result:** no findings. Parsers use checked slices; the workspace forbids `unsafe`. The only
  telegram the connector can put on the bus is `GroupValueRead`, and only with `read_at_start`.
- **Not checked:** no coverage-guided fuzzing run (the target `knx` was added), no real interface or
  bus. KNXnet/IP has no authentication: a host on the network can send false values.
