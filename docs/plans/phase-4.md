# Phase 4 Plan: v1.0 hardening and release candidate

**Status:** Written 2026-12-20. The maintainer said to continue into Phase 4 once this plan is written ("do not stop, go ahead with phase 4 after plan written"), so the open questions below use the recommended answer and each is marked as an assumption for STOP GATE 4.
**Branch:** `phase-4/release`
**Source of truth:** `docs/PRD.md` v0.4 (NFR-01..NFR-07, section 10, section 12, section 15), `HEPTGON_CLAUDE_CODE_PROMPT.md` (Phase 4), ADR-0003, ADR-0004.
**Exit (STOP GATE 4):** a pass/fail table against each acceptance criterion, with measured numbers and the hardware they were measured on, and a list of blockers. **Heptgon is not declared v1.0 in this phase.** The tag, the public release and the signing identity stay with the maintainer.

---

## 1. Goal

Turn the feature-complete gateway into something that can be installed, run as a non-root service, measured against the NFRs, and
released with a bill of materials and a signature. No new protocol, no new sink, no write path (CLAUDE.md).

## 2. What exists and what is missing

| Area | Today | Phase 4 |
|---|---|---|
| Packaging | `deploy/systemd` and `deploy/containers` hold a README only | systemd unit, OCI image, `.deb` and `.rpm` |
| Release | CycloneDX SBOM job in CI (`sbom.yml`), no release workflow | tag-triggered release workflow: both architectures, checksums, SBOM, keyless signature, provenance |
| TLS | MQTT TLS with `ca_file`; OPC UA security with pinned certificates | check minimum version, verification on by default, no way to switch verification off silently, documented |
| Least privilege | the daemon does not need root, nothing enforces it | systemd sandboxing, container non-root and read-only root, file mode checks for token, keys and the state directory |
| Audit log | tracing events exist; no record of who changed what through the management API | an audit stream: reload, config read, connection test, browse, token use and failure |
| Benchmarks | resource sampling (Phase 3), no throughput or latency run | NFR-01, NFR-02, NFR-03 and restart recovery measured, with the machine described |
| Soak | none | a harness and a short run; the 30-day run (NFR-05) is **not** run here and the report says so |
| Docs | quick start, config, connectors, JSON UNS, Sparkplug, operations | security, troubleshooting, packaging, release process, mapping guide, one index |

## 3. Design

### 3.1 systemd (NFR-06)
`deploy/systemd/heptgond.service`: `User=heptgon`, `StateDirectory=heptgon`, `ConfigurationDirectory=heptgon`,
`ExecStart=/usr/bin/heptgond --config /etc/heptgon/heptgon.yaml`, `Restart=on-failure`, `NoNewPrivileges`, `ProtectSystem=strict`,
`ProtectHome`, `PrivateTmp`, `PrivateDevices` (Modbus RTU needs a device: documented drop-in), `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`,
`CapabilityBoundingSet=` empty, `SystemCallFilter=@system-service`, `MemoryDenyWriteExecute`, `LockPersonality`, `UMask=0077`. A `sysusers.d` and a `tmpfiles.d` file.
Check: `systemd-analyze verify` and `systemd-analyze security` in a container that has systemd; the exposure score is reported, not claimed.

### 3.2 OCI image
Multi-stage `Dockerfile` from the pinned toolchain; the runtime stage is a small base with only the binary, `ca-certificates` and a fixed non-root user
(uid 10001); `HEALTHCHECK` through `heptgonctl`; works with `--read-only` and a volume for state. Built for `linux/amd64` and `linux/arm64`.
Smoke test in CI: start it against the test broker with the sim connector, check the health endpoint, check the broker received a message, check `id -u` is not 0.

### 3.3 .deb and .rpm
`cargo-deb` and `cargo-generate-rpm` are build tools only (not linked, not in `Cargo.lock`). Packages install the binaries, the unit, sysusers and tmpfiles,
an example config as `/etc/heptgon/heptgon.yaml.example` (the real config is never overwritten), and a post-install that does not start the service.
Smoke test: install in a clean Debian and a clean Fedora-family container, run `heptgonctl validate`, run `systemd-analyze verify` on the unit.

### 3.4 Release workflow
`release.yml` runs on a tag `v*` and on `workflow_dispatch` (dry run, no upload). It builds both architectures, writes `SHA256SUMS`, attaches the CycloneDX SBOMs, signs
artifacts with cosign keyless (GitHub OIDC), attaches build provenance, and publishes a draft release. The dry run is what CI exercises. **No tag is pushed and nothing is published in this phase.**
Third-party actions are pinned by commit hash like the existing workflows.

### 3.5 Hardening
- TLS: MQTT minimum TLS 1.2 (1.3 preferred), server verification always on, `ca_file` additive to the system store, test with an expired, a wrong-host and an untrusted certificate (must fail), no `insecure` option exists (a test greps for one).
- Management API: stays on a loopback bind by default; a non-loopback bind needs an explicit `allow_remote: true` and logs a warning at start; token file mode other than `0600` is a start error on Unix.
- State directory and key files: modes checked at start, clear error.
- Audit log: one JSON line per management event (`ts`, `actor` = token id never the token, `action`, `target`, `result`), a separate target from the operational log, size-rotated by the file size cap, never contains a secret (tested the same way as the Phase 3 secrets test).
- Dependency scans stay required: `cargo deny`, `cargo audit`. A secret scan over the full history (release check R9) is run with a pinned tool and its output kept.

