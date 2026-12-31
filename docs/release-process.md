# Release process

For the maintainer. Nothing here runs by itself except the build; **the tag, the review of the draft and the publication are manual steps.**

## Before the tag

1. Every open release check (maintainer's list) is closed with evidence or accepted as a known limit in the release notes.
2. `main` is green: lint, tests on both architectures, chaos, coverage, `cargo deny`, `cargo audit`, SBOM, package checks.
3. The version is set in `Cargo.toml` (`[workspace.package] version`) and `Cargo.lock` is committed. Set the same version for `heptgon` in the package metadata of `crates/heptgon-ui/Cargo.toml` (twice: `1.2.3-1` for deb, `1.2.3` for rpm); `deploy/packaging/smoke.sh` fails otherwise. `CHANGELOG` or the release notes list the changes.
4. The benchmark numbers quoted were measured on the hardware you name in the notes (NFR-01, 02, 03, 04, 05).

5. The user manual, in English and Indonesian, covers every change a user can see or use. This is
   also due at the end of each phase, in the pull request of the phase.

## Tag and build

```
git tag -s vX.Y.Z -m "Heptgon vX.Y.Z"
git push origin vX.Y.Z
```

The `release` workflow builds both architectures natively, then makes: `heptgon-X.Y.Z-linux-<arch>.tar.gz`, the `.deb` and `.rpm` of `heptgon` and `heptgon-ui`, the CycloneDX SBOMs,
`SHA256SUMS`, a Sigstore bundle (`*.sigstore.json`) per file (keyless, from the workflow's OIDC identity), and a build provenance attestation.
It creates a **draft** release. A dry run without a tag: *Actions, release, Run workflow* (builds and keeps the files as workflow artifacts; signs and publishes nothing).

## Check the draft

```
sha256sum -c SHA256SUMS
cosign verify-blob --bundle heptgon-X.Y.Z-linux-x86_64.tar.gz.sigstore.json \
  --certificate-identity-regexp 'https://github.com/GONSTERS/gonsters-heptgon/.github/workflows/release.yml@refs/tags/vX.Y.Z' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com heptgon-X.Y.Z-linux-x86_64.tar.gz
gh attestation verify heptgon-X.Y.Z-linux-x86_64.tar.gz --repo GONSTERS/gonsters-heptgon
```

Install the packages in clean machines (`deploy/packaging/smoke.sh` does it in containers). Then publish the draft.

## Container images

Publishing the release starts `.github/workflows/image.yml`, which pushes `ghcr.io/gonsters/heptgon`
and `ghcr.io/gonsters/heptgon-ui` for both architectures. After the first run, set both packages to
public in the settings of the organisation: GitHub creates them private.

## Not done by the workflow

- Publishing crates (all crates are `publish = false`).
- Announcing, and the legal checks (name, trademark, licences).
