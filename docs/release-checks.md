# Release checks

Open items that must be resolved before the public release (decision Q9: public once
v1.0 development is complete). Do not treat any of these as done until it is ticked
with evidence.

| # | Check | Status | Evidence / notes |
|---|---|---|---|
| R1 | Copyright holder legal name in `NOTICE` and headers (placeholder: "GONSTERS") | Open | Decision Q8. Maintainer. |
| R2 | Name availability: crates.io `heptgon`, `heptgond`, `heptgonctl`, `heptgon-*` | Open | 2026-12-13: crates.io API returned 404 for `heptgon`, `heptgond`, `heptgonctl`, `heptgon-core`. Unclaimed, not reserved. All crates are `publish = false`, so this only matters if you publish. |
| R3 | Name availability: GitHub org/user `heptgon` | Open | 2026-12-13: no user or org named `heptgon`. |
| R4 | Domain and trademark search for "Heptgon" | Open | Needs legal review. |
| R5 | Public repository name (`gonsters-heptgon` vs `heptgon`) | Open | The repository is public as `GONSTERS/gonsters-heptgon`. |
| R6 | Code of conduct and security contact addresses | Open | Placeholders in `CODE_OF_CONDUCT.md` and `SECURITY.md`. |
| R7 | Enable GitHub private vulnerability reporting on the public repo | Open | A repository setting; maintainer. |
| R8 | Switch aarch64 CI to native ARM runners once public | Partly | The repository is public. `release.yml` builds aarch64 on `ubuntu-24.04-arm` (not yet exercised: no run on that runner). `ci.yml` still tests aarch64 under QEMU. |
| R9 | All commits DCO signed-off; no credentials, customer data or uncleared proprietary code in history | Partly | The `signoff` check is required on every PR. 2026-12-21 pattern scan of all 123 commits for private keys, AWS, GitHub, Slack, `sk-` and Google API keys: 0 hits. Not a full scanner: run `gitleaks` or `trufflehog` over the full history before release. Known: a throwaway demo API token is in the history. |
| R10 | Real-PLC testing done and documented before any hardware compatibility claim | Open | Decision Q10. All device tests use simulators; `docs/connectors/` lists the gaps. |
| R11 | NFR targets re-baselined and measured on reference hardware (4-core/8-GB IPC or lower) | Partly | Measured on an Apple M4 laptop VM (10 vCPUs): [testing/phase-4/benchmarks.md](testing/phase-4/benchmarks.md). Repeat on the reference machine. NFR-05 (30-day soak) not run. |
| R12 | Licence approvals (ADRs) for any MPL/EPL/LGPL dependency actually shipped | Done for code | The only copyleft dependency shipped is `async-opcua` (MPL-2.0), ADR-0017, accepted at STOP GATE 3. `cargo deny` enforces it. Legal confirmation is R14. |
| R13 | Vendored `third_party/rumqttc` security patch: replace with an upstream release once it contains the `rustls-webpki` 0.103 and `rustls-pemfile` removal fixes | Open | ADR-0004, `third_party/rumqttc/PATCHES.md`. Needs permission to send the fix upstream. |
| R14 | MPL-2.0: `async-opcua`. Legal confirmation before public release | Open | ADR-0017. `serialport` and `tokio-serial` are not in `Cargo.lock`: RTU opens the device as a file (see `docs/connectors/modbus.md`), so only `async-opcua` remains. |
| R15 | Sparkplug `sparkplug_b.proto` from Eclipse Tahu is EPL-2.0: ADR and legal confirmation | Open | ADR-0013: the file is test tooling only (`testenv/sparkplug/`), the product has hand-written `prost` structs. Legal to confirm that this is enough. |
| R16 | Signing identity and first signed release | Partly | `v1.0.0-rc.1` (2026-12-21): release workflow green, draft release with tar.gz, deb, rpm, SBOM, `SHA256SUMS` and sigstore bundles; SHA256 of the aarch64 tarball matches `SHA256SUMS`; `gh attestation verify` exit 0. `cosign verify-blob` not run (no cosign on the dev Mac). The release was published as a draft, not a prerelease, so it was edited by hand; the workflow now passes `--prerelease` for tags with a hyphen. |
| R17 | `RUSTSEC-2026-0543` ignore (`chrono` unmaintained, via `async-opcua`) | Open | `.cargo/audit.toml`; review when `async-opcua` updates. |
| R18 | 30-day soak (NFR-05) | Open | Harness `testenv/soak/run.sh`; 1-hour and 4-hour runs (RSS flat after warm-up) are in [testing/phase-4/soak.md](testing/phase-4/soak.md). |
| R19 | Branch protection: optional require-1-review and `enforce_admins` | Open | Maintainer's choice. |
| R20 | Org 2FA | Open | Maintainer. |
