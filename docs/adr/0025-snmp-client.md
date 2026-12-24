# ADR-0025: SNMP client: our own small GET-only client

- **Status:** Accepted 2026-12-23 (autonomous run; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06

## Decision

Own client that builds one PDU, `GetRequest`. SNMPv3 is the default: HMAC-SHA-256 (or SHA-1) authentication with optional
AES-128 privacy, from the RustCrypto crates `aes`, `hmac`, `sha1`, `sha2` already in the dependency tree (MIT or
Apache-2.0). Cipher feedback mode is a few lines of our own. **MD5, DES and noAuthNoPriv are not offered.** SNMPv2c is
available because much equipment has nothing else; its community travels in clear text.

A response is accepted only if it is at least as protected as the request. Existing SNMP crates were not adopted because a
general client also sends `SetRequest`.

## Consequences

**To review:** we implement protocol security ourselves (RFC 3414, 3826, 7860). It is tested with the RFC 3414 key
example, and against net-snmp at every security level including wrong passwords. It has had no independent security
audit. The MAC comparison does not exit early. No traps, no walks.
