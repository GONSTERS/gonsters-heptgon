# STOP GATE 4 report: v1.0 hardening and release candidate

Branch `phase-4/release`, PR #6, plan [docs/plans/phase-4.md](../../plans/phase-4.md). Date 2026-12-21.
**This report does not declare v1.0.** It lists what passed, what did not run, and what blocks a release.

> **Approved, 2026-12-23:** the maintainer approved STOP GATE 4 and the v1.0.0 tag. Open at approval: real-PLC testing (R10, simulators only), the 30-day soak (R18, running), R13, R17; R14 and R15 accepted without legal review. The tables below are the state of 2026-12-21; current state is in [release-checks.md](../../release-checks.md).

> **Correction, 2026-12-21:** NFR-01 was lowered to 35,000 samples/s in PRD v0.5 (maintainer decision). The NFR-01 row below was written against the old 50,000 target and the Apple M4 run. A later run on a Linux IPC (i3-10300T, not the reference machine) measured 37,000 to 39,000 samples/s with the durable queue on ext4; see [benchmarks.md](benchmarks.md), section "Linux IPC run".

## 1. Completed work mapped to requirements

| Requirement | Result | Evidence |
|---|---|---|
| NFR-06 Linux x86_64/aarch64 builds | **Pass for builds**, release workflow not yet run | `test (x86_64)` and `test (aarch64)` in CI; image built for both in `package` CI (44 min under QEMU); aarch64 image smoke test run locally on native arm64 (below); `release.yml` builds aarch64 on a native ARM runner but has not been run (no tag, not on `main` yet) |
| NFR-06 offline runtime | **Pass (by design, not separately tested)** | no update check or telemetry; the daemon needs only the broker and the devices. No test blocks outbound traffic |
| NFR-06 non-root deployment | **Pass** | OCI smoke: uid 10001, `--read-only`, `--cap-drop ALL`, healthy, a message reached the broker, clean stop (local arm64 and CI amd64). Packages: service user `heptgon`, state dir `0700`, daemon runs and stops cleanly as that user (CI, Debian and Fedora). systemd unit passes `systemd-analyze verify` |
| NFR-06 package smoke tests | **Pass for amd64** | `package` workflow: `.deb` on `debian:bookworm-slim`, `.rpm` on `fedora:latest` install, create the user, validate the example config, start and stop. arm64 packages not built in CI yet |
| NFR-07 formatting, clippy, tests, licence and security checks | **Pass** | all required checks green on the last commit (section 3) |
| NFR-07 core coverage >= 80 % | **Pass** | `coverage` job, unchanged from Phase 3 |
| NFR-01 50,000 samples/s | **Pass on this hardware with `inflight: 256`; fails with the default 32** | [benchmarks.md](benchmarks.md): 49,989/s delivered at 52 % of one core; 33,965/s at the default window. Not the reference machine |
| NFR-02 p95 < 50 ms at 10,000 samples/s | **Pass on this hardware** | p95 18 ms (probe behind the broker). Not the reference machine |
| NFR-03 idle RSS < 50 MB; < 300 MB at 100 connections / 20,000 points | **Pass on this hardware** | 8.2 MiB idle, 62.6 MiB at 20,000 points (Phase 3), 24.9 MiB at 50,000 samples/s |
| NFR-04 queue recovery after forced termination | **Pass (correctness); recovery time not measured** | chaos tests in CI (`kill -9`, overflow, disk full, reload, slow broker), green |
| NFR-05 30-day soak | **NOT RUN.** 1-hour and 4-hour harness runs passed; RSS rose to 15 MiB in the first hour, then stayed flat for 3 more hours (0.2 % quarter on quarter) | [soak.md](soak.md) |
| Security: TLS hardening | **Pass (existing behaviour verified, no new code)** | TLS 1.2/1.3 only, verification always on, no insecure option; `tls_rejects_an_untrusted_broker` green. Expired and wrong-host certificate cases are **not** separately tested |
| Security: least privilege | **Pass** | systemd sandbox (`NoNewPrivileges`, empty capability set, `ProtectSystem=strict`, syscall filter...) verified only for syntax; **not booted**, exposure score not obtained (no systemd PID 1 in a container) |
| Security: audit log | **Pass** | new events for `browse`, `config-view` and refused requests (`auth`/`denied`); `secrets_never_appear_in_logs_or_the_api` asserts the entries exist and that no token appears. Existing: `reload`, `test-read` |
| Dependency scans | **Pass** | `cargo deny` (two jobs) and `cargo audit` required and green; one documented ignore (RUSTSEC-2026-0543) |
| Signed releases and SBOM | **Written, NOT exercised** | CycloneDX job green on every PR; `release.yml` signs keyless and attests provenance, only on a `v*` tag. Never run |
| Documentation | **Done** | quick start, mapping, JSON contract (`json-uns.md`), Sparkplug contract (`sparkplug.md`), connector pages, security, troubleshooting, packaging, release process, operations, index. Not reviewed by anyone but the author; no one has followed them on a clean machine except through the smoke scripts |
| Release checklist | **Done, many items open** | [release-checks.md](../../release-checks.md), R1 to R20 |

