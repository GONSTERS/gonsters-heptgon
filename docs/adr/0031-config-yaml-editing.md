# ADR-0031: Editing the config file without losing comments

- **Status:** Accepted 2026-12-23 (Phase 6.0 stop gate)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-U04, FR-U05, FR-M01. Related: ADR-0008

## Problem

The UI changes single connections and sinks in a file people also edit by hand. Writing the whole file from the parsed
model would delete comments and layout. ADR-0008 chose a parser that only reads.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Write the whole file from the model | Simplest | Every comment and the layout are lost |
| `yaml-edit` 0.3.6 (Apache-2.0) | Lossless tree, edits single keys | Young; a second YAML parser that can disagree with the daemon's |
| **Replace the text of one list item, located with `serde-saphyr`** | No new dependency, same parser as the daemon; untouched text stays byte for byte | Comments inside the replaced item are lost |

## Decision

1. An edit replaces, inserts or removes one item of `connections` or `sinks`. The items are located by lines: the
   key at column 0, then each dash at the indentation of the first one. An item ends before the next line that is not
   blank or a comment and is indented no deeper than its dash. Comments directly above an item stay. A removed item
   also takes the comment lines that follow it without a blank line and are indented at least as far as its keys. `serde-saphyr`
   gives the source text of each scalar, so unchanged values keep their spelling.
2. After each edit the new text is parsed again. Every other item must be equal to before and the edited one equal to the
   request; otherwise nothing is saved and the user is sent to the YAML editor.
3. Lists in flow style at the top level (`connections: [...]`) are not edited by forms. The YAML editor handles them.
4. The diff before saving shows comments that would be lost.

## Trade-offs and consequences

Changing one point rewrites its whole connection, so comments between points of that connection are lost. If users
object, `yaml-edit` is the next candidate; the check in point 2 stays valid for it.

## Compatibility and licensing impact

No format change. No new dependency.

## Evidence

Spike on 2026-12-23, Linux aarch64 dev container, `serde-saphyr` 3.1.0 and `yaml-edit` 0.3.6, a 22-line config with
comments before, beside and inside items. Replacing the first, a middle and a flow-style last item by position kept all
other text and parsed again. `yaml-edit` also kept it when replacing the middle item. Not tested: tabs, CRLF line ends,
anchors, block scalars that contain `#`. These are required test cases in Phase 6.2.
