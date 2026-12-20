# Resource sampling (Phase 3, NFR-03)

Measured, not a pass/fail claim beyond what was measured. Not evidence for NFR-01: the reference
hardware benchmark is Phase 4.

Machine: Apple M4 laptop, Docker Desktop, dev container is an aarch64 Linux VM. Release build of
`heptgond`. Mosquitto and the `pymodbus` test server run in other containers on the same host.
Script: `testenv/measure-resources.sh` (run in the dev container, 2026-12-20).

| Run | Resident memory | CPU | Published |
|---|---|---|---|
| idle: 1 simulated point, 1 s | 8.2 MiB after 10 s, 8.3 MiB 20 s later | 0 % of a core | 34 messages |
| 100 Modbus TCP connections, 200 points each (20,000 points), polled every 1 s, one JSON UNS sink | 62.6 MiB after 40 s, 62.6 MiB 20 s later | 20 % of a core | 1,217,314 messages in about 60 s (about 20,000/s) |

NFR-03 asks for idle RSS under 50 MB and under 300 MB at 100 connections and 20,000 points: both
numbers are far below that on this machine.

Limits of the measurement:

- The 200 points of a connection read only four distinct registers (`hr:100` to `hr:103`), so the
  Modbus server answers small requests; this measures the daemon (planner, pipeline, queue, sink),
  not the load of 20,000 distinct registers on a device.
- Each connection reads its block once per second, so the daemon sees 100 reads per second.
- One config file may be at most 1 MiB. 20,000 points written in the normal flow style are over
  that, so the script writes them compactly. A real deployment of that size needs shorter point
  paths or the limit raised.
