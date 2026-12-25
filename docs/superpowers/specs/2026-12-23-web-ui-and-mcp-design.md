# Web UI and MCP access: design

- **Status:** draft, waiting for maintainer approval
- **Date:** 2026-12-23
- **Requirements:** changes FR-M08; adds FR-U01 to FR-U09 and FR-A01 to FR-A04 (section 10)
- **Decided by the maintainer:** full management from the UI (view, edit, apply, roll back); a separate
  optional service (approach 2); an MCP server for AI agents; no generic, templated look
- **Marked "call":** chosen by the author of this document, open to correction

## 1. Intent

Heptgon is configured with a YAML file and a command-line tool. Some OT engineers and integrators prefer a
screen. They should be able to install Heptgon, connect a device, see its values arrive and fix a fault
without opening a terminal again after setup. AI agents should be able to answer "why is this connection
down?" and prepare a config change that a person then approves.

## 2. Goals, non-goals, anti-goals

**Goals**
1. Everything the config file can express can be viewed and changed from the UI, with a raw YAML editor for
   what a form does not cover.
2. The YAML file stays the only source of truth. `heptgonctl` and hand edits keep working.
3. The UI is optional. Without the package, the daemon behaves as it does today.
4. An agent can read and propose. Only a signed-in person can apply.

**Non-goals:** historian or long trends, custom dashboards, alarm notification, fleet management (one UI
serves one gateway), writing to devices, SSO/LDAP, a desktop or mobile app, Windows.

**Anti-goals:** the project has failed if
- a fault in the UI interrupts data delivery;
- the UI can bring the gateway into a state from which it does not start;
- the UI silently overwrites a hand edit;
- a screen shows old values as if they were current;
- it looks like a stock admin template.

## 3. Constraints

- Southbound stays read-only (FR-M07). No UI control and no MCP tool may write to a device.
- The daemon API stays on loopback (ADR-0012). Changes under `/v1` are additive.
- No `unsafe`; dependencies pass `cargo deny`; no Node.js, CDN or internet access on the gateway.
- Secrets never appear in logs, API answers, the browser, the config history or MCP answers.
- NFR-01 to NFR-03 must not regress with the UI installed and one browser open.
- The soak host is not touched before the soak ends (about 2027-01-21).

## 4. Approaches

| Approach | Gains | Costs |
|---|---|---|
| 1. UI inside `heptgond` | one program, simplest install | the process that moves plant data also serves browsers and needs write access to its config |
| **2. Separate service `heptgon-ui`** (picked) | really optional; a UI crash does not touch data; only this service can write the config; login and TLS live here | a second service to install and maintain |
| 3. Static pages behind the user's web server | no new service | the daemon still needs config write access; users assemble login and TLS themselves |

The maintainer picked 2, because the UI is meant as an option and the daemon keeps its least privilege.

## 5. Architecture

```
browser  --HTTPS-->  heptgon-ui  --loopback + token-->  heptgond  -->  broker
AI agent --MCP---->      |                                  |
                         +-- writes --> config file --reads-+
                         +-- users, versions, proposals (own state directory)
```

**`heptgon-ui`** (new crate and binary, new `.deb`/`.rpm`, new container image) serves the pages, handles
login, edits the config file, keeps versions and hosts MCP. It runs as its own system user `heptgon-ui`,
with the same systemd hardening as the daemon. It depends on `heptgon-config` and `heptgon-api` types.

**Technology (call):** Rust with Axum for the service; TypeScript and Svelte for the pages, compiled and
embedded in the binary. A Rust-only build must still work without Node.js for people who do not touch the UI.
The npm lockfile gets licence and advisory checks in CI under the same policy as ADR-0003.

### 5.1 Additions to the daemon (all additive)

| Addition | Purpose |
|---|---|
| `GET /v1/connections/{id}/values` | last value, quality, reason, source and edge time per point. Bounded by the number of points |
| `GET /v1/events?after=<n>` | the last 500 state changes, reloads and broker outages, kept in memory |
| `POST /v1/config/check` | runs the complete reload validation on a YAML body, including secret resolution, and returns what would be added, removed and restarted. Applies nothing |
| `POST /v1/config/test-read`, `POST /v1/config/browse` | like the existing calls, for one connection of a YAML body that is not saved. Same limits and audit |
| `PUT /v1/secrets/{name}`, `GET /v1/secrets` | store a secret as a `0600` file in the daemon's state directory; list names only. A value can never be read back |
| option to make the token file readable by a group | `heptgon-ui` runs as another user. Default stays `0600` |

The secrets endpoint exists because the config refuses plain passwords and the daemon refuses secret files
that others can read. Without it, a UI user would need a terminal for every broker password.

