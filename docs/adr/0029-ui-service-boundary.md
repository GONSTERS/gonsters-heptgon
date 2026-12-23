# ADR-0029: Web UI as a separate service; config ownership

- **Status:** Accepted 2026-12-23 (Phase 6.0 stop gate)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-U01, FR-U05, FR-U06, FR-U07, FR-M03, FR-M05. Related: ADR-0011, ADR-0012

## Problem

The UI must view, change, apply and roll back the config. The daemon moves plant data, has no write access to its
config, and its API is loopback only. Something has to serve browsers and write the file.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| UI inside `heptgond` | One program | The data process serves browsers and gains config write access |
| **Separate service `heptgon-ui`** | Optional; a crash does not touch data; write access in one small place | A second service and package |
| Static pages behind the user's web server | No new service | The daemon still needs write access; users build login and TLS |

## Decision

1. `heptgon-ui` is a crate and binary with its own package, image and system user `heptgon-ui`. It may depend on
   `heptgon-core`, `heptgon-config` and `heptgon-api`. `heptgond` never depends on it.
2. It reaches the daemon only through the loopback API. When the environment variable `HEPTGON_SHARED_TOKEN_FILE`
   holds an absolute path, the daemon writes a second copy of the token there with mode `0640`; the UI package sets the
   variable with a systemd drop-in. The token file itself stays `0600`, and without the variable nothing changes. Every
   member of the file's group can manage the daemon.
3. The YAML file stays the only source of truth. `heptgon-ui setup` moves it to `/etc/heptgon/managed/`, writable by
   `heptgon-ui` and readable by group `heptgon`, and leaves a symlink at `/etc/heptgon/heptgon.yaml`. `setup --undo` reverts.
4. Order of a change: daemon check, user confirms the diff, compare the file hash, store the old version, atomic rename,
   reload. If the reload is refused, the old version is put back.
5. New daemon endpoints under `/v1`, all additive: `connections/{id}/values`, `events`, `config/check`,
   `config/test-read`, `config/browse`, `secrets`.
6. Secret values go to the daemon, which writes `0600` files in its state directory. No endpoint returns a value.

## Trade-offs and consequences

- The daemon gains one write path of its own: secret files. Names are restricted to `[a-z0-9-]`, so a name cannot leave
  the directory.
- `config/test-read` lets a token holder make the gateway connect to any address. The token already allows a reload with
  any config, but only from a file on disk, so this widens what a stolen API token can do. It is audited and rate limited.
- If the UI service dies between rename and reload, the file is newer than the running config. The file has already passed
  the daemon's check, so a daemon restart still starts.

## Compatibility and licensing impact

No change to the config schema and none to wire contracts. No new dependency by itself.

## Evidence

`deploy/packaging/postinst` creates `/etc/heptgon` as `root:heptgon` `0750`. `resolve()` in
`crates/heptgon-config/src/secret.rs` refuses secret files that group or others can read, so another user cannot
provide them. `diff()` in `crates/heptgond/src/reload.rs` refuses node and API changes at run time.
