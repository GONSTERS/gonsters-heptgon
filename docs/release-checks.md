# Release checks

Open items that must be resolved before the public release (decision Q9: public once
v1.0 development is complete). Do not treat any of these as done until it is ticked
with evidence.

| # | Check | Status | Evidence / notes |
|---|---|---|---|
| R1 | Copyright holder legal name in `NOTICE` and headers (placeholder: "GONSTERS") | Open | Decision Q8 |
| R2 | Name availability: crates.io `heptgon`, `heptgond`, `heptgonctl`, `heptgon-*` | Open | 2026-12-13: crates.io API returned 404 for `heptgon`, `heptgond`, `heptgonctl`, `heptgon-core`. That shows they are unclaimed today, not that they are reserved. |
| R3 | Name availability: GitHub org/user `heptgon` | Open | 2026-12-13: no user or org named `heptgon`. |
| R4 | Domain and trademark search for "Heptgon" | Open | Not started. Needs legal review. |
| R5 | Public repository name (`gonsters-heptgon` vs `heptgon`) | Open | |
| R6 | Code of conduct and security contact addresses | Open | Placeholders in `CODE_OF_CONDUCT.md` and `SECURITY.md` |
| R7 | Enable GitHub private vulnerability reporting on the public repo | Open | |
| R8 | Switch aarch64 CI to native ARM runners once public | Open | Decision Q3 |
| R9 | All commits DCO signed-off; no credentials, customer data or uncleared proprietary code in history | Open | Run a secret scan over full history |
| R10 | Real-PLC testing done and documented before any hardware compatibility claim | Open | Decision Q10 |
| R11 | NFR targets re-baselined and measured on reference hardware (4-core/8-GB IPC or lower) | Open | Decision Q11 |
| R12 | Licence approvals (ADRs) for any MPL/EPL/LGPL dependency actually shipped | Open | ADR-0003 |
