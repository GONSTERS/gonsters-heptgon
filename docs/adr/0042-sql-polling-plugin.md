# ADR-0042: SQL polling as a plugin, PostgreSQL first

- **Status:** Accepted
- **Date:** 2026-12-26
- **Deciders:** maintainer (plan `phase-5.2-5.4.md`, section 5 and Q4)
- **Requirements:** FR-C08, FR-M07, FR-C07

## Problem

Poll a database without putting a database driver in the daemon, and without a way to change data.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| `tokio-postgres` in a plugin | pure Rust, async, MIT/Apache | a new dependency tree |
| `sqlx` | several databases | much larger, and only PostgreSQL is wanted now |
| A driver in the daemon | nothing to install | the driver and its risks run inside the gateway |

## Decision

`heptgon-plugin-sql`, with `tokio-postgres` and `tokio-postgres-rustls` (`rustls`, `ring`). One fixed
query per connection, at most one row, a point address is a column name.

Read only in layers: the query starts with `select` or `with`; it is prepared, so the server takes one
statement; it runs in a `READ ONLY` transaction; a superuser is refused. TLS with a verified certificate
is the default. A database error is reported by its SQLSTATE only, because its text can quote data.

## Trade-offs and consequences

- A `select` can still call a function with effects outside the transaction. Only the rights of the
  database user stop that, so the documentation requires `SELECT` only.
- `numeric`, `date`, `timestamp` without time zone and other types need a cast in the query.
- The program is not yet in the packages: the operator builds and installs it.

## Compatibility and licensing impact

No change of the config schema, the plugin protocol or a wire contract. `cargo deny` passes unchanged.

## Evidence

`cargo test -p heptgon-plugin-sql` against PostgreSQL 17 (`testenv/simulators/postgres`): 8 passed.
