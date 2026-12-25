// Spreadsheet cells from the clipboard as CSV, for `/api/config/csv` (FR-U04).

// A spreadsheet quotes a cell only for a line break or a tab; other quotes are text of the cell.
const CELL = /"((?:[^"]|"")*[\t\r\n](?:[^"]|"")*)"(?=\t|\r?\n|$)|([^\t\r\n]*)/y;

const quoted = (cell: string) => (/[",\t\r\n]/.test(cell) ? `"${cell.replaceAll('"', '""')}"` : cell);

/** Rows stay on their lines, so that the line of an error is the line of the sheet. */
export function asCsv(text: string): string {
  // Without a tab in the header there are no cells: it is CSV already.
  if (!/^[^\r\n]*\t/.test(text)) return text;
  let out = '';
  let row: string[] = [];
  let at = 0;
  while (at < text.length) {
    CELL.lastIndex = at;
    const [all, inside, plain] = CELL.exec(text)!;
    row.push(quoted(inside?.replaceAll('""', '"') ?? plain!));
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
