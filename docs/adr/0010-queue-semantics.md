# ADR-0010: Queue semantics (ack, durability, overflow, corruption, replay)

- **Status:** Accepted 2026-12-20 (Phase 2 pull request approved at STOP GATE 2).
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-R01..FR-R05, FR-J05, FR-S06, NFR-04. Related: ADR-0006, ADR-0007, ADR-0009

## Problem

ADR-0009 fixes the storage engine. This ADR fixes what the queue promises: when a record may
be removed, what each fsync policy can lose, what happens at the limits and on damage, and how
replay interacts with live data. Every rule here has a test in the Phase 2 chaos suite.

## Alternatives considered

| Question | Options | Choice |
|---|---|---|
| When is a record removed | on publish call; on socket write; on broker ack | **On broker ack** (PUBACK for QoS 1). QoS 0 has no ack, so it is removed when handed to the socket and documented as lossy. |
| Live data during a backlog drain | live bypasses the backlog (two lanes); one strict FIFO | **One strict FIFO.** Two lanes let a live sample overtake older samples of the same point, which breaks FR-R03 (per-point order) and needs random-access acks. The cost is live latency while a backlog drains; it is measured and shown as a metric. |
| Overflow default | drop-oldest silently; drop-newest silently; no default | **No default.** The config must name `drop_oldest` or `drop_newest` (Q-P2-2). |
| Corrupt record | stop and refuse to start; skip the record; discard the segment | **Skip the record**, keep reading. A bad segment header skips that segment. Count and report it. Never panic. |
| Enqueue when the writer is slow | block the pipeline; drop | **Never block connectors.** A bounded in-memory buffer feeds the writer thread. Overflow of that buffer is a counted drop (`memory_full`). |

## Decision

### 1. Record and identity
A queue record holds one canonical sample (point id, value, quality, `ts`, `tsrc`, `ets`) and its
`seq` and `ep` (ADR-0007). Records are appended in arrival order, which gives per-point order
(one FIFO per sink, FR-R03). A record keeps its original `ep`, `seq` and times for its whole
life, including across restarts.

### 2. Ack and removal
- The delivery loop reads from the head, publishes up to `inflight` records (default 32), and
  waits for acks. The cursor moves only over the **contiguous prefix** of acked records and is
  persisted after each ack batch. A crash with records published but not acked re-sends them
  (at-least-once, FR-R02). Duplicates carry the same `(ep, seq)`.
- A record that cannot be published (connection down) stays at the head. Nothing is skipped to
  reach later records.
- On a broker restart or reconnect, every un-acked in-flight record is republished first.
- A publish that has no PUBACK after 30 seconds ends the connection (the will is published), so
  that it is sent again after the reconnect. Without this a broker that stays silent about one
  publish, and otherwise keeps the connection, stops the queue for good (added 2026-12-28, found
  with AWS IoT Core).

### 3. Replay flag (completes ADR-0006 rule 2)
A record is published with `replay:true`, non-retained, if any of these holds:
1. its `ep` differs from the running process epoch (recovered from disk);
2. it was enqueued while the sink was not connected;
3. a publish of it was attempted before and not acked.

Otherwise it is live (`replay:false`, retained if the sink retains). A live sample that was
queued behind a backlog is still live when its turn comes, so the retained state ends on the
newest value without extra messages. The rule uses no timestamp comparison.

### 4. Replay rate limit
`replay_max_msgs_per_s` (default 10000 since 1.0.1, 1000 before; `0` = unlimited) limits **replay-flagged** records only.
Live records are never rate limited. Because the FIFO is strict, a live record waits for the
replay records in front of it. Metrics `queue_oldest_age_seconds` and `queue_depth` show this.
If live latency during drains proves unacceptable at STOP GATE 2, a per-sink option for a
separate lane is the fallback.

### 5. Retained refresh after drain (ADR-0006 rule 5)
When the head moves from replay records to a point's live records, or the queue becomes empty,
the sink publishes the **newest delivered sample of each point whose last delivery was a replay
record** once more as retained with `replay:false`. Points whose newest delivery was already
live get no refresh. This replaces the "skip if a live sample went out" wording in ADR-0006 with
the same effect and is edited there.

