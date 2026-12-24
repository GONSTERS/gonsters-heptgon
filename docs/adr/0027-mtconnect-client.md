# ADR-0027: MTConnect client: GET `current` with `hyper` and `roxmltree`

- **Status:** Accepted 2026-12-23 (autonomous run; to be reviewed)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-C09, FR-C05, FR-M07, NFR-06

## Decision

One request, `GET /current` or `GET /{device}/current`, over `hyper` (already used by the management API). XML is read
with `roxmltree` (MIT or Apache-2.0), which refuses document type definitions, so entity expansion attacks do not apply.
Responses over 8 MiB are refused, redirects are not followed, and the device name is one checked path segment.

## Consequences

No `sample` streaming, no assets, no HTTPS or authentication. Every scan downloads the whole document and opens a TCP
connection.
