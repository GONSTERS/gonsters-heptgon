# ADR-0046: Custom code over many signals runs as a processor plugin

- **Status:** Accepted
- **Date:** 2026-12-28
- **Deciders:** maintainer
- **Requirements:** FR-D14, FR-C05, FR-M07

## Problem

Users want their own calculations over several signals, beyond expressions, aggregates and filters.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. Separate process over the plugin protocol | any language; a crash stays outside `heptgond` | a process to install |
| B. Embedded script language | simple to deploy | new dependency; only small calculations; runs inside the daemon |
| C. WebAssembly | sandboxed, bounded | large dependency; users must compile |

## Decision

A. The protocol of ADR-0041 gets `Process`, `HelloReply.process` and `ConfigureRequest.inputs`, all
additive. A processor belongs to a connection; its outputs are derived points of it, so names,
cycles, sinks and the API need nothing new. The daemon enforces quality: a bad input means no call,
an uncertain input caps the outputs. Code is not accepted from the UI or an agent: a config can only
name a program that an administrator installed in the plugin directory.

## Trade-offs and consequences

A processor sees one value per input per interval, not every change. It is as trusted as the daemon;
a sandbox is still a later decision. Secrets are not passed to processors.

## Compatibility and licensing impact

New optional config block `processors`. No change of JSON UNS or Sparkplug B. No new dependency in
the daemon.

## Evidence

`cargo test -p heptgon-plugin-sample` (host and sample processor: values, quality, exit, hang, wrong
count, not finite), and a run of `heptgond` with the Rust sample and the Python example.
