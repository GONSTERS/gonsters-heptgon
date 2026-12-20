# ADR-0006: Replay and retained state

- **Status:** Accepted (2026-12-19). The encoder-level rules are implemented and tested in Phase 1. The queue behaviour is implemented in Phase 2 and this ADR is re-checked against the chaos-test results at STOP GATE 2.
- **Date:** 2026-12-19
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-J05, FR-S05, FR-R02, FR-R03; risk "Retained state vs replay" in PRD section 13. Related: ADR-0005, ADR-0007

## Problem

The JSON sink retains the current value of every point, so a new subscriber gets the present
state immediately. After a broker outage or a restart, the durable queue (Phase 2) replays
samples that are hours old. If a replayed sample were published as a retained message, it would
overwrite the broker's current state with an old value, and every new subscriber would see a
stale value as if it were current. FR-J05 forbids this and asks us to define the topic or
retention policy and to test the ordering.

Delivery is at-least-once (FR-R02), so duplicates are expected and must be tolerable.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Publish replay retained when its timestamp is newer than the last retained one | Simple to describe | Relies on timestamps, which jump (PLC clock resets, NTP steps). A bad clock freezes the retained state, or lets old data win. Rejected. |
| Never use retained at all | No overwrite risk | Loses the main UNS benefit: current state on subscribe. Rejected. |
| **Same topic, replay flagged and never retained** | One subscription for all consumers. Matches the Sparkplug `is_historical` idea. The retained message is always live state. | A consumer that ignores `replay` takes historical values for current ones while a backlog drains. |
| Separate `.../replay/{point_path}` branch | A naive consumer on `data` never sees history | Every historian must subscribe to two branches and merge them. Adds a branch to the PRD topic pattern. |

## Decision

1. **Replayed samples are always published non-retained**, with `"replay": true`, on the
   normal `data` topic (decision C6, accepted 2026-12-17). The sink derives
   `retain = !replay && retain_enabled`, in one place, so it cannot be bypassed per message.
2. **`replay` is decided by the queue, not inferred from timestamps.** A sample is a replay if it
   was not delivered on its first attempt in the process that created it: it was produced while
   the sink was disconnected, or it was recovered from disk after a restart. The flag travels
   with the sample in the sink's delivery record. Timestamps are never compared to decide it.
   In Phase 1 there is no queue, so `replay` is always `false`.
3. **Original identity is preserved.** A replayed sample keeps its original `ts`, `ets`,
   `seq` and `ep` (ADR-0007), including the epoch of the earlier process, so consumers can
   drop duplicates by `(ep, seq)`.
4. **Per-point order is preserved.** Within a point, replayed samples are published oldest
   first. Samples of different points may interleave.
5. **Retained state is refreshed after recovery.** When the delivery head moves from replay
   records to live records of a point (or the queue empties), the sink publishes **the newest
   delivered sample of each point whose last delivery was a replay record** once more as
   retained, with `replay: false`. This is the current state, and it repairs the retained
   message that still holds the pre-outage value. That sample is therefore delivered twice
   (once as history, once as state); consumers dedupe by `(ep, seq)`. Points whose newest
   delivery was already live get no refresh. (Reworded 2026-12-20 by ADR-0010 section 5.)
   Live samples that arrive during a drain wait in the same FIFO behind the backlog, so per-point
   order is strict (ADR-0010); they are published retained when their turn comes.
6. **Bad quality is retained like any live sample.** A `comm_failure` state is current state, and
   it must reach new subscribers.
7. **On every reconnect to the broker** the sink republishes the latest known sample of each
   point as retained live state (ADR-0005, section 6), because a restarted broker may have
   dropped its retained messages.
8. **Gaps are visible.** Anything the queue drops (overflow policy, FR-R01) leaves a hole in
   `seq` within an epoch (ADR-0007), and the drop is counted as a metric and an event.

## Trade-offs and consequences

- **Known hazard:** while a backlog drains, `replay:true` messages arrive on the same topic as
  live data. A consumer that ignores `replay` will briefly show history as current. This is
  documented as a mandatory consumer rule in the contract guide ("always check `replay`").
  If this proves too hard on consumers, the separate-branch option can be added later behind a
  sink setting without changing the rules above. The decision is revisited at STOP GATE 2,
  once real replay behaviour has been measured.
- The duplicate of the newest backlog sample (rule 5) costs one extra message per point per
  recovery and keeps the rules free of timestamp comparisons.
- The sink holds a latest-sample cache (one entry per point, so a few MB at 20,000 points).
- Rules 2 to 5 need the durable queue, so their end-to-end tests belong to Phase 2.

## Compatibility and licensing impact

- No new dependency. The JSON payload already has `replay` and `seq` (ADR-0005).
- The Sparkplug sink maps rule 2 to `is_historical` on the metric and uses the same queue
  flag (Phase 2.5). Sparkplug has its own state rules (birth and death), so rule 5 does not
  apply to it.

## Evidence

Phase 1 (encoder level, in the STOP GATE 1 report):
- a property test over random sequences of live and replayed samples against a model broker
  that implements MQTT retained semantics, asserting that the retained message of a topic is
  always the last live one, and that no replayed sample is ever retained;
- a unit test that `retain` is false whenever `replay` is true, for all branches.

Phase 2 (queue level, STOP GATE 2): broker outage, broker restart (retained store lost),
process kill during replay, duplicate delivery, a PLC clock jump, and a recovery with live
samples arriving during the drain.
