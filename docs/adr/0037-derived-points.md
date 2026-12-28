# ADR-0037: Derived points with an own expression grammar

Status: accepted (2026-12-25)

## Context

FR-D07 asks for aggregation and safe expression rules.

## Decision

Derived points are points of a connection that the daemon computes. Expressions use a small grammar
with an own parser in `heptgon-config`: no library, no scripting engine, no file or network access,
bounded length, depth and inputs. Values are computed as `f64`. Inputs are read points of the same
connection; the phase plan said "same asset", but one connection keeps reload simple and leaves no
dependency between connections. A derived point cannot use another one, so there are no cycles.

## Consequences

Integers beyond 2^53 lose precision. Combining points of two connections needs a later decision.

## Update (2026-12-27, FR-D11)

Inputs may name another connection as `<connection>:<path>`. The daemon looks them up by connection
and path and relinks after each change of the running points, so a reload of one connection needs no
restart of another. There are still no cycles, because a derived point cannot use a derived point.


## Update (2026-12-28, FR-D12 and FR-D13)

A derived point can use a derived point. The loader refuses a cycle over all connections and names
its points; the daemon computes inputs before the points that use them. Filters (`lowpass`, `mean`,
`median`, `rate`) keep a bounded number of readings per point.
