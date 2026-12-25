# ADR-0041: Out-of-process plugins over gRPC

- Status: accepted
- Date: 2026-12-25
- Requirements: FR-C07, FR-C05, FR-M07

## Context

Some drivers are too large or too risky to link into the daemon.

## Decision

- Protocol `heptgon.plugin.v1`, gRPC (`tonic`), no write call. The `.proto` is compiled by
  `protox`, so no `protoc` is needed.
- The daemon listens on a socket (mode 0600, private directory), starts the program, and accepts
  only the process it started (`SO_PEERCRED`). The daemon is the gRPC client.
- Programs run only from one plugin directory, with ownership and mode checks and an optional hash.
  The config can be edited through the API, so an arbitrary path would let an editor run any
  program on the host.
- No sandbox beyond the operating system in the experimental release.
- Restart and backoff are the connector supervisor's: each connect starts a new process.

## Consequences

A plugin is as trusted as the daemon. A sandbox (own user, seccomp) needs a later decision. New
dependencies: `tonic`, `tonic-prost`, `protox` (build only), `tower`, `tokio-stream`.