**Changed 2026-12-29 (1.3.1):** records that an earlier run of the process queued get no refresh.
A warm standby may have published newer state while the gateway was down, and the refresh would
replace it with older values marked as live. The first reads of the new run set the retained state.
A gateway that was only cut off from the broker still refreshes: its values are its latest reads, and
a standby that took over meanwhile can be overwritten until the next read of each point. The sink
cannot know that it has a standby, so the operator says so: `retained_refresh: false` publishes no
value again after a reconnect. A new value is retained as before.

### 6. Durability (FR-R05)
`fsync: always | interval(ms) | never`, default `interval(1000)` (Q-P2-3).

| Policy | Process kill (`kill -9`) | Power cut or kernel crash |
|---|---|---|
| `always` | loses nothing acknowledged to the pipeline | loses nothing |
| `interval(ms)` | loses nothing | loses up to `ms` of records and possibly a cursor update (duplicates) |
| `never` | loses nothing | loses whatever the OS had not flushed |

"Acknowledged to the pipeline" means the append returned. Cursor loss never loses data, it only
re-delivers. Segment creation and deletion sync the directory (except under `never`).
An explicit `sync()` is a barrier under every policy: all segments written since the last
sync and the directory entries are flushed. When the queue drains to empty the cursor is
written **before** the last segment is deleted, because the next id then lives only in the
cursor and must not be reused after a crash.

### 7. Limits and overflow (FR-R01)
`max_bytes` (default 256 MiB) and `max_age` (default 24 h) per sink.
- `drop_oldest`: delete whole oldest segments (acked or not) until under the limit. Dropped
  records are counted by reason (`size`, `age`) and leave a visible `seq` hole.
- `drop_newest`: reject new records with reason `full`. Existing data is kept.
- Both emit an event (rate limited to one per 10 s per reason) and bump
  `queue_dropped_total{reason}`.
- Age is checked per record from the record timestamp `ets`: the head advances past records
  older than `max_age` and a segment file is deleted once the head has left it. Disk space is
  therefore released at segment granularity, the limit itself is exact.

### 8. Disk full and I/O errors
A failed write marks the queue `degraded`: new records are dropped with reason `io_error` (or,
under `drop_oldest`, one oldest segment is freed and the write retried once). The error is
surfaced in `/readyz`, metrics and an event. The daemon keeps running and keeps publishing what
is already queued. When writes succeed again the state clears. Never a panic.

### 9. Corruption and recovery (FR-R04)
On open: scan the last segment and truncate it at the first bad frame (a torn tail; a damaged
frame in the middle of the open segment therefore also costs the records after it). For earlier segments the reader verifies
each record's CRC as it reads. A bad record is skipped (`queue_corrupt_records_total`), a bad
segment header skips the segment, an unreadable cursor restarts from the oldest segment
(duplicates, not loss). The first corruption of a run logs once with the segment name.

### 10. Isolation
One queue directory per sink id under `state_dir/queues/{sink_id}`. Sinks never share files
(FR-S06). Removing a sink from the config leaves its directory untouched and reported; it is
never deleted automatically.

## Trade-offs and consequences

- Strict FIFO means a long outage followed by a rate-limited drain delays live data. The
  limit and the metric make the trade visible; the default is high (1000/s).
- At-least-once means consumers must tolerate duplicates (already in the contract guide).
- `drop_oldest` can drop un-acked data; that is its purpose and it is reported.
- Skipping corrupt records favours availability over completeness, with a counter so it is
  never silent.

## Compatibility and licensing impact

No wire change beyond ADR-0006 semantics now actually produced. New config keys under each
sink: `queue.{dir, max_bytes, max_age, overflow, fsync, inflight, replay_max_msgs_per_s}`.
On-disk queue format v1 (ADR-0009). No new dependency.

## Evidence

Crash tests (`crates/heptgon-buffer/src/crash.rs`): a simulated storage logs every operation;
for every prefix of the log and every byte offset inside every append, the files after a
process kill and after three kinds of power loss are rebuilt, the queue is reopened and
checked (no fabricated record, no acknowledged record lost, ids never reused, queue still
works). 67,042 operation-boundary and 129,664 byte-offset states pass, for `always`,
`interval` and `never`. Deliberately removing the fsync on append makes them fail.
The rest is produced by the Phase 2 chaos suite (plan 2.7): outage, `kill -9`, mid-replay kill,
overflow, disk full, corrupt segment, crash at every write offset. Results are recorded in the
STOP GATE 2 report.
