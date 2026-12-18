# Governance

## Ownership

Heptgon is owned by GONSTERS and released under the Apache License 2.0. GONSTERS holds
the copyright and the project name.

## Roles

- **Maintainers** (GONSTERS staff) review and merge changes, cut releases, own the
  roadmap and handle security reports. The current maintainer list is in
  [`MAINTAINERS.md`](MAINTAINERS.md).
- **Contributors** are anyone who submits a signed-off (DCO) pull request.

## Decisions

- The product specification is [`docs/PRD.md`](docs/PRD.md). Changes to scope or
  requirements are made by amending the PRD in a reviewed pull request.
- Architecture and dependency decisions are recorded as ADRs in
  [`docs/adr/`](docs/adr/). An ADR is accepted when a maintainer approves its pull request.
- Work is delivered in phases with stop gates (see [`docs/plans/`](docs/plans/)). A phase
  starts only after its plan is approved.
- Expanding scope beyond the v1.0 non-goals (device write-back, web UI, historian or
  other UNS consumers, Windows) requires an explicit maintainer decision recorded in
  the PRD.

## Releases

Heptgon follows [Semantic Versioning](https://semver.org/). Releases include an SBOM
and signed artifacts, and follow the checklist in
[`docs/release-checks.md`](docs/release-checks.md).

## Code of conduct

Everyone participating is expected to follow [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).