`GET /v1/config` currently reports `"connector": "sim"` for every connection. This must be fixed first. The
UI edits the file itself, not this answer, because the answer omits fields.

### 5.2 Config ownership

The package keeps `/etc/heptgon` owned by root. `heptgon-ui setup` (run once, as root) moves the config to
`/etc/heptgon/managed/heptgon.yaml`, a directory only `heptgon-ui` can write and the `heptgon` group can
read, and leaves a symlink at the old path. The daemon, `heptgonctl` and the systemd unit need no change.
`heptgon-ui setup --undo` restores the original layout.

### 5.3 Saving a change

1. The UI edits a draft. The running config is untouched.
2. `heptgon-ui` changes only the affected block in the YAML text. Comments outside that block survive. If a
   comment inside it would be lost, the diff shows that before saving.
3. `POST /v1/config/check` validates the result. Errors appear at the field, with line numbers in YAML view.
4. The user sees the text diff and which connections and sinks will restart, then confirms.
5. The service checks that the file on disk still has the hash the draft started from. If not, it stops and
   offers to redo the draft on the new file.
6. It stores the old version, replaces the file atomically and asks for a reload.
7. If the daemon refuses, the old version is put back and the reason is shown. If the service dies between
   steps 6 and 7, it compares file and running config at its next start and reports the difference.

**Versions:** the last 50, with time, user and optional note (call). Rollback is a normal change that starts
from an old version, so it passes the same checks and diff.

**Limits that stay:** node id, enterprise, site, hierarchy and API settings cannot change while the daemon
runs (ADR-0011). The UI shows them read-only and says why. Deleting a connection leaves its last retained
messages on the broker; the confirmation says so.

**First run:** when no config exists (after `heptgon-ui setup`), the UI asks for node, site, hierarchy, one
broker without password and a first connection (a simulator, because a config without a connection is not
valid), and writes the first file. The daemon is started once by a systemd path unit shipped with the UI
package. An invalid file must not cause a restart loop. Containers have no first run: the UI container does
not see the config file.

## 6. Access and security

- **Listen address:** loopback by default. Any other address requires TLS; the service refuses to start
  otherwise. `setup` can create a self-signed certificate and prints its fingerprint.
- **Accounts:** local, created with `heptgon-ui user add`. No default password. Argon2id hashes.
- **Roles (call):** *Viewer* sees status, values and config. *Engineer* also tests, edits, applies, rolls
  back, stores secrets, and approves proposals.
- **Browser protection:** `HttpOnly`, `Secure`, `SameSite=Strict` session cookie; origin and host checks;
  strict content security policy; login rate limit; sessions end after 12 hours or 30 idle minutes (call).
- **Audit:** every login, test, browse, save, rollback, secret change and proposal decision is one log line
  with the user name, in the daemon's existing format. The daemon still logs its own side.
- **Untrusted text:** names and values from devices and brokers are always rendered as text.
- A stolen Engineer session can change what is read and where it is published. `docs/security.md` must say so.

## 7. Screens

| Screen | What it does |
|---|---|
| **Overview** | the path of the data: sources, queues, brokers. Problems first, each with its cause and next step |
| **Connection** | state, errors, points with live value, quality and age. A sparkline covers the time the page is open; nothing is stored |
| **Assets** | the ISA-95 tree with each point's topic; copy topic, preview payload |
| **Outputs** | broker connection, queue depth, age, drops, replay progress; Sparkplug births and primary host |
| **Edit connection** | protocol, connection settings, points, in one flow with a test read before saving. OPC UA adds browse and tick |
| **Points table** | keyboard editing, paste from a spreadsheet, CSV import with the same rules as `heptgonctl import` |
| **Changes** | current draft, versions, diff, rollback, proposals from agents |
| **YAML** | the raw file, with the same check, diff and save path |
| **Activity** | events and audit entries of this service on one timeline |
| **Settings** | users (view), agent access, secrets (names only), diagnostic bundle without secrets |

Forms come from the generated JSON Schema, so a new connector gets a usable form without UI work; labels,
help text and examples are added per protocol.

**States every screen must handle:** nothing configured yet; daemon unreachable (last values are greyed with
their age, never shown as live); stale and bad values with reason; 1 and 20,000 points; Viewer role.

Languages: Indonesian and English, chosen per user. Light and dark. Keyboard operable, WCAG 2.2 AA. Status is
never colour alone. Works from tablet width up; Overview and Connection also on a phone.

## 8. Visual direction

The look is decided on mockups, before any page is built. Three screens are drawn with real Heptgon content
(the simulator config, real error codes, real topics): Overview with one fault, Connection with live
values, and Edit connection up to the diff. The maintainer approves them or sends them back.