### 3.6 Benchmarks (NFR-01, NFR-02, NFR-03, NFR-04)
`testenv/bench/` with a load generator (the sim connector at a configured rate and point count) and a latency probe (timestamp in the sample, compared with the receive time on a subscriber on the same host).
Runs: throughput ramp to 50,000 samples/s; latency p50/p95/p99 at 10,000 samples/s without a backlog; memory at idle and at 100 connections and 20,000 points; restart recovery time with a queue of N records after `kill -9`.
The report states the hardware (CPU model, cores, memory, kernel, whether it is a VM), the config file, the commit, and the raw numbers. **The reference machine in NFR-01 is a 4-core/8-GB Linux IPC; if the run is on something else, the report says so and does not claim the NFR.**

### 3.7 Soak (NFR-05)
`testenv/soak/run.sh` runs the full pipeline against the simulators and the broker with the fault injectors at a low rate, samples RSS, open file descriptors, queue depth and the message count every minute into a CSV, and fails on growth beyond a stated slope. A short run (hours, not 30 days) is executed if the environment allows, and the report states its length. **The 30-day soak is not executed in this phase**; the report lists it as an open blocker unless the maintainer runs it.

### 3.8 Documentation
`docs/security.md` (threat model, TLS, secrets, least privilege, audit log), `docs/troubleshooting.md` (symptom, cause, command, per component), `docs/packaging.md`, `docs/release-process.md`,
`docs/mapping.md` (point, path, Sparkplug metric, the rules in one place), an index in `docs/README.md`, quick start refreshed for the packages. The JSON contract (`docs/json-uns.md`) and the Sparkplug contract (`docs/sparkplug.md`) are checked against the code by the existing contract tests and linked from the index.

### 3.9 Release checklist
`docs/release-checks.md` is updated with the state of R1..R15 and new rows for the items Phase 4 adds (signing identity, soak, real hardware). Items that need the maintainer or legal stay open and are listed as blockers.

## 4. Risks

| Risk | Handling |
|---|---|
| The CI runners and the Mac VM are not the reference IPC | Numbers are reported with the hardware; no NFR is marked passed on other hardware without that note |
| Signing needs an identity and a public repo setting | Keyless signing is written and dry-run only; the first real signature happens at the maintainer's tag |
| systemd inside a container is limited | `verify` and `security` only; a boot test is reported as not run if the container cannot do it |
| Package tools drift | Pinned versions in CI, documented in `docs/packaging.md` |
| Audit log leaks a secret | The secrets test is extended to the audit file |
| Scope: seven work areas | Order below; each task is its own commit, the gate report lists any task that did not finish |

## 5. Task list (one Conventional Commit each, roughly in order)

1. `docs: add phase-4 plan`
2. `feat(deploy): systemd unit, sysusers, tmpfiles, hardening and verify check`
3. `feat(deploy): OCI image (non-root, read-only root, multi-arch) and smoke test`
4. `feat(deploy): .deb and .rpm packages and install smoke test`
5. `feat(security): API bind and file mode checks, TLS verification tests, no insecure option`
6. `feat(audit): management audit log, secrets test over the audit file`
7. `ci: release workflow (dry run), checksums, SBOM attach, cosign keyless, provenance; image and package jobs`
8. `test(bench): load generator, latency probe, throughput, latency, memory, restart recovery runs and report`
9. `test(soak): soak harness, short run, report with the run length`
10. `docs: security, troubleshooting, packaging, release process, mapping, index, quick start`
11. `docs: release checklist update, secret scan over history, STOP GATE 4 report`

Then: green CI on the final commit, STOP GATE 4 report under `docs/testing/phase-4/`, PR ready, **no v1.0 declaration, no tag, no publish**.

## 6. Decisions (assumed as recommended, to be confirmed at STOP GATE 4)

- **Q-P4-1 Package set.** *Recommend:* systemd unit, OCI image, `.deb`, `.rpm`. *Alternative:* a tarball only.
- **Q-P4-2 Base image.** *Recommend:* a slim glibc base, because the binary links glibc and the MQTT stack needs the system CA bundle. *Alternative:* a fully static musl build in a `scratch` image; smaller, but a second target to test.
- **Q-P4-3 Signing.** *Recommend:* cosign keyless with GitHub OIDC. *Alternative:* a project key held by the maintainer. Either way the first signature is the maintainer's.
- **Q-P4-4 Audit log scope.** *Recommend:* management API events only (no per-sample audit). *Alternative:* also log config file changes seen by the reload path.
- **Q-P4-5 Soak.** *Recommend:* build the harness, run hours here, and run the 30 days on the maintainer's reference machine. *Alternative:* declare NFR-05 deferred past v1.0.
- **Q-P4-6 Remote API.** *Recommend:* keep loopback by default and require `allow_remote: true`. *Alternative:* no remote bind at all in v1.0.

## 7. Approval record
Proceed instruction by the maintainer on 2026-12-20: write this plan, then go ahead with Phase 4 without a separate approval wait. STOP GATE 4 still applies: no v1.0 claim before the maintainer reads the report.