## 2. Files and architecture decisions changed

- New: `deploy/systemd/*`, `deploy/containers/{Dockerfile,smoke.sh}`, `deploy/packaging/*`, `.dockerignore`, `.github/workflows/{package,release}.yml`, `testenv/soak/run.sh`, `crates/heptgond/tests/bench.rs`, docs listed above, `docs/testing/phase-4/*`.
- Changed code: `crates/heptgon-api/src/lib.rs` (audit events), `crates/heptgond/Cargo.toml` (package metadata), `crates/heptgond/tests/{chaos_connectors,common}` (harness fixes found while closing Phase 3, see below).
- No new ADR. Plan decisions Q-P4-1..6 were taken as recommended; Q-P4-6 became moot because the API only ever listens on loopback.
- The plan's `allow_remote` option and a "token mode check" were dropped: the API already refuses non-loopback binds and writes its token fresh with mode `0600` at every start.

## 3. Commands run and results

Local (dev container on an Apple M4 Docker VM, aarch64):

```
deploy/systemd/check.sh                 -> verify: ok (security score not available without systemd as PID 1)
docker build -f deploy/containers/Dockerfile -t heptgon:dev .   -> built (1m58s)
deploy/containers/smoke.sh              -> uid 10001, healthy, message on the broker, read-only root ok, exit code 0 after SIGTERM, "SMOKE OK"
cargo test --release -p heptgond --test bench -- --ignored      -> four runs, see benchmarks.md
DURATION_S=3600 OUTAGE_EVERY_S=300 testenv/soak/run.sh           -> 10 broker outages, no exit, no ERROR/WARN, RSS 12.3 -> 15.1 MiB (+6.1 % quarter on quarter, limit 10 %), see soak.md
```

CI on the last code commit of PR #6 (all required checks): fmt + clippy, test x86_64, test aarch64, chaos (42m41s), coverage, cargo-audit, both cargo-deny, cyclonedx, signoff: **pass**. Non-required new checks: `systemd unit verify`, `image (non-root, read-only root, both architectures)` (44m28s), `packages (.deb and .rpm install smoke)`: **pass**.
`deploy/packaging/build.sh` (the local container build of the packages) was **not run to the end**: Docker failed with I/O errors on a full disk. The same steps ran in CI instead.

## 4. Deviations and known limitations

