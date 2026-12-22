# Release checks

Open items that must be resolved before the public release (decision Q9: public once
v1.0 development is complete). Do not treat any of these as done until it is ticked
with evidence.

| # | Check | Status | Evidence / notes |
|---|---|---|---|
| R1 | Copyright holder legal name in `NOTICE` and headers | Done | 2026-12-21: maintainer gave "GONSTERS Lab UG". Applied in `NOTICE`, `README.md`, workspace `authors`, deb maintainer. Source files carry no copyright headers. |
| R2 | Name availability: crates.io `heptgon`, `heptgond`, `heptgonctl`, `heptgon-*` | Open | 2026-12-13: crates.io API returned 404 for `heptgon`, `heptgond`, `heptgonctl`, `heptgon-core`. Unclaimed, not reserved. All crates are `publish = false`, so this only matters if you publish. |
| R3 | Name availability: GitHub org/user `heptgon` | Open | 2026-12-13: no user or org named `heptgon`. |
| R4 | Domain and trademark search for "Heptgon" | Done (maintainer) | 2026-12-21: maintainer reports no conflict. No search record is kept in the repo; keep the evidence outside it. |
| R5 | Public repository name (`gonsters-heptgon` vs `heptgon`) | Open | The repository is public as `GONSTERS/gonsters-heptgon`. |
| R6 | Code of conduct and security contact addresses | Done | 2026-12-21: barlian.gumay@gonsters.com in `SECURITY.md`, `CODE_OF_CONDUCT.md` and the deb maintainer field. A single personal-name mailbox: consider a role address (security@) later. |
| R7 | Enable GitHub private vulnerability reporting on the public repo | Done | 2026-12-21: `gh api .../private-vulnerability-reporting` returns `enabled: true`. |
| R8 | Switch aarch64 CI to native ARM runners once public | Done | The repository is public. `release.yml` built aarch64 on `ubuntu-24.04-arm` for `v1.0.0-rc.1` (2026-12-21, success). `ci.yml` now builds and tests aarch64 on the same runner (no QEMU); broker and simulator tests still run on x86_64 only. First `ci.yml` run on ARM (PR #9): `test (aarch64-unknown-linux-gnu)` passed. |
| R9 | All commits DCO signed-off; no credentials, customer data or uncleared proprietary code in history | Partly | The `signoff` check is required on every PR. 2026-12-21 pattern scan of all 123 commits for private keys, AWS, GitHub, Slack, `sk-` and Google API keys: 0 hits. Not a full scanner: run `gitleaks` or `trufflehog` over the full history before release. Known: a throwaway demo API token is in the history. |
| R10 | Real-PLC testing done and documented before any hardware compatibility claim | Open | Decision Q10. All device tests use simulators; `docs/connectors/` lists the gaps. |
| R11 | NFR targets re-baselined and measured on reference hardware (4-core/8-GB IPC or lower) | Partly | Measured on an Apple M4 laptop VM and on a Linux IPC (Intel i3-10300T, 4 cores/8 threads, 14 GB, SATA SSD, ext4): [testing/phase-4/benchmarks.md](testing/phase-4/benchmarks.md). NFR-01 was lowered to 35,000 samples/s (PRD v0.5); the IPC measured 37,000 to 39,000 samples/s with the durable queue. That IPC is not the 4-core/8-GB reference machine. NFR-05 (30-day soak) not run. |
| R12 | Licence approvals (ADRs) for any MPL/EPL/LGPL dependency actually shipped | Done for code | The only copyleft dependency shipped is `async-opcua` (MPL-2.0), ADR-0017, accepted at STOP GATE 3. `cargo deny` enforces it. Legal confirmation is R14. |
| R13 | Vendored `third_party/rumqttc` security patch: replace with an upstream release once it contains the `rustls-webpki` 0.103 and `rustls-pemfile` removal fixes | Open (permitted) | ADR-0004, `third_party/rumqttc/PATCHES.md`. Needs permission to send the fix upstream. | 2026-12-21: maintainer allows sending the fix upstream "for now". Not sent yet.
| R14 | MPL-2.0: `async-opcua`. Legal confirmation before public release | Open | ADR-0017. `serialport` and `tokio-serial` are not in `Cargo.lock`: RTU opens the device as a file (see `docs/connectors/modbus.md`), so only `async-opcua` remains. | 2026-12-21: `NOTICE` now names the MPL-2.0 and EPL-2.0 components and where their source is. Still waiting for legal sign-off.
| R15 | Sparkplug `sparkplug_b.proto` from Eclipse Tahu is EPL-2.0: ADR and legal confirmation | Open | ADR-0013: the file is test tooling only (`testenv/sparkplug/`), the product has hand-written `prost` structs. Legal to confirm that this is enough. | 2026-12-21: `NOTICE` now names the MPL-2.0 and EPL-2.0 components and where their source is. Still waiting for legal sign-off.
| R16 | Signing identity and first signed release | Partly | `v1.0.0-rc.1` (2026-12-21): release workflow green, draft release with tar.gz, deb, rpm, SBOM, `SHA256SUMS` and sigstore bundles; SHA256 of the aarch64 tarball matches `SHA256SUMS`; `gh attestation verify` exit 0. `cosign verify-blob` not run (no cosign on the dev Mac). The release was published as a draft, not a prerelease, so it was edited by hand; the workflow now passes `--prerelease` for tags with a hyphen. |
| R17 | `RUSTSEC-2026-0543` ignore (`chrono` unmaintained, via `async-opcua`) | Open | `.cargo/audit.toml`; review when `async-opcua` updates. |
| R18 | 30-day soak (NFR-05) | Open | Harness `testenv/soak/run.sh`; 1-hour and 4-hour runs (RSS flat after warm-up) are in [testing/phase-4/soak.md](testing/phase-4/soak.md). |
| R19 | Branch protection: optional require-1-review and `enforce_admins` | Decided | 2026-12-21: sole maintainer, so no required review (count 0, as now). `enforce_admins` is off. 12 required checks, strict, PR-only. |
| R20 | Org 2FA | Done (maintainer) | 2026-12-21: maintainer reports it is enabled. Not checkable from the repo. |
