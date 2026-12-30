# ADR-0012: Management API contract and metrics

- **Status:** Accepted 2026-12-20 (Phase 2 pull request approved at STOP GATE 2).
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-M04, FR-M05, FR-M06. Related: ADR-0010, ADR-0011, Q-P2-4, Q-P2-6

## Problem

Phase 1 has `/healthz` and `/v1/status`. Operators and `heptgonctl` also need readiness, per
connection and per sink detail, a read-only test read, the running config, a reload trigger and
metrics. The contract must stay stable, safe on a plant network, and testable.

## Decision

**Transport and auth (unchanged from Phase 1).** HTTP/1.1 on a loopback address only. Bearer token
from a `0600` file, compared in constant time. `/healthz` and `/readyz` need no token (they carry
no data beyond ok and the kinds of the checks; the names of the sinks need the token). Everything else needs the token. TLS and remote binds are
Phase 4 (Q-P2-4).

**Endpoints** (the machine readable contract is `schemas/api/openapi.yaml`, OpenAPI 3.1):

| Method and path | Auth | Meaning |
|---|---|---|
| `GET /healthz` | no | Process is alive. |
| `GET /readyz` | no | 200 when config loaded and every sink is connected **or** queueing with a writable queue; else 503. Body lists each check. A broker outage with a healthy queue is still ready (the node keeps its data), so a broker outage does not restart the container. |
| `GET /metrics` | yes | Prometheus text 0.0.4. |
| `GET /v1/status` | yes | Phase 1 summary. Sinks gain queue fields. Additive only. |
| `GET /v1/connections`, `GET /v1/connections/{id}` | yes | State, since, error code, counters, read errors by code, points by the quality of their last reading. |
| `POST /v1/connections/{id}/test-read` | yes | One read of up to 50 listed points through a **separate, temporary connector instance**. Nothing is published, queued or counted as data. At most one call per second per connection (else 429). Read-only: there is no write endpoint anywhere (FR-M07). |
| `GET /v1/connections/{id}/browse` | yes | 501 until a connector declares `browse` (Q-P2-6). 404 for an unknown id. |
| `GET /v1/connections/{id}/values` | yes | Last value, times and quality per point, paged (`q`, `offset`, `limit` 1 to 500). Includes readings a deadband suppressed. Not audited. |
| `GET /v1/sinks`, `GET /v1/sinks/{id}` | yes | Connected, counters, queue depth, bytes, oldest age, drops by reason, replaying. |
| `GET /v1/events` | yes | The newest 500 events (start, connection and sink state changes, reloads) with an id above `after`, plus the daemon epoch and time. Error codes only, never free text. Not audited. |
| `GET /v1/config` | yes | The running config as JSON. Passwords and every secret appear only as their reference (`${env:NAME}`), never resolved. |
| `POST /v1/config/check` | yes | What a reload of the YAML in the body would do; nothing is applied (FR-U05). 200 whenever the body was read, 413 above 1 MiB. |
| `POST /v1/reload` | yes | Same as SIGHUP (ADR-0011). 200 applied or unchanged, 422 invalid (diagnostics with path, line, column), 409 refused (node identity change) or another reload running, 500 a sink did not start (`reload_undone` if all was undone, else `internal`), 503 shutting down. |

**Errors.** Every non-2xx answer is JSON `{"error": "<short text>", "code": "<stable code>"}`.
Codes: `unauthorized`, `not_found`, `not_supported`, `rate_limited`, `invalid_request`,
`reload_invalid`, `reload_refused`, `reload_busy`, `reload_undone`, `source_error` (a test read could not reach or read the source; 502), `internal`. Error text never contains secrets,
credentials, or raw connector errors that could carry them.

**Versioning.** Paths under `/v1` change only additively (new fields, new endpoints). A breaking
change needs `/v2`. Clients ignore unknown fields.

**Audit (FR-M05).** Every API call that changes state or reads the source (`reload`, `test-read`)
and every SIGHUP reload writes one structured log event with target `audit`: `actor` (`signal`
or `token:<first 8 hex of SHA-256 of the token>`), `action`, `target`, `result`, and for reloads
`config_sha256_before` and `config_sha256_after`. The token itself is never logged. A separate
tamper-evident audit file is Phase 4.

**Metrics library.** Hand-written in a small dependency-free crate `heptgon-obs` (counters,
capped labelled counters, fixed bucket histogram, text encoder). The candidates
(`prometheus-client`, `metrics` + exporter) add dependencies and global state for a fixed,
small metric set that is rendered from snapshots at scrape time. If the metric set grows or a
second exposition format is needed, this is revisited.

**Metric set** (all names prefixed `heptgon_`; label values are configured ids or fixed enums;
**no per-point labels**, enforced by a test; `Counters` caps distinct label values at 32):

| Metric | Type | Labels |
|---|---|---|
| `connection_state` | gauge, 1 for the current state | `connection`, `state` |
| `connection_points` | gauge | `connection` |
| `connection_reads_total` | counter | `connection` |
| `connection_read_errors_total` | counter | `connection`, `code` |
| `connection_read_duration_seconds` | histogram | `connection` |
| `samples_total` | counter | `connection`, `quality` |
| `sink_connected` | gauge | `sink` |
| `sink_published_total`, `sink_acked_total`, `sink_rejected_total`, `sink_reconnects_total` | counter | `sink` |
| `sink_publish_duration_seconds` | histogram (hand-over to broker ack) | `sink` |
| `queue_depth`, `queue_bytes`, `queue_max_bytes`, `queue_oldest_age_seconds`, `queue_replaying` | gauge | `sink` |
| `queue_dropped_total` | counter | `sink`, `reason` |
| `queue_corrupt_records_total` | counter | `sink` |
| `uptime_seconds`, `process_resident_memory_bytes`, `build_info` | gauge | `version` on build_info |
| `config_reloads_total` | counter | `result` = ok or failed |

## Alternatives considered

- **Generate OpenAPI from code (`utoipa`).** More dependencies and macros. We keep a hand
  written file and a test that fails when router and file disagree on paths and methods.
- **`/readyz` requiring the token.** Orchestrators probe without credentials. Without the
  token the body holds no data beyond the kinds of the checks.
- **`test-read` through the running connector.** It would race with the scheduler and could
  disturb a connection with limited sessions. A separate temporary instance is isolated.

## Trade-offs and consequences

- `test-read` opens an extra session to the source. Sources with a strict session limit may
  refuse it, and the call then reports that. It is rate limited for that reason.
- Readiness stays true during a broker outage, so an orchestrator cannot use it to detect
  "no data reaching the broker". `sink_connected` and `queue_oldest_age_seconds` serve that.

## Compatibility and licensing impact

Additive over Phase 1. One new dependency for audit hashes (`sha2`, shared with ADR-0011). No
change to the JSON UNS contract.

## Evidence

Router test against `openapi.yaml`, auth tests for every endpoint, `test-read` read-only test,
metrics page test (names present, no per-point labels), reload tests (plan 2.7).
