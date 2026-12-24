# ADR-0029: Asset templates

- **Status:** accepted under the autonomous mandate, to be reviewed
- **Date:** 2026-12-24
- **Requirements:** FR-D07 (part)

## Context

Sites have many identical machines. Repeating the point list per connection is long and error prone.

## Alternatives considered

| Option | Why not |
|---|---|
| YAML anchors and merge keys | no per-asset parameters |
| A templating engine (Jinja-like) | new dependency, logic in config, errors lose their line |

## Decision

A top-level `templates:` map of point lists. A connection names one with `template:` and gives `params:`.
Templates are expanded at load time, before validation, so all point rules apply to the result and the
daemon sees an ordinary config. Substitution is plain text `{name}` in `path`, `address` and
`description`: no arithmetic, nesting, conditions or includes.

## Consequences

- The config schema only gains optional fields; existing files load unchanged.
- One file can declare many points, so expansion is capped at 100,000 and parameters at 256 bytes.
- `heptgonctl config` shows the expanded points.
- Address offsets (`base + 2`) need one parameter per address. Revisit if that proves tedious.

## Compatibility and licensing impact

Additive config fields; no wire or storage change; no new dependency.
