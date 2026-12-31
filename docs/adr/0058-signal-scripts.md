# ADR-0058: Signal scripts in an own language

- **Status:** Accepted
- **Date:** 2026-12-31
- **Deciders:** maintainer
- **Requirements:** FR-D07, NFR-06

## Problem

Users want to write their own algorithm from input signals to an output value, in the web page. An
expression (ADR-0037) has no variables, branches or memory.

## Decision

The expression grammar gets `let`, `state`, `if`/`else` and `fn`, with an own parser and
interpreter in `heptgon-config`. A script is a function: named inputs, one value. No loops, a
function calls only functions above it, and length, tree height and operations per run are limited,
so every run ends. The interpreter has nothing that reaches files, the network or the system.

Running scripts is off until `node.allow_scripts` is true in the config file. The web service
refuses a check or apply that turns it on.

## Alternatives

- **Rhai** (the phase plan): rejected. It always depends on `smartstring`, which is MPL-2.0+; the
  maintainer chose no new dependency over a licence exception.
- **WebAssembly or the processor programs (FR-D14):** code cannot be written in the web page.

## Consequences

- No strings, arrays or loops. A moving window stays the job of `filter` and `aggregate`.
- We maintain the parser and interpreter.
- `state` is in memory: it starts again on a restart or a reload of the connection.
- The role that edits points is the one that edits scripts; the right that is separate is the switch
  on the gateway.
