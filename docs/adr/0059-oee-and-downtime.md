# ADR-0059: OEE and downtime as derived points

- **Status:** Accepted
- **Date:** 2026-12-31
- **Deciders:** maintainer (phase 11 plan)
- **Requirements:** FR-D07

## Problem

OEE and downtime are a common wish. They need time and counters over a shift, which an expression
does not have. A script can do it, but scripts are off by default and everybody would write the
formula again.

## Decision

A derived point `oee` with the signals of the machine gives one number. Shifts are a signal
(`reset`), not clock times in the config.

## Consequences

- No time zones or shift calendar. Planned breaks count as stopped time.
- No reasons for a stop.
- The counts are in memory and start again on a restart or a reload of the connection.
- Each point keeps its own counts; points with the same signals give numbers that fit together.