Rules for the mockups:
- The memorable element is the data path on the Overview: an outage must be visible as *where* the flow
  stops and what is piling up, without reading a table. Everything else stays quiet.
- Tables are tables. No grid of identical rounded cards, no gradient decoration, no row of big numbers with
  small labels, no capital-letter eyebrow labels, no decorative icons.
- Colour is reserved for state. A healthy plant looks calm.
- Palette and typeface are chosen for this product and explained, not framework defaults. Fonts are bundled
  and their licence is checked.
- Digits align in columns. Values do not make the layout jump when they update.
- Text says what happened and what to do: "Press 01 does not answer at 10.0.4.12:502. Check the cable or the
  address." Buttons name the action: "Apply 3 changes".
- Motion only shows a change of state, and respects reduced motion.

## 9. MCP for AI agents

`heptgon-ui` serves MCP over streamable HTTP at `/mcp`, off by default. An Engineer creates one token per
agent, with a name, a scope (*read* or *read and propose*) and an expiry; the token is shown once. Library:
the official Rust SDK `rmcp` (Apache-2.0), confirmed in an ADR.

| Tool | Scope | Does |
|---|---|---|
| `get_status`, `list_connections`, `get_connection`, `list_outputs` | read | state, errors, counters, queues |
| `read_values` | read | last known values, with quality and age |
| `list_events` | read | recent state changes |
| `get_config`, `get_config_schema` | read | config with secret references only; schema per connector |
| `diagnose_connection` | read | collects state, recent errors and the matching troubleshooting text |
| `test_read`, `browse_source` | read | on **saved** connections only, rate limited and audited |
| `check_change` | propose | validates a change and returns errors or the diff |
| `propose_change` | propose | stores a change with a reason for a person to review |

- There is no tool to apply, approve, roll back, reload, store a secret or write to a device.
- A proposal appears on the Proposals page with agent name, reason, diff and affected connections. An Engineer
  applies it through section 5.3 or rejects it. If the config changed since, it is marked outdated and must
  be checked again.
- An agent cannot make the gateway contact a new address: unsaved connections cannot be tested through MCP.
- Values, names and errors from devices can contain text aimed at the agent. Tool answers mark them as data.
  The approval step is the actual safeguard.

## 10. PRD and record changes

- Non-goals and FR-M08: the web UI is authorized as a separate optional component; **write-back stays
  unauthorized**.
- New P1 requirements. UI: FR-U01 optional service, FR-U02 login, roles and TLS, FR-U03 live status and
  values, FR-U04 edit and test, FR-U05 check, diff, apply and roll back, FR-U06 secrets, FR-U07 first run,
  FR-U08 accessibility and languages, FR-U09 audit. Agents: FR-A01 MCP read tools, FR-A02 proposals, FR-A03
  human approval, FR-A04 per-agent tokens.
- ADRs: UI service and process boundary; frontend toolchain and npm policy; YAML editing; UI authentication;
  MCP library and trust model.
- `CLAUDE.md`, `docs/security.md`, `docs/operations.md` and packaging docs follow.

## 11. Delivery

This is Phase 6. Each step has its own plan, STOP GATE and release.

| Step | Contains | Usable result |
|---|---|---|
| 6.0 | mockups; ADRs; PRD change; fix of `/v1/config` | approved look, no product code beyond the fix |
| 6.1 | service, setup, login, TLS, Overview, Connection, Assets, Outputs, Activity, packages | a safe read-only UI |
| 6.2a | config check, setup, versions, apply, rollback, YAML editor, diff | safe editing and recovery |
| 6.2b | connection and sink forms, points table, paste, CSV | changes without writing YAML |
| 6.2c (built) | test read and browse of an unsaved connection, secret store | try before saving; new passwords from the UI |
| 6.2d (built) | first run on an empty install | a new user connects the simulator |
| 6.3 (built) | MCP, agent tokens, proposals | agents can diagnose and propose |

6.2 needs the open connector and CSV pull requests merged first, because forms and import build on them.

**Proof per step**
- 6.1: killing `heptgon-ui` during publishing loses no sample; a non-loopback address without TLS is refused;
  NFR-01 to NFR-03 measured with the UI running.
- 6.2: tests for a hand edit during a draft, a refused reload, a crash between write and reload, comment
  preservation, and secrets absent from every answer, log and version. A person who has not used Heptgon
  connects the simulator from an empty install without a terminal after setup.
- 6.3: a test lists the MCP tools and fails if one can apply or write; an outdated proposal cannot be applied.
- All: browser tests of the main flows in both themes and languages, automated accessibility checks.

## 12. Left to the builder

Internal module layout, the YAML editing technique, polling intervals, page routing, component structure,
how placeholder assets keep the Rust-only build working, storage format of users, versions and proposals,
and the exact names of new config options.
