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

## Two-hour run at 5,000 samples/s (2026-12-22)

`DURATION_S=7200 SAMPLE_S=30 OUTAGE_EVERY_S=300 OUTAGE_S=20 POINTS=1000 testenv/soak/run.sh` (5 connections, 1,000 points each, 1 s interval, so about 5,000 samples/s; JSON UNS sink, default queue and `replay_max_msgs_per_s: 1000`), release `heptgond` from the dev container, on the Mac mini M4 Docker VM (aarch64 Linux 6.10.14, 10 vCPUs). Other load: for part of the first hour a benchmark and test runs shared the VM (the two-sink benchmark and the Sparkplug tests). Data: [soak-2h-5k.csv](soak-2h-5k.csv), [soak-2h-5k-summary.txt](soak-2h-5k-summary.txt). Not evidence for NFR-05 (30 days).

- The daemon ran the full 7,200 s and stopped on SIGTERM; the container exited 0. The daemon log has no `ERROR` and no `WARN` line. It delivered 36,123,552 samples. 20 broker outages.
- RSS 22.8 MiB at the start, 26.6 MiB at 20 min, 27.9 MiB at 40 and 60 min, 28.5 MiB at the end. Second quarter 27.8 MiB against last quarter 28.4 MiB: **2.2 % growth**, limit 10 %.
- Open fds 11 to 23, threads 11. No upward trend in fds.
- Each outage queued a backlog (up to 753,178 records at about minute 69). The 20-second outage adds about 100,000 records at 5,000/s, and the default replay limit of 1,000/s needs minutes to drain it, so a new outage often starts before the queue is empty. The queue was empty at the end of the run. Drops were not sampled in the CSV; the log has no drop message, but that is not a count.
- Not covered: 30 days, faults other than broker outages, other loads, and the disk-full case.

