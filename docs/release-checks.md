# Release checks

Open items that must be resolved before the public release (decision Q9: public once
v1.0 development is complete). Do not treat any of these as done until it is ticked
with evidence.

| # | Check | Status | Evidence / notes |
|---|---|---|---|
| R1 | Copyright holder legal name in `NOTICE` and headers | Done | 2026-12-21: maintainer gave "GONSTERS Lab UG". Applied in `NOTICE`, `README.md`, workspace `authors`, deb maintainer. Source files carry no copyright headers. |
| R2 | Name availability: crates.io `heptgon`, `heptgond`, `heptgonctl`, `heptgon-*` | Done | 2026-12-22: placeholder crates `heptgon`, `heptgond`, `heptgonctl`, `heptgon-core` 0.0.0 published, owner `barliangumay-gonsters`. Other `heptgon-*` names are not reserved; the workspace crates stay `publish = false`. |
| R3 | Name availability: GitHub org/user `heptgon` | Done | 2026-12-22: the GitHub organization `heptgon` exists (created by the maintainer). |
| R4 | Domain and trademark search for "Heptgon" | Done (maintainer) | 2026-12-21: maintainer reports no conflict. No search record is kept in the repo; keep the evidence outside it. |
| R5 | Public repository name (`gonsters-heptgon` vs `heptgon`) | Done | 2026-12-22, maintainer: the repository name stays `gonsters-heptgon`. |
| R6 | Code of conduct and security contact addresses | Done | 2026-12-21: barlian.gumay@gonsters.com in `SECURITY.md`, `CODE_OF_CONDUCT.md` and the deb maintainer field. A single personal-name mailbox: consider a role address (security@) later. |
| R7 | Enable GitHub private vulnerability reporting on the public repo | Done | 2026-12-21: `gh api .../private-vulnerability-reporting` returns `enabled: true`. |
| R8 | Switch aarch64 CI to native ARM runners once public | Done | The repository is public. `release.yml` built aarch64 on `ubuntu-24.04-arm` for `v1.0.0-rc.1` (2026-12-21, success). `ci.yml` now builds and tests aarch64 on the same runner (no QEMU); broker and simulator tests still run on x86_64 only. First `ci.yml` run on ARM (PR #9): `test (aarch64-unknown-linux-gnu)` passed. |
| R9 | All commits DCO signed-off; no credentials, customer data or uncleared proprietary code in history | Done | The `signoff` check is required on every PR. 2026-12-22: gitleaks 8.30.1 over all refs (`--log-opts=--all`, 144 commits): no leaks found. Known: a throwaway demo API token is in the history. |
| R10 | Real-PLC testing done and documented before any hardware compatibility claim | Open | Decision Q10. All device tests use simulators; `docs/connectors/` lists the gaps. |
| R11 | NFR targets re-baselined and measured on reference hardware (4-core/8-GB IPC or lower) | Done | Reference machine (maintainer, 2026-12-22): Linux IPC, Intel i3-10300T, SATA SSD, ext4. Run at commit `f6a52b9 (before the 2026-12-22 history rewrite: 17fa24f)` limited to 4 CPUs and 8 GB: [testing/phase-4/benchmarks.md](testing/phase-4/benchmarks.md). NFR-05 is tracked in R18. |
| R12 | Licence approvals (ADRs) for any MPL/EPL/LGPL dependency actually shipped | Done for code | The only copyleft dependency shipped is `async-opcua` (MPL-2.0), ADR-0017, accepted at STOP GATE 3. `cargo deny` enforces it. Legal confirmation is R14. |
| R13 | Vendored `third_party/rumqttc` security patch: replace with an upstream release once it contains the `rustls-webpki` 0.103 and `rustls-pemfile` removal fixes | Open (permitted) | ADR-0004, `third_party/rumqttc/PATCHES.md`. Needs permission to send the fix upstream. | 2026-12-21: maintainer allows sending the fix upstream "for now". Not sent yet.
| R14 | MPL-2.0: `async-opcua`. Legal confirmation before public release | Accepted without legal review | ADR-0017. `async-opcua` is an unmodified Cargo dependency; `NOTICE` names it and its source. Maintainer, 2026-12-22: ship without legal confirmation. No legal counsel has reviewed this. |
| R15 | Sparkplug `sparkplug_b.proto` from Eclipse Tahu is EPL-2.0: ADR and legal confirmation | Accepted without legal review | ADR-0013: `sparkplug_b.proto` (EPL-2.0) is test tooling only (`testenv/sparkplug/`); the product has hand-written `prost` structs. `NOTICE` names it. Maintainer, 2026-12-22: ship without legal confirmation. No legal counsel has reviewed this. |
| R16 | Signing identity and first signed release | Done | `v1.0.0-rc.1`: release workflow green; `gh attestation verify` exit 0; 2026-12-22: `cosign verify-blob` (v3.0.2) `Verified OK` for all 8 bundles. In rc.1, `SHA256SUMS` lists `.deb`/`.rpm` names with `~` while the assets have `.`, so `sha256sum -c` fails for those 4 files (hashes match after renaming). `release.yml` now renames before checksumming; not yet exercised by a release. |
| R17 | `RUSTSEC-2026-0543` ignore (`chrono` unmaintained, via `async-opcua`) | Open | `.cargo/audit.toml`; review when `async-opcua` updates. |
| R18 | 30-day soak (NFR-05) | Running | Started 2026-12-22 on the reference IPC (container `hg-soak30`, commit `f6a52b9 (before the 2026-12-22 history rewrite: 17fa24f)`, 5,000 samples/s, 20 s broker outage every hour). Does not block the v1.0 release (maintainer). No NFR-05 claim until it completes. |
| R19 | Branch protection: optional require-1-review and `enforce_admins` | Decided | 2026-12-21: sole maintainer, so no required review (count 0, as now). `enforce_admins` is off. 12 required checks, strict, PR-only. |
| R20 | Org 2FA | Done (maintainer) | 2026-12-21: maintainer reports it is enabled. Not checkable from the repo. |
