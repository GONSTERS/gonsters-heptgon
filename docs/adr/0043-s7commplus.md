# ADR-0043: S7CommPlus is not added now

- **Status:** Accepted (maintainer, 2026-12-27)
- **Date:** 2026-12-27
- **Deciders:** maintainer (open)
- **Requirements:** FR-C06, FR-M07

## Problem

The `s7` connector speaks classic S7comm ([ADR-0018](0018-s7-client-library.md)): it reads data blocks with
standard access only. Blocks with optimized access, the default of TIA Portal for S7-1200 and
S7-1500, need the symbolic protocol S7CommPlus or OPC UA.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A: OPC UA and standard-access blocks (today) | works now, TLS, browse | OPC UA on S7 needs a runtime licence on the CPU (size to be checked with Siemens); standard access needs a change in the PLC project |
| B: own S7CommPlus client | Apache-2.0, read-only by construction | protocol known only by reverse engineering; no PLC to test with |
| C: the Rust crate `s7commplus` | rustls, symbolic access | LGPL-3.0-or-later; it can write to the PLC; one release (0.1.0) |
| D: a plugin around the C# driver `S7CommPlusDriver` | isolated process | LGPL-3.0; OpenSSL and .NET; its author calls it not for production |

## Decision

**A.** No S7CommPlus code now. Look again when a Siemens PLC is available to test with and a user
cannot use OPC UA or standard access. If then, B as far as reading goes, checked against the PLC. A
library that can write stays out of the daemon (FR-M07).

## Trade-offs and consequences

A user with optimized blocks and no OPC UA licence cannot connect without changing the PLC project.
The guide of the `s7` connector says how (8.4 refuses optimized blocks with the same advice).

## Compatibility and licensing impact

None. C or D would need an ADR for LGPL under [ADR-0003](0003-dependency-licence-policy.md).

## Evidence

Read on 2026-12-27, not built or run:
[lib.rs/crates/s7commplus](https://lib.rs/crates/s7commplus) (licence, write functions, tested
against PLCSIM Advanced for TLS and a physical PLC for the legacy path) and
[thomas-v2/S7CommPlusDriver](https://github.com/thomas-v2/S7CommPlusDriver) (LGPL-3.0, OpenSSL,
tested with an S7-1211 and PLCSIM). These are the authors' statements.
