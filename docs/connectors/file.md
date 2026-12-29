# File ingestion

Reads values that another program writes to a file ([ADR-0039](../adr/0039-file-ingestion.md)).
**Read only.** Requirements: FR-C08, FR-C05, FR-M07.

```yaml
connector: file
file: { name: line1/values.csv }
points:
  - { path: temperature, address: 'temp', type: float64 }
```

```sh
sudo install -d -o root -g heptgon -m 0750 /var/lib/heptgon-ingest
```

Give the writing program write access to a subdirectory. The daemon needs read access only.

## Formats

- `.csv`: the first line names the columns, a point address is a column name. The last line that
  ends with a line break is read. Commas in a field need quotes. No line breaks inside a field.
- `.json`: a point address is a JSON Pointer (`/line/temperature`). At most 1 MiB and 100,000 JSON values. Replace the file
  with a rename, so that a half written document is never read.

Bool cells are `true`, `false`, `1` or `0`. An empty cell, `null`, or a missing column or member is
bad (`source_reported`).

The modification time of the file is the source timestamp. A writer that stops keeps its last
value; compare the source time, or set `stale_after_s`.

## Security

Whoever can write in the ingest directory decides the values that are published.
