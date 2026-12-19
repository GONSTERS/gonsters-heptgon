# ADR-0009: Durable queue storage

- **Status:** Proposed. Becomes Accepted when the Phase 2 pull request is approved.
- **Date:** 2026-12-20
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-R01..FR-R05, NFR-04, FR-S06 (independent queue per sink). Related: ADR-0006 (replay), ADR-0007 (sequence and epoch)

## Problem

Each sink needs a bounded queue on disk that survives a restart and a `kill -9`, keeps
per-point order, and lets us choose the fsync policy (FR-R05). The data is a FIFO: append at
the tail, read from the head, delete from the head after the broker acknowledges.

The Phase 2 plan (Q-P2-3) promises: with `fsync: interval(ms)`, **a process kill loses no
acknowledged record** (only a power loss can lose up to `ms` of them), and with `always`
neither loses any. The engine has to be able to keep that promise. Other constraints: pure
Rust preferred (no C build for aarch64 cross-compiles, no FFI outside an approved crate,
CLAUDE.md), licence passes `cargo deny`, unmaintained crates are out.

## Alternatives considered

| Option | Licence | Pros | Cons |
|---|---|---|---|
| **Own segmented append-only log** (CRC32C per record, 16 MiB segments, cursor file) | ours + `crc32fast` (MIT/Apache-2.0) | Fastest writes in the spike. A `write()` reaches the OS, so a process kill loses nothing even without fsync. We choose the fsync policy exactly. A torn or corrupt record costs only that record. Deleting acked data is deleting a whole segment file. | We write and test the recovery code ourselves. Needs a proper read cursor (the spike re-scans). |
| `redb` 5.0 | MIT/Apache-2.0 | Pure Rust, ACID, no recovery code of ours, instant reopen, fast front deletes. | A non-durable commit is **discarded on `kill -9`**: it lost 5,800 to 22,900 acknowledged records per round in the spike. So `interval` would have a process-kill loss window too. About 30 % larger on disk. Corruption makes the whole database fail to open. The file does not shrink without `compact()`. |
| `fjall` 3.1 (LSM) | MIT/Apache-2.0 | Pure Rust. Process-kill safe in the spike. | Draining a FIFO is slow: 8.7k to 8.9k records/s read+ack against 160k to 3M for the others, because deleted keys are scanned until compaction. 2x the disk size. More machinery than a FIFO needs. |
| SQLite via `rusqlite` (WAL) | public domain, `rusqlite` MIT | Mature, process-kill safe, good small-commit throughput. | C library through FFI: needs an approved FFI crate (CLAUDE.md), a C compiler for the aarch64 cross build, and `unsafe` code in the dependency tree for our most critical path. |
| `sled` | MIT/Apache-2.0 | none | Beta, long unmaintained. Excluded without a spike. |

## Decision

**Implement the queue as our own segmented append-only log in `heptgon-buffer`**, behind a
storage trait so the engine can be replaced (and so the fault-injecting storage layer from the
plan can sit under it).

Format (version 1, to be written down in `docs/` with the implementation):
- Directory per sink. Segment files `seg-{first_seq:020}.log`, rolled at 16 MiB.
- Record: `len u32 | crc32c u32 | body`, big-endian, body holds the sample record. A reader
  stops a segment at the first record whose length or CRC is wrong and counts it as
  corruption. Startup truncates a torn tail of the last segment only.
- `cursor` file: first unacknowledged record, with a CRC. Replaced atomically (temporary file
  and rename), at most every 100 ms after acks, and on `sync` and close.
  Losing a cursor update causes duplicates, never loss (at-least-once, FR-R02).
- Acked segments are deleted whole. Size and age limits (FR-R01) move the head past the oldest
  records (counted per record, so `seq` holes are reported, ADR-0006 rule 8); a segment file
  goes once the head has left it.
- fsync policy (FR-R05): `always` = `fdatasync` per append batch, `interval(ms)` = a timer
  syncs the open segment, `never` = OS decides. Segment roll and directory entries are always
  synced.
