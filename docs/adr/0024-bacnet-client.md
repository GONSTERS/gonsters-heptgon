# ADR-0024: BACnet/IP client: our own small read-only client

- **Status:** Accepted 2026-12-23 (autonomous run; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06

## Decision

Own client over UDP that builds two services: `ReadPropertyMultiple` for present value and status flags, and `ReadProperty`
of the device identifier as a reachability probe. No write, device control, time or file service exists. Each request is
sent at most twice; answers are matched by invoke id. No existing Rust crate was surveyed in depth.

Status flags become quality: fault is `bad`; out-of-service and overridden are `uncertain`.

## Consequences

A device without `ReadPropertyMultiple` is not supported. No BBMD, broadcast discovery, segmentation, routed MS/TP devices
or BACnet/SC. One request per object. Simulator only. BACnet/IP has no security: isolate the building network.
