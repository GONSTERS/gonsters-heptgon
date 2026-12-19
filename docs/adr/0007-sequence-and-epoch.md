# ADR-0007: Per-point sequence number and daemon epoch

- **Status:** Accepted (2026-12-19). Implemented in Phase 1 (`heptgon-core`). Persistence across restarts and queue interaction are verified in Phase 2.
- **Date:** 2026-12-19
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-D02 (`seq` in the canonical sample), FR-R03 (preserve per-point ordering and detect gaps by sequence), FR-R02 (duplicate tolerance), FR-S03 (Sparkplug has its own sequence). Related: ADR-0005, ADR-0006

## Problem

Consumers need to tell three things apart: a sample they have already seen (duplicate), a sample
that was lost between Heptgon and them (gap), and a restart of Heptgon (a discontinuity that
makes gaps unknowable). At-least-once delivery (FR-R02) makes duplicates normal, and the
overflow policy (FR-R01) makes drops possible, so both must be detectable.

A plain counter that restarts at 1 after every restart cannot do this on its own. Persisting
a counter for every point is not an option either: at 20,000 points a disk write per sample
is exactly what the durable queue is meant to avoid.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Global counter for the whole node | One number to keep | A gap on one point is invisible, and a busy point hides a quiet one. Fails FR-R03, which asks for per-point ordering. |
| Per-point counter, persisted on every sample | Continuous across restarts | A disk write per sample, no matter how slow the sink is. Rejected. |
| Per-point counter, persisted every N samples | Fewer writes | After a crash it has to skip ahead, so a real gap is hidden by the skip. Complex for little gain. |
| Per-point counter plus a random **epoch** that changes on every start | No persistence. Restarts are explicit. Cheap. | The sequence is not continuous across restarts, so a gap at the restart boundary cannot be measured. |
| Time-based epoch (start time) | Readable, orderable | Clock steps and unsynchronised clocks can repeat a value. |
| UUID epoch | Standard | 32 characters on every message instead of 16. |

## Decision

1. **Epoch (`ep`):** a random 64-bit value from the operating system's secure random source,
   generated once when `heptgond` starts, written as 16 lowercase hex digits. If the random
   source fails, the daemon refuses to start; it does not fall back to the clock. The chance
   of two starts sharing an epoch is about 2.7e-12 for 10,000 restarts of one node.
2. **Sequence (`seq`):** a per-point `u64` counter, starting at **1** in each epoch (0 is
   reserved to mean "none seen"), increasing by exactly 1 for each sample **that enters a sink
   queue**. It is assigned once, when the sample becomes publishable, **after** scaling,
   deadband and heartbeat suppression (Phase 2) and **before** the sample is copied to the sinks.
   - A gap in `seq` within one epoch therefore means loss after assignment (queue overflow,
     drop policy, a bug), never an intentional suppression by deadband.
   - Both sinks receive the **same** `seq` and `ep`, so a JSON consumer and a Sparkplug
     consumer can compare what they saw. `seq` is independent of the Sparkplug message
     sequence (0 to 255 per node), which is a separate counter owned by the Sparkplug sink.
3. **What a sample carries:** `ep` and `seq` are fixed at creation and stored with the sample in
   the durable queue (Phase 2). A sample replayed after a restart keeps its **original**
   epoch and sequence, and the sink publishes those values, not the current process's. The
   node status carries the **current** `ep` plus `started` (the start time), which orders
   epochs for a consumer.
4. **Consumer rules** (documented in the contract guide):
   - same `ep`, `seq` equal to the previous plus 1: in order;
   - same `ep`, `seq` jumps by more than 1: samples were lost;
   - same `ep`, `seq` less than or equal to one already seen: duplicate, drop it;
   - new `ep`: the producer restarted. The number of samples lost around the restart is unknown.
     Use `ts` to judge continuity.
   - the duplicate-detection key is `(ep, seq)`.
5. **Storage:** counters live in the per-point state of the pipeline (a vector indexed by
   point, not a map), 8 bytes each: 160 KB at 20,000 points. Nothing is persisted.
6. **Overflow:** a `u64` cannot overflow in practice (1,000 samples per second per point for
   285,000 years), but JavaScript consumers lose integer precision above 2^53. The
   implementation therefore uses a checked increment, and at 2^53 - 1 it logs an error and
   starts a new epoch for the process.

## Trade-offs and consequences

- A restart is visible but its cost in lost samples is not measurable from `seq`. Phase 2 reduces
  this: samples already in the durable queue survive the restart with their old epoch, so
  only samples that were never queued (the interval between the last queue write and the
  crash, FR-R05) are unaccounted for.
- Every JSON data message carries 24 extra bytes for `ep` (`,"ep":"9f3c2a1b4d5e6f70"`).
  This was a deliberate choice (Q-P1-4): a consumer can detect a restart from the message
  alone, without racing against the status topic.
- Assigning `seq` after deadband means a consumer cannot infer "the value did not change"
  from a gap; it must use the heartbeat messages for that (Phase 2).

## Compatibility and licensing impact

- Wire format: `seq` is an integer of at least 1 and `ep` a 16-digit hex string, as in ADR-0005.
- On-disk format (Phase 2): the queue record includes `ep` and `seq`. This is part of the
  buffer format ADR in Phase 2.
- New dependency: a secure random source. `rand` (already planned for jitter and the simulator)
  or `getrandom` directly, both MIT/Apache-2.0.

## Evidence

Phase 1 tests, reported at STOP GATE 1:
- property test: for any interleaving of points, each point's `seq` is strictly increasing
  by 1 and starts at 1;
- two pipeline instances never share an epoch across 100,000 generated starts;
- a counter at the 2^53 - 1 limit starts a new epoch instead of publishing a larger value;
- the end-to-end capture shows `seq` rising by 1 per point and a new `ep` after a daemon restart.

Phase 2 tests: restart with samples in the queue (original `ep` and `seq` preserved), overflow
with drop-oldest (a visible gap in `seq`), duplicate replay (dropped by `(ep, seq)`).
