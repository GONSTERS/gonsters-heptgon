# ADR-0039: File ingestion from one directory of the host

Status: accepted (2026-12-25)

## Context

FR-C08 asks for file ingestion. A path in the configuration would let whoever edits the
configuration (also through the web UI) publish the content of any file the daemon can read.

## Decision

The configuration names a file relative to one ingest directory. The directory comes from the
environment of the daemon (`HEPTGON_INGEST_DIR`, default `/var/lib/heptgon-ingest`). A symlink that
leaves it is refused, as is anything that is not a regular file. CSV: header and last complete
line, at most 64 KiB read at each end. JSON: at most 1 MiB.

## Consequences

One directory for all file connections. A CSV field cannot hold a line break.
