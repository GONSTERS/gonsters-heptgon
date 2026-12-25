# ADR-0038: HTTP polling with hyper, GET only

Status: accepted (2026-12-25)

## Context

FR-C08 asks for HTTP polling.

## Decision

Use `hyper`, `rustls` and `serde_json`, which the workspace already ships. One `GET` of a
configured URL for each scan; a point address is a JSON Pointer (RFC 6901). No redirects, at most
1 MiB, certificates always checked, credentials only over `https` and only as secret references.

## Consequences

The connector can reach any host that the configuration names, so whoever writes the configuration
decides where it connects. There is no `POST`, no paging and no connection reuse.
