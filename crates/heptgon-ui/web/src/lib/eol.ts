// A textarea knows only `\n`, and the file must go back with the line ends it came with.

const BOM = '\uFEFF';
const END = /(\r\n|\r|\n)/;

/** What the textarea shows of the raw text of a file. */
export function shown(raw: string): string {
  return (raw.startsWith(BOM) ? raw.slice(1) : raw).replace(/\r\n?/g, '\n');
}

/**
 * The raw text for `value` of the textarea, after it was `prev`. Lines before and after the change
 * keep their ends; new ones get the first end of `base`, the file.
 */
export function typed(prev: string, value: string, base: string): string {
  // Removed and undone: the ends of the file, also mixed ones, cannot be told from `prev`.
  if (value === shown(base)) return base;
  const usual = END.exec(base)?.[0] ?? '\n';
  const bom = base.startsWith(BOM) || prev.startsWith(BOM) ? BOM : '';
  // Lines at even places, their ends at odd ones.
  const parts = (prev.startsWith(BOM) ? prev.slice(1) : prev).split(END);
  const old = parts.filter((_, i) => i % 2 === 0);
  const ends = parts.filter((_, i) => i % 2 === 1);
  const next = value.split('\n');
  const most = Math.min(old.length, next.length);
  let head = 0;
  while (head < most && old[head] === next[head]) head++;
  let tail = 0;
  while (tail < most - head && old[old.length - 1 - tail] === next[next.length - 1 - tail]) tail++;
  const shift = old.length - next.length;
  const lastOld = old.length - tail - 1;
  return (
    bom +
    next
      .map((line, i) => {
        if (i === next.length - 1) return line;
        let at: number | undefined = i;
        if (i >= next.length - tail) at = i + shift;
        else if (i >= head) {
          // The last changed line ends as the last replaced one did.
          if (i === next.length - tail - 1) at = lastOld >= head ? lastOld : undefined;
          else if (i >= lastOld) at = undefined;
        }
        return line + ((at === undefined ? undefined : ends[at]) ?? usual);
      })
      .join('')
  );
}
