/** A line with its end, of the old text (`-`), the new one (`+`) or both. */
export type Row = { op: ' ' | '-' | '+'; line: string };
export type Skipped = { skipped: number };

// shortcut: with more changed lines than this, the changed part is shown as removed and added as a
// whole. Memory grows with its square; a linear-space Myers is the way past it.
const MOST_EDITS = 2000;

const lines = (text: string) => text.match(/[^\r\n]*(?:\r\n|\r|\n)|[^\r\n]+$/g) ?? [];

/** Myers. `null` when `a` and `b` differ in more than `MOST_EDITS` lines. */
function myers(a: string[], b: string[]): Row[] | null {
  const max = Math.min(a.length + b.length, MOST_EDITS);
  const v = new Int32Array(2 * max + 3);
  const at = max + 1;
  /** `v` of the diagonals `-d..d`, before step `d`. */
  const trace: Int32Array[] = [];
  const down = (row: Int32Array, mid: number, k: number, d: number) =>
    k === -d || (k !== d && row[mid + k - 1]! < row[mid + k + 1]!);
  for (let d = 0; d <= max; d++) {
    trace.push(v.slice(at - d - 1, at + d + 2));
    for (let k = -d; k <= d; k += 2) {
      let x = down(v, at, k, d) ? v[at + k + 1]! : v[at + k - 1]! + 1;
      while (x < a.length && x - k < b.length && a[x] === b[x - k]) x++;
      v[at + k] = x;
      if (x >= a.length && x - k >= b.length) return back(a, b, trace, down);
    }
  }
  return null;
}

function back(
  a: string[],
  b: string[],
  trace: Int32Array[],
  down: (row: Int32Array, mid: number, k: number, d: number) => boolean,
): Row[] {
  const rows: Row[] = [];
  let x = a.length;
  let y = b.length;
  for (let d = trace.length - 1; d > 0; d--) {
    const row = trace[d]!;
    const mid = d + 1;
    const k = x - y;
    const added = down(row, mid, k, d);
    const fromK = added ? k + 1 : k - 1;
    const fromX = row[mid + fromK]!;
    while (x > fromX + (added ? 0 : 1)) {
      rows.push({ op: ' ', line: a[--x]! });
      y--;
    }
    rows.push(added ? { op: '+', line: b[--y]! } : { op: '-', line: a[--x]! });
  }
  while (x > 0) rows.push({ op: ' ', line: a[--x]! });
  return rows.reverse();
}

/** The lines of `from` and `to`, in the order of both. */
export function diff(from: string, to: string): Row[] {
  const a = lines(from);
  const b = lines(to);
  const most = Math.min(a.length, b.length);
  let head = 0;
  while (head < most && a[head] === b[head]) head++;
  let tail = 0;
  while (tail < most - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail++;
  const same = (line: string): Row => ({ op: ' ', line });
  const olds = a.slice(head, a.length - tail);
  const news = b.slice(head, b.length - tail);
  const middle = myers(olds, news) ?? [
    ...olds.map((line): Row => ({ op: '-', line })),
    ...news.map((line): Row => ({ op: '+', line })),
  ];
  return [...a.slice(0, head).map(same), ...middle, ...a.slice(a.length - tail).map(same)];
}

/** The changed lines with `context` lines around them; the rest is only counted. */
export function hunks(rows: Row[], context = 3): (Row | Skipped)[] {
  const near = new Uint8Array(rows.length);
  rows.forEach((row, i) => {
    if (row.op !== ' ') near.fill(1, Math.max(0, i - context), i + context + 1);
  });
  const out: (Row | Skipped)[] = [];
  rows.forEach((row, i) => {
    if (near[i]) return out.push(row);
    const last = out.at(-1);
    if (last && 'skipped' in last) last.skipped++;
    else out.push({ skipped: 1 });
  });
  return out;
}
