import { expect, test } from 'vitest';
import { isGap, merge, type Entry } from './timeline';
import type { EventPage } from './types';

const DAY = Date.parse('2026-12-24T00:00:00.000Z');
const at = (minute: number) => new Date(DAY + minute * 60_000).toISOString();

/** A page with an entry for each `[id, minute]`. */
const page = (epoch: string, entries: [id: number, minute: number][], oldest = 1): EventPage => ({
  epoch,
  now: at(1000),
  oldest,
  events: entries.map(([id, minute]) => ({ id, ts: at(minute), kind: 'k', target: 't', state: null, code: null })),
});
const NAMES = { daemon: 'd', ui: 'u' };
const names = (entries: Entry[]) => entries.map((e) => `${NAMES[e.source]}${e.epoch}${e.id}`).join(' ');
const marked = (entries: Entry[], mark: 'gap' | 'restart') => names(entries.filter((e) => e[mark]));

test('both sources in one list by time; at the same time the daemon first, then by number', () => {
  const daemon = page('A', [[1, 1], [2, 5], [3, 5], [4, 9]]);
  const ui = page('X', [[1, 0], [2, 5], [3, 5], [4, 7]]);
  const all = 'uX1 dA1 dA2 dA3 uX2 uX3 uX4 dA4';
  expect(names(merge(daemon, ui, []))).toBe(all);
  // In which order the answers come does not matter.
  expect(names(merge(undefined, ui, merge(daemon, undefined, [])))).toBe(all);
  expect(names(merge(daemon, undefined, merge(undefined, ui, [])))).toBe(all);
  expect(merge(undefined, undefined, [])).toEqual([]);
});

test('what is there already does not come twice, and without news the list is the same', () => {
  const first = merge(page('A', [[1, 1], [2, 2]]), page('X', [[1, 1]]), []);
  const next = merge(page('A', [[2, 2], [3, 3]]), page('X', [[1, 1]]), first);
  expect(names(next)).toBe('dA1 uX1 dA2 dA3');
  expect(merge(page('A', []), page('X', [[1, 1]]), next)).toBe(next);
  expect(names(first)).toBe('dA1 uX1 dA2');
});

test('a new epoch starts again at 0 without duplicates and leaves the other source alone', () => {
  const before = merge(page('A', [[1, 1], [2, 2], [3, 3]]), page('X', [[1, 1], [2, 4]]), []);
  const after = merge(page('B', [[1, 6], [2, 7]]), page('X', [[3, 8]]), before);
  expect(names(after)).toBe('dA1 uX1 dA2 dA3 uX2 dB1 dB2 uX3');
  expect(marked(before, 'restart')).toBe('');
  expect(marked(after, 'restart')).toBe('dB1');
  expect(marked(after, 'gap')).toBe('');
  expect(names(merge(page('B', [[1, 6], [2, 7], [3, 9]]), undefined, after))).toBe(`${names(after)} dB3`);

  const both = merge(undefined, page('Y', [[1, 10]]), after);
  expect(names(both)).toBe(`${names(after)} uY1`);
  expect(marked(both, 'restart')).toBe('dB1 uY1');
});

test('a gap is where entries are missing', () => {
  // The service had lost some before this page asked for the first time.
  const first = merge(page('A', [[8, 1], [9, 2]], 8), page('X', [[1, 3]]), []);
  expect(marked(first, 'gap')).toBe('dA8');
  // The next one is the oldest that is left, so nothing is missing.
  const none = merge(page('A', [[10, 4]], 10), undefined, first);
  expect(marked(none, 'gap')).toBe('dA8');
  const again = merge(page('A', [[14, 5], [15, 6]], 14), page('X', [[5, 7]], 5), none);
  expect(marked(again, 'gap')).toBe('dA8 dA14 uX5');
  // Also in a new run, which has its own numbers.
  const run = merge(page('B', [[3, 8]], 3), undefined, again);
  expect(marked(run, 'gap')).toBe('dA8 dA14 uX5 dB3');
  expect(marked(run, 'restart')).toBe('dB3');
  expect([isGap(page('A', [], 0), 0), isGap(page('A', [], 1), 0), isGap(page('A', [], 2), 0)]).toEqual([false, false, true]);
});

test('after the clock was set back, each source keeps the order in which things happened', () => {
  const daemon = page('A', [[1, 10], [2, 600], [3, 20], [4, 30]]);
  const ui = page('X', [[1, 5], [2, 601], [3, 25]]);
  // The older ones are put to the time from which the clock was right.
  expect(names(merge(daemon, ui, []))).toBe('uX1 dA1 dA2 dA3 uX2 uX3 dA4');
  const run = merge(page('B', [[1, 15]]), undefined, merge(daemon, undefined, []));
  expect(names(run)).toBe('dA1 dA2 dA3 dA4 dB1');
});

test('a page that stays open for weeks keeps the last 1,000 of each source and says so', () => {
  let seen = merge(undefined, page('X', [[1, 0]]), []);
  for (let first = 1; first < 2000; first += 400) {
    const ids = Array.from({ length: 400 }, (_, i) => [first + i, first + i] as [number, number]);
    seen = merge(page('A', ids), undefined, seen);
  }
  const daemon = seen.filter((e) => e.source === 'daemon');
  expect([daemon.length, daemon[0]!.id, daemon.at(-1)!.id]).toEqual([1000, 1001, 2000]);
  expect(marked(seen, 'gap')).toBe('dA1001');
  expect(names(seen.slice(0, 1))).toBe('uX1');
});
