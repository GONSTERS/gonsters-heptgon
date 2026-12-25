// Spreadsheet cells from the clipboard as CSV, for `/api/config/csv` (FR-U04).

// Unrolled, so that a quote that is never closed does not backtrack.
const QUOTED = /"([^"]*(?:""[^"]*)*)"(?=\t|\r?\n|$)/y;
const PLAIN = /[^\t\r\n]*/y;

const match = (pattern: RegExp, text: string, at: number) => {
  pattern.lastIndex = at;
  return pattern.exec(text);
};
const tabs = (text: string) => text.split('\t').length - 1;

const quoted = (cell: string) => (/[",\t\r\n]/.test(cell) ? `"${cell.replaceAll('"', '""')}"` : cell);

/** Rows stay on their lines, so that the line of an error is the line of the sheet. */
export function asCsv(text: string): string {
  // Without a tab in the header there are no cells: it is CSV already.
  if (!/^[^\r\n]*\t/.test(text)) return text;
  const columns = tabs(/^[^\r\n]*/.exec(text)![0]);
  let out = '';
  let row: string[] = [];
  let at = 0;
  while (at < text.length) {
    // A spreadsheet quotes a cell only for a line break or a tab; other quotes are text of the cell.
    // So are two quotes that have a row's worth of tabs between them: they would swallow rows.
    // shortcut: a cell with that many tabs of its own is split, and the check of the CSV says so.
    const found = match(QUOTED, text, at);
    const inside = found?.[1]!;
    const cell = found && /[\t\r\n]/.test(inside) && tabs(inside) < columns ? found : undefined;
    const all = cell ? cell[0] : match(PLAIN, text, at)![0];
    row.push(quoted(cell ? inside.replaceAll('""', '"') : all));
    at += all.length;
    if (text[at] === '\t') {
      at++;
      if (at === text.length) row.push('');
      continue;
    }
    at += text.startsWith('\r\n', at) ? 2 : 1;
    out += `${row.join(',')}\n`;
    row = [];
  }
  if (row.length) out += `${row.join(',')}\n`;
  return out;
}
