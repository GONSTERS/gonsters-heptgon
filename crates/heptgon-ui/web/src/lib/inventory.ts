import type { Identity } from './types';

/** A cell a spreadsheet would run as a formula gets a `'` first: the text comes from a device. */
function cell(text: string): string {
  const inert = /^[=+\-@\t\r]/.test(text) ? `'${text}` : text;
  return /[,"\r\n]/.test(inert) ? `"${inert.replaceAll('"', '""')}"` : inert;
}

export function csv(rows: Identity[]): string {
  const columns = ['connection', 'vendor', 'model', 'firmware', 'serial', 'name', 'note'] as const;
  const lines = rows.map((row) => columns.map((key) => cell(row[key] ?? '')).join(','));
  return [columns.join(','), ...lines, ''].join('\n');
}
