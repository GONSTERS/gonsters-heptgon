# ADR-0035: Own read-only client for Keyence Host Link

Status: accepted (2026-12-25)

## Context

Phase 5.5 lists Keyence KV. KV PLCs without the MC protocol or EtherNet/IP options speak Host Link,
a line based ASCII protocol. It was skipped in December 2026 because no independent implementation
was known to check frames against.

## Decision

Own client, one command: `RDS`. TCP only. The frame format was compared with the source of an
independent MIT client; it is not a dependency and was not run.

## Consequences

The crate can build no write or control command. No compatibility with a real device is claimed.
Text is left out until the byte order in a word is verified.
