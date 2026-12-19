# ADR-0008: YAML parser for configuration

- **Status:** Proposed. Becomes Accepted when the Phase 1 pull request is approved.
- **Date:** 2026-12-19
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-M01 (YAML config, schema validation, helpful errors), FR-M02 (secrets never printed), FR-M03 (atomic validation on reload), NFR-07 (security checks)

## Problem

`heptgon-config` parses operator-written YAML into typed Rust structs. The parser must:

1. work with `serde` and `#[serde(deny_unknown_fields)]`, so typos are errors;
2. report **line, column and a source snippet**, and let us attach the **YAML path**
   (for example `connections[1].points[3].path`) to each error;
3. reject duplicate keys and multiple documents, and resist hostile input (alias bombs, deep nesting);
4. not apply the YAML 1.1 type guesses that break configs (`NO` becoming `false`);
5. be maintained, free of known advisories, and pass `cargo deny` (ADR-0003);
6. contain no `unsafe` and no C code (`unsafe_code = "forbid"`, prompt rule 5).

The default choice of the last few years, `serde_yaml`, is archived and marked deprecated.

## Alternatives considered

Facts from crates.io and the RustSec advisory database on 2026-12-19.

| Option | Version / last release | Licence | Findings |
|---|---|---|---|
| `serde_yaml` | 0.9.34+deprecated, 2024-03 | MIT/Apache-2.0 | Archived and deprecated. Pulls `unsafe-libyaml`. Rejected. |
| `serde_yml` | 0.0.13, 2026-05 | MIT/Apache-2.0 | RUSTSEC-2025-0068 (unsound and unmaintained fork). Rejected. |
| `serde_norway` | 0.9.42, 2024-12 | MIT/Apache-2.0 | Fork of `serde_yaml`. Depends on `unsafe-libyaml` (RUSTSEC-2023-0075, RUSTSEC-2024-0449). No release in a year. Rejected. |
| `serde_yaml_ng` | 0.10.0, 2024-05 | MIT | Same `unsafe-libyaml` dependency, stale. Rejected. |
| `yaml-rust2` + own serde layer | 0.13.2, 2026-11 | MIT/Apache-2.0 | Maintained and pure Rust, but it has no serde integration, so we would write and maintain the deserializer and the error locations ourselves. Rejected as too costly for a P0 requirement. |
| **`serde-saphyr`** | 3.1.0, 2026-12-13 | MIT OR Apache-2.0 | Pure Rust, `#![forbid(unsafe_code)]`, serde-native, YAML 1.2 typing, locations and snippets in errors, configurable parsing budget. See evidence. |

## Decision

Use **`serde-saphyr` 3.x**, confined to `heptgon-config`:

```toml
serde-saphyr = { version = "3", default-features = false, features = ["deserialize"] }
serde_path_to_error = "0.1"   # YAML path of the failing field
```

- Default features (`serialize`, `comments`) are off: Heptgon only reads YAML.
- The optional `include`, `include_fs` and `properties` features stay **off**. `!include` is
  rejected, and `${...}` is not interpolated by the YAML layer. Secret substitution
  (`${env:NAME}`, `${file:/path}`) is done by our own resolver after parsing, into
  `Secret<T>` values (FR-M02), so there is one place that handles secrets.
- Parse through `with_deserializer_from_str` wrapped in `serde_path_to_error`, then build our
  error from three parts: the YAML path, the line, column and snippet from `locations()`, and
  the **underlying cause**. The default display of a wrapped error says only
  "deserialization callback failed", so `heptgon-config` must walk the error source chain to
  recover the real message. This is covered by golden-file tests.
- Limits that `heptgon-config` enforces itself:
  - maximum config file size **1 MiB**, checked before parsing (the parser itself accepted a
    20 MB scalar in 0.17 s)
  - exactly one YAML document per file (the parser already rejects more)
  - file must be valid UTF-8
  - keep the parser's default budget (it stopped a 9-level alias bomb at 250,001 nodes in
    0.7 s) and its recursion limit (it rejected 100,000 levels of nesting in 1.3 ms)
- Only the Rust crate is in the parsing path. The generated JSON Schema (`schemars`) and the
  parser are independent; the schema is for editors and `heptgonctl schema`, and does not
  validate files at runtime.

## Trade-offs and consequences

- Error messages are the best of the candidates and match FR-M01, but their exact text is part
  of `serde-saphyr`'s behaviour. Golden tests pin our message format, so a parser upgrade that
  changes wording shows up as a test failure instead of a silent change.
- Plain scalars are coerced to strings: `site: 5` becomes `"5"`, and `1.0` stays `"1.0"`. This is
  usually convenient, but it means an id written as a bare number is accepted. Quoted strings
  are not coerced to numbers (`n: '5'` into `u32` fails). The config reference documents this,
  and id validation (ADR-0005 segment rules) applies to the resulting string.
- The crate is young and one-maintainer. It is isolated in one crate, and the call surface is
  small (`from_str` plus the path wrapper), so replacing it means changing one module.
- Supply chain: with only the `deserialize` feature, `serde-saphyr` brings in 13 other crates. Their licences are MIT/Apache-2.0, BSD-3-Clause (`encoding_rs` data tables) and Unicode-3.0, all on the `deny.toml` allow-list.

## Compatibility and licensing impact

- MIT OR Apache-2.0, accepted by `deny.toml`. `serde_path_to_error` is MIT OR Apache-2.0.
- No effect on wire contracts. The config file format is YAML 1.2.

## Evidence

Spike in the Linux aarch64 dev container, 2026-12-19, crate versions as resolved that day
(`serde-saphyr` 3.1.0, `serde_path_to_error` 0.1.20, `schemars` 1.x):

| Check | Result |
|---|---|
| Misspelled field with `deny_unknown_fields` | Rejected: `unknown field 'adress', expected one of 'path', 'address', 'unit'`, with line 4 column 20 and a snippet |
| Missing required field | Rejected with line, column and snippet |
| Duplicate mapping key | Rejected by default |
| Two documents in one file | Rejected: "multiple YAML documents detected" |
| Invalid UTF-8 bytes | Rejected: "input is not valid UTF-8" |
| `site: NO`, `no`, `0x1F`, `1.0` into `String` | Kept as the literal strings (YAML 1.2, no "Norway problem") |
| `site: null` or `~` into `String` | Rejected: "cannot deserialize null into string; use Option<String>" |
| `'5'`, `5.5`, `-1`, `yes` into `u32` | All rejected |
| Alias bomb (9 nested levels of 9 aliases) | Rejected by the default budget after 0.7 s: `budget breached: Nodes { nodes: 250001 }` |
| 100,000 nested sequences | Rejected: "recursion limit exceeded" in 1.3 ms |
| 20 MB scalar | **Accepted** in 0.17 s, so we add our own size limit |
| `connections: !include other.yaml` | Rejected (feature not enabled) |
| YAML path via `serde_path_to_error` | `connections[1].points[1].adress` and `connections[0].points[0].path`, exact |
| `schemars::schema_for!` on the same structs | Works (derive only, no interaction with the parser) |
| `cargo audit` | 0 vulnerabilities (27 crates in the probe, using the chosen feature set) |
| `cargo deny check` | advisories, bans, licenses and sources ok |
| `unsafe` in the crate | `#![forbid(unsafe_code)]` in `lib.rs` and `main.rs` |
