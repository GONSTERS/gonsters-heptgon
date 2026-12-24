# ADR-0011: Hot reload

- **Status:** Accepted 2026-12-20 (Phase 2 pull request approved at STOP GATE 2).
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-M03, FR-M01, FR-M02, FR-M05 (audit). Related: ADR-0008, ADR-0010

## Problem

Operators edit the config while the node runs. A bad edit must never stop publishing, and a
good edit should not disturb connections and sinks it does not touch.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Restart the whole process on any change | Simplest, always consistent | Drops every connection, republishes everything, brief gap in data |
| Watch the file and reload automatically | No command needed | A half-saved file or editor swap triggers reloads; surprising in production |
| **Explicit trigger (SIGHUP or `POST /v1/reload`), diff, apply changed parts** | Predictable, auditable, selective | More code than a restart |

## Decision

1. **Triggers:** `SIGHUP` and `POST /v1/reload` (also `heptgonctl reload`). No file watcher.
2. **Validate everything first.** Read the file, parse, resolve secrets, build the pipeline plan,
   check every sink URL, queue directory and limit. If anything fails, **nothing changes**:
   the old config keeps running, the error (YAML path, line, column; no secrets) is logged,
   returned to the caller and counted (`config_reload_total{result="failed"}`). This is the
   rollback.
3. **Diff by identity.** Connections and sinks match by `id`. Equal resolved config (secrets
   compared by value in memory, never hashed into logs) means untouched.
   - Added connection or sink: started.
   - Removed connection: stopped, its connection status published `stopped`. Retained messages
     of its points stay on the broker (known limitation, documented).
   - Changed connection: stopped and started with the new config. Points that exist in both
     keep their `seq` and `ep`. Meta is republished for changed points.
   - Changed sink: stopped (in-flight records stay un-acked in the queue), started again on
     the **same queue**. The new sink reconnects and delivers from the cursor.
   - Removed sink: stopped, queue directory left on disk and reported.
4. **Not reloadable, refused with a clear message (restart needed):** `node.id`,
   `node.enterprise`, `node.site`, `node.hierarchy`, `node.api.*`, state directory. They change
   topics, client ids or the listener.
5. **Apply order** after validation: stop the changed sinks, set up every changed and added sink,
   and only then start them, add connections, restart changed connections, and remove. If one sink
   cannot be set up, none of the new ones runs, the queue directories the reload created are
   removed, the changed sinks start again with the previous settings and the reload is reported
   failed. Connection starts cannot fail at apply time, because connect errors are runtime state,
   not start errors. Validation builds the TLS settings, so a bad CA file is found there.
   Two sinks on one queue directory are refused, and so is a sink that takes the directory
   another sink has open: swapping queue directories between sinks needs three reloads.
6. **One reload at a time.** A second request while one runs gets HTTP 409.
7. **Result and audit.** The reload returns and logs `{result, added, removed, restarted,
   unchanged, refused, errors}`. Each reload writes a structured audit event with the trigger
   (signal or token id), the SHA-256 of the file before and after (`sha2`, MIT OR Apache-2.0) and
   the result. Secrets and secret file contents are never part of it.
8. Log level and format are not reloadable in Phase 2.

## Trade-offs and consequences

- A changed connection loses at most one poll cycle of data while it restarts.
- A restarted sink re-sends its un-acked records (duplicates, ADR-0010).
- Removing a point leaves old retained messages on the broker. Clearing them means publishing
  empty retained payloads, which is a broker-side action we do not take implicitly.

## Compatibility and licensing impact

No wire or config-schema change. One new dependency, `sha2`. `/v1/reload` and the audit event
are added to the API contract (ADR-0012).

## Evidence

Plan 2.7 item 8: valid reload, invalid reload (rollback), node-identity change (refused), sink
change keeps the queue, reload under load with no gap in `seq`.
