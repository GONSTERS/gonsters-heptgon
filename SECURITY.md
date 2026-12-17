# Security Policy

## Supported versions

Heptgon is pre-alpha. Until v1.0 is released, only the latest commit on `main`
receives security fixes.

## Reporting a vulnerability

Do **not** open a public issue for security problems.

Report privately through GitHub's **"Report a vulnerability"** button on the
repository's Security tab (private vulnerability reporting). A dedicated security
contact address will be published before the public release
(see [`docs/release-checks.md`](docs/release-checks.md)).

Please include affected versions or commits, steps to reproduce, and the impact you
expect. We aim to acknowledge reports within 5 working days.

## Security design commitments

- Southbound connectors are **read-only**. v1.0 has no device write or control path.
- The management API binds to `127.0.0.1` by default and requires a token.
- External connections support TLS. The service runs as a non-root user.
- Secrets come from environment variables or protected files and are never logged.
- Configuration changes are audited.
- Dependencies are checked with `cargo-deny` and `cargo-audit` in CI, and each
  release ships an SBOM.
