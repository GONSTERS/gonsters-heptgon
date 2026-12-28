# Security Policy

This file is the policy for everything about security and vulnerabilities in Heptgon. How the
product protects itself is described in [docs/security.md](docs/security.md).

## Supported versions

Security fixes go to the latest 1.x release and to `main`. No fixed support period is promised.

## Reporting a vulnerability

Do **not** open a public issue for security problems.

Report privately through GitHub's **"Report a vulnerability"** button on the
repository's Security tab (private vulnerability reporting). You can also report by email to barlian.gumay@gonsters.com.

Please include affected versions or commits, steps to reproduce, and the impact you
expect.

## What happens with a report

These are targets of a small project, not a guarantee.

| Step | Target |
|---|---|
| Acknowledge the report | 5 working days |
| Say whether we confirm it, and how severe it is | 10 working days |
| Fix a critical or high one, or publish a way to avoid it | 30 days |
| Fix a medium or low one | the next release |

1. The report and the discussion stay private until a fixed release is out.
2. A confirmed vulnerability gets a draft GitHub Security Advisory, and a CVE is requested for it.
3. The fix is released, then the advisory is published with the affected and fixed versions, the
   impact and what to do. The release notes name it.
4. The reporter is credited unless they prefer not to be.
5. A vulnerability in a dependency is reported to its maintainers.

If you ship Heptgon in your own product and find or fix a vulnerability in it, please tell us the
same way.

## Records

Every security audit, review, scan or fuzzing run is written down in
[docs/security-reports/](docs/security-reports/README.md), also when nothing was found, and so is every
vulnerability once it is fixed. A record says what was checked, on which version, with which commands,
the result and what was **not** checked.

**This repository is public: nothing about a vulnerability that is not fixed yet is committed.** It is
kept in the draft advisory, and notes on the maintainer's machine in `docs/security-private/`, which
git ignores.

## Automated checks

- `cargo deny` and `cargo audit` run in CI; `cargo audit` also runs weekly on `main`.
- Each release ships an SBOM, checksums, signatures and build provenance
  ([release process](docs/release-process.md)).
- The decoders of the connectors are fuzzed (ADR-0048).

No independent security audit or penetration test has been made.

## Accepted exceptions

| What | Why | Review |
|---|---|---|
| RUSTSEC-2026-0543 ignored by `cargo audit` | `chrono` is unmaintained, no vulnerability; comes with `async-opcua-types` (ADR-0017) and `rskafka` (ADR-0049) | when `async-opcua` or `rskafka` updates, or at the next phase |
| `rumqttc` is a patched copy in `third_party/` | upstream depends on a `rustls-webpki` with five advisories ([PATCHES.md](third_party/rumqttc/PATCHES.md), ADR-0004) | remove once upstream releases the fixes |

A new ignore needs a reason, a reference and a review point, and a row here.

## Security design commitments

- Southbound connectors are **read-only**. There is no device write or control path.
- The management API binds to `127.0.0.1` by default and requires a token.
- External connections support TLS. The service runs as a non-root user.
- Secrets come from environment variables or protected files and are never logged.
- Configuration changes are audited.
