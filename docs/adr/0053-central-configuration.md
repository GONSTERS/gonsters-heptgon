# ADR-0053: central configuration of many gateways

- **Status:** Accepted
- **Date:** 2026-12-30
- **Deciders:** maintainer (item 10.4), written during an unattended run; the choice of way is open
  to review
- **Requirements:** FR-M01, FR-M04, FR-M07

## Problem

With many gateways, one change of a broker or an output is made by hand on each. Any way to do it
centrally can also be a way to take over every gateway at once.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| A. A script on the operator's machine that writes the files over SSH | nothing new on the gateway; uses the login and audit that exist | needs SSH and `sudo`; the operator's machine is the point to protect |
| B. Each gateway fetches a signed config from a server | works without inbound access | new code that runs as the daemon, keys to manage, rollback and replay to get right |
| C. Commands through the broker | no new network path | whoever writes to the broker controls the gateways; a control path, against the design |

## Decision

A: `deploy/fleet/apply.sh`. It checks every config first, changes one gateway after the other, stops
at the first failure, restores the old file when a reload is refused, and refuses a config that is a
link.

## Threat review

| Threat | What limits it |
|---|---|
| The operator's machine or SSH key is taken over | not limited by the script: it has `sudo` on the gateways. Keep the key protected. |
| A crafted inventory runs a command on the operator's machine | names are letters, digits, `_`, `-`; a target may not start with `-` and follows `--` |
| A process of the `heptgon-ui` user makes root write another file | a config that is a link is refused; the temporary file is made in a directory only root can write |
| A wrong file reaches all gateways | all files are checked first; one gateway at a time; stop at the first failure |
| Secrets travel or stay behind | configs hold references; the built files are in a `0700` temporary directory and are removed |

A file that passes the check but is wrong (another broker) is still applied to all. The dry run says
which gateways change, not what changes.

## Compatibility and licensing impact

None: no change of the daemon, the schema or a dependency.

## Evidence

`deploy/fleet/test.sh` (fake `ssh`, real `heptgonctl validate`): passed on 2026-12-30. Not tried
over real SSH.
