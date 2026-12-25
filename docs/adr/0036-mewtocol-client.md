# ADR-0036: Own read-only client for Panasonic MEWTOCOL-COM

Status: accepted (2026-12-25)

## Context

Phase 5.5 lists Panasonic. FP PLCs speak MEWTOCOL-COM, an ASCII protocol, on serial ports and over
TCP.

## Decision

Own client with two commands, `RD` and `RCC`, over TCP. Frames follow Panasonic's "MEWTOCOL
Communication User's Manual" (WUME-MEWCP-03). Only the `%` header is used (118 characters, so 27
words for each read): it needs no multiple frame handling and works with units that lack `<`.

## Consequences

The crate can build no write or control command. No compatibility with a real device is claimed.
