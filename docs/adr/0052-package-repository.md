# ADR-0052: apt and dnf repository

- **Status:** Accepted (the repository is not published yet: the maintainer still has to make the key)
- **Date:** 2026-12-30
- **Deciders:** maintainer
- **Requirements:** NFR-06

## Problem

An upgrade means downloading files and copying them to each gateway.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. A static, signed repository built by a script, on any web server | no service to run; works offline as a mirror | a signing key to keep |
| B. A hosted package service | no build of our own | a third party holds the packages and often the key |

## Decision

A. `deploy/repo/build-repo.sh` signs the apt index, the dnf metadata and each `.rpm`. It is run by
hand with a key that is **not** in CI. Hosting: GitHub Pages of this project. The maintainer makes
and keeps the key.

## Trade-offs and consequences

Whoever has the key can give every gateway that uses the repository a package of their choice: keep
it offline, with a passphrase, and publish its fingerprint in a second place. The repository must be
rebuilt for each release.

## Compatibility and licensing impact

None: no change of the packages or of a dependency.

## Evidence

`deploy/repo/test.sh` with the packages of 1.3.1: installed on Debian bookworm and Fedora, aarch64,
on 2026-12-30. x86_64 not installed.