- **Benchmarks are not on the reference machine** (4-core/8-GB IPC): Apple M4 VM with 10 vCPUs, 8 GB, shared. They support, but do not close, NFR-01 to NFR-03.
- **The default `inflight: 32` does not reach 50,000 samples/s.** The window is the limit (about 34,000/s here; the queue grows and drops at `max_bytes`). With 256 it does. Decision needed (section 5).
- **NFR-05 is not met.** A 30-day soak was not and could not be run here. One hour is not a substitute.
- **Not exercised:** `release.yml` (signing, provenance, draft release, native ARM runner), arm64 packages, a booted systemd service, systemd exposure score, expired and wrong-host TLS cases, restart recovery time, any real PLC.
- **The package version is `0.0.0`** (workspace version). It must be set before a tag.
- **Flaky tests found and fixed on the way (merged into Phase 3, PR #5):** the connector chaos harness handed two parallel tests the same port (`Address already in use`), its recorder and feeder processes were not restarted when the broker connect failed, and the first soak run injected no real outage (a proxy detail). One real hardening: `subscribe` of the MQTT ingest connector now fails if the broker link ended before the router was installed. The last "online but no data" MQTT failure seen locally was not fully explained; after the fixes the connector chaos suite passed once locally and in CI on PR #5 and PR #6 (the chaos job repeats it 20 times). I did not repeat the local loop to 40 clean runs, so a rare flake is not ruled out.
- A first soak run was discarded because its outages did not cut established connections; the script was fixed and the run repeated (see soak.md).
- Docker Desktop on the development Mac lost its image store when the host disk filled up. It was restored by the maintainer; nothing in the repository was affected.

## 5. Questions for the maintainer

1. **Default `queue.inflight`:** keep 32 and document tuning (current), or raise the default to 256 so 50,000 samples/s works out of the box (risk: some brokers cap the window lower)?
2. **Reference-hardware run:** can you run `bench.rs` and a longer soak on the 4-core/8-GB IPC? Without it NFR-01 to NFR-05 stay open.
3. **30-day soak:** accept running it on your machine after the RC, or defer NFR-05 past v1.0?
4. **Release plumbing:** OK to dispatch `release.yml` as a dry run after this PR is merged (it needs to be on `main`), and to add the three new packaging jobs as required checks?
5. **Version number:** what should the first release candidate be (for example `1.0.0-rc.1`)?
6. **Open items only you can close:** R1 (legal name), R4 (trademark), R6 (contact addresses), R7 (private vulnerability reporting), R13 (permission to send the rumqttc fix upstream), R14 and R15 (legal review of MPL-2.0 and the EPL-2.0 test file), R19 and R20.

### Answers given (maintainer asked the agent to answer for them, 2026-12-21)

1. Keep `inflight: 32`; document `256` for rates above about 20,000 samples/s (a late default change would need the 45-minute chaos suite again, and some brokers cap the window).
2. Reference-hardware run stays open: the agent has no access to that machine. NFR-01 to NFR-03 stay "not measured on reference hardware".
3. Run the 30-day soak after the release candidate; NFR-05 stays open until then.
4. Yes to the `release.yml` dry run after merge. Making the packaging jobs required checks comes after the dry run is green.
5. First release candidate: `1.0.0-rc.1` (workspace version set in this PR). No tag is pushed.
6. Open items stay open: they need the maintainer or legal.

## 6. Blockers before declaring v1.0

1. NFR-05 (30-day soak) not run, and the 30 days are still to run. The one-hour run's RSS climb flattened in a 4-hour run (15.0 to 15.6 MiB for the last 3 hours), so no leak is seen at that scale.
2. NFR-01 to NFR-03 not measured on reference hardware; NFR-01 needs the `inflight` decision.
3. `release.yml` never executed: no signed artifact exists yet; signature verification untested.
4. Release checks R1, R4, R6, R7, R10 (real PLCs), R13 to R15 open.
5. ~~Version still `0.0.0`~~: now `1.0.0-rc.1`. v1.0.0 itself is not tagged.

## 7. Next

No Phase 5 work. After your answers: set the version, merge PR #6, dispatch the release dry run, run the reference-hardware benchmark and the long soak, then re-issue this report with the results and the pass/fail table updated.