- Memory: the writer keeps an append buffer, the reader keeps a cursor `(segment, offset)` and
  a bounded read window. No full scans in steady state.

Because we own recovery, the plan's crash tests are mandatory acceptance for this ADR: crash at
every write offset of recorded sequences, model-based property test against an in-memory FIFO,
corrupt and truncated segments, disk-full.

## Trade-offs and consequences

- We take on correctness risk that `redb` or SQLite would carry for us. We reduce it with
  the crash-at-every-offset tests and a small, simple format.
- The loss windows in the operations guide are exact: process kill loses nothing under `always`
  and `interval`; a power cut loses up to `ms` under `interval`, and whatever the OS had not
  flushed under `never`. This is a model of power loss until it is tested on real hardware
  (Phase 4); `kill -9` is not a power cut.
- A segment is 16 MiB, so a queue below one segment never frees disk until it is acked in
  full. Acceptable; the default limit is 256 MiB (Q-P2-5).
- If this proves too costly to maintain, `redb` is the fallback, **with** the documented
  weaker `interval` guarantee (a process kill also loses up to `ms`).
- Per-point ordering is kept by one FIFO per sink in arrival order; points are not stored
  separately.

## Compatibility and licensing impact

New on-disk format (queue v1), written to the configured state directory. No wire change. One
new dependency, `crc32fast` (MIT OR Apache-2.0, pure Rust). The spike's `redb`, `fjall`,
`rusqlite` and `libsqlite3-sys` are not dependencies of the workspace.

## Evidence

Spike: `spikes/queue-storage` (README has the commands). Record 200 bytes, 500,000 records.
Machine: Docker Desktop (linuxkit 6.10.14) on a 10-CPU macOS host, ext overlay filesystem,
about 360 us per synced 4 KiB write (`dd oflag=dsync`). **Relative comparison only; not NFR
evidence and not edge hardware.**

Write and read+ack, group commit of 1000 records:

| Engine | fsync | write rec/s | read+ack rec/s | reopen | disk |
|---|---|---|---|---|---|
| log | no | 2,869,716 | 162,512 (*) | 10 ms | 103.0 MiB |
| log | yes | 1,339,749 | 157,245 (*) | 2 ms | 103.0 MiB |
| redb | no | 2,026,195 | 1,589,011 | 0 ms | 136.0 MiB |
| redb | yes | 824,642 | 997,362 | 0 ms | 136.0 MiB |
| fjall | no | 1,759,792 | 8,875 | 9 ms | 224.3 MiB |
| fjall | yes | 847,348 | 8,701 | 7 ms | 227.2 MiB |
| sqlite | no | 2,010,047 | 3,012,868 | 0 ms | 104.3 MiB |
| sqlite | yes | 850,617 | 1,069,841 | 0 ms | 104.3 MiB |

(*) The spike's log reader re-scans a segment on every call. A real reader keeps a cursor. The
figure is a spike artefact, not an engine limit. All engines are far above the 50,000
samples/s of NFR-01.

Durable commit with small batches (20,000 records), records/s:

| Engine | every 1 | every 10 | every 100 |
|---|---|---|---|
| log | 2,089 | 8,751 | 56,581 |
| redb | 2,532 | 13,736 | 65,568 |
| fjall | 6,470 | 7,780 | 71,504 |
| sqlite | 3,821 | 69,292 | 294,950 |

`kill -9` of a writer that commits and prints the last committed record, then reopen and
verify order, payload and that nothing committed is missing:

| Engine | durable commits, 20 rounds | non-durable commits, 10 rounds |
|---|---|---|
| log | 0 failures | 0 acked records lost |
| redb | 0 failures | **lost 5,800 to 22,900 acked records per round** |
| fjall | 0 failures | 0 acked records lost |
| sqlite | 0 failures | 0 acked records lost |

Commands: see `spikes/queue-storage/README.md`. Dependency versions are pinned by the spike's
`Cargo.lock`: `redb` 5.0.1, `fjall` 3.1.13, `rusqlite` 0.44.0, `crc32fast` 1.5.6.
