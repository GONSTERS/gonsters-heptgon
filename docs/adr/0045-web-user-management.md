# ADR-0045: Accounts can be managed in the web pages

- Status: Accepted (asked for by the maintainer, 2026-12-27)
- Requirements: FR-U02, FR-U09, NFR-06
- Changes: ADR-0032 (accounts were managed only with `heptgon-ui user`)

## Context

Adding a person or resetting a password needed a shell on the gateway.

## Decision

- An Engineer can list, add and remove users, change their role and set their password in the pages.
  The same guard as for the config applies: TLS and recent input, and each action is audited.
- Everyone can change their own password, with the current one. Wrong ones count as failed sign-ins.
- The pages do not remove or change the own account, and never leave the gateway without an
  Engineer. `heptgon-ui user` keeps no such limit: it is the way back in.
- A new password gets a new salt. The user's other sessions end, and so do the agent tokens they
  made, as after removing and adding them.
- The users file and its format stay as they are.

## Consequences

A stolen Engineer session can create accounts that outlast it. The audit trail names them.
