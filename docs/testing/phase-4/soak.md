# Soak run (NFR-05)

**The 30-day soak of NFR-05 was not run.** This page has a one-hour and a four-hour run of the harness, to show that it works and to catch gross leaks. Neither is evidence for NFR-05.

| | |
|---|---|
| Date, machine | 2026-12-21, Apple M4 Docker VM (aarch64 Linux 6.10.14, 10 vCPUs, 8 GB), shared with other containers |
| Command | `DURATION_S=3600 SAMPLE_S=30 OUTAGE_EVERY_S=300 OUTAGE_S=20 testenv/soak/run.sh` (release `heptgond`) |
| Load | 5 sim connections, 200 points each (1,000 points), 1 s interval; JSON UNS sink, QoS 1, durable queue; about 1,000 samples/s |
| Faults | the broker link is cut for 20 s every 5 minutes (a TCP proxy, `socat`, killed with all its connections): 10 outages in the run |
| Data | [soak.csv](soak.csv) (one row per 30 s: time, RSS MiB, open fds, threads, delivered, queue depth, in-outage flag), [soak-summary.txt](soak-summary.txt) |

## Result

- The daemon did not exit, logged no `ERROR` and no `WARN`, and delivered 3,600,161 samples.
- Each outage built a backlog (up to 30,400 records) that drained to about 0 within a minute of the broker coming back.
- Open file descriptors stayed at 11 to 14 and threads at 11. No leak there.
- **Memory grew slowly:** RSS 12.3 MiB at the start, 14.0 MiB after about 30 minutes, 15.1 MiB at the end. The harness's own check (mean of the second quarter against the last quarter) read **6.1 % growth, under its 10 % limit**, so the run passes the harness check.

## What to make of the memory growth

About 3 MiB in an hour is small, and early growth is normal (allocator and buffers warming up, queue segments after the outages), but the curve had not flattened by the end (14.0, 14.5, 14.6, 14.9, 15.1 MiB in the last 30 minutes). If it were linear, 30 days would add about 1 GiB. **One hour cannot tell the two cases apart.** The long soak must watch this, and a run of several hours with the same harness is the cheapest next step. If the slope persists, take the daemon's allocation profile before release.

## Four-hour run (answers the question above)

`DURATION_S=14400 SAMPLE_S=30 OUTAGE_EVERY_S=300 OUTAGE_S=20 testenv/soak/run.sh`, same load and machine, 48 broker outages. Data: [soak-4h.csv](soak-4h.csv), [soak-4h-summary.txt](soak-4h-summary.txt).

- RSS rose from 11.9 MiB to 15.0 MiB in the first hour, then stayed between 15.0 and 15.6 MiB for the remaining three hours. Second quarter 15.1 MiB against last quarter 15.2 MiB: **0.2 % growth**, limit 10 %.
- Max open fds 14, threads 11. No exit.
- So the climb in the one-hour run was warm-up (allocator, queue segments), not a leak, at this load and with broker outages only. It does not cover 30 days, other faults (source outages, reload, `kill -9`) or other loads.

## A discarded first run

A first one-hour run reported no growth (13.9 to 14.0 MiB) but its outages did nothing: `socat` forks a child per connection and killing the parent left the established broker connection alive. That run was discarded and the harness was changed to kill the whole process group. The run above is the second one, and the backlog and recovery in it show the outages were real.

## To run the 30 days

```
cargo build --release -p heptgond
DURATION_S=2592000 SAMPLE_S=60 OUTAGE_EVERY_S=3600 OUT_DIR=soak-30d testenv/soak/run.sh
```

on the reference machine, with a real broker. Keep `soak.csv`; add more fault types (source outages, reload, `kill -9` and restart) if you want the soak to cover them: the harness only injects broker outages.
