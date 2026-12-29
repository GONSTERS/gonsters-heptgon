# SQL polling (PostgreSQL), experimental

Runs one fixed query and publishes the columns of its row. It is a [plugin](../plugins.md), so the
database driver stays out of the daemon ([ADR-0042](../adr/0042-sql-polling-plugin.md)). FR-C08.

## Install

The `heptgon` package installs it as `/usr/lib/heptgon/plugins/heptgon-plugin-sql`. The release
tarball holds it next to `heptgond`; the container image does not hold it. From source, build it and
put it in the plugin directory, owned by root and not writable by others:

```
cargo build --release -p heptgon-plugin-sql
sudo install -D -o root -g root -m 0755 target/release/heptgon-plugin-sql /usr/lib/heptgon/plugins/heptgon-plugin-sql
```

## Database user

Give Heptgon a user of its own that may only read what it publishes:

```sql
CREATE ROLE heptgon LOGIN PASSWORD '...';
GRANT SELECT ON press_status TO heptgon;
```

The plugin only runs a query that starts with `select` or `with`, as one statement, in a `READ ONLY`
transaction, and refuses a superuser. **None of this replaces the rights of the user:** a `select` can
call a function that acts outside the transaction.

## Config

```yaml
connections:
  - id: mes
    connector: plugin
    asset: line1/press01
    plugin:
      path: /usr/lib/heptgon/plugins/heptgon-plugin-sql
      settings:
        host: db.example
        database: plant
        user: heptgon
        query: select speed, state, updated_at from press_status where id = 1
      secrets:
        password: ${file:/etc/heptgon/secrets/db-password}
    points:
      - { path: speed, address: speed, type: float64 }
      - { path: state, address: state, type: string }
      - { path: updated, address: updated_at, type: datetime }
```

| Setting | Default | |
|---|---|---|
| `host` | required | name, address, or the directory of a Unix socket |
| `port` | `5432` | |
| `database`, `user` | required | |
| `query` | required | one `select` or `with` without parameters; no comment before it |
| `tls` | `verify` | `off` sends the data unencrypted |
| `ca_file` | system CAs | PEM file of the CA that signed the server's certificate |

The only secret is `password`.

## Values and quality

The address of a point is a column name. Supported: `boolean`, `smallint`, `integer`, `bigint`,
`real`, `double precision`, `text`, `varchar`, `char`, `name`, `bytea`, `timestamptz`, `json`,
`jsonb`. Cast anything else in the query, for example `total::float8` or
`updated AT TIME ZONE 'UTC'`.

A point is `bad` when the query gives no row or `NULL`, when the value does not fit the declared type,
when it is not a finite number, or when a text, byte or JSON value is over 64 KiB.
A row of more than 1 MiB as text is not fetched at all: the size is asked first, so the query runs
twice for each read, and a write inside a `with` is refused. More than one row is
an error for all points: write `order by ... limit 1`. A server error or a lost connection makes the
points `bad` and the daemon reconnects. The server ends a query after 8 s.
Texts, bytes and JSON of one reply may take 512 KiB together; further cells are bad.

The source time of a value is the time of the read.

## What the tests do not show

PostgreSQL 17 only. No load test, no failover, no SCRAM channel binding and no connection pooler was
tried.
