import { expect, test } from 'vitest';
import { values } from '../fixtures';
import { line, remember, type History } from './history';
import type { PointValue } from './types';

const START = Date.parse('2026-12-24T07:30:00.000Z');
const at = (second: number) => new Date(START + second * 1000).toISOString();

const reading = (second: number, value: string | null, change: Partial<PointValue> = {}) => ({
  ...values,
  now: at(second),
  values: [{ ...values.values[0]!, value, value_ts: at(second), ...change }],
});

/** What is kept of the point after these answers. */
function after(...pages: (ReturnType<typeof reading> & { off?: boolean; paused?: boolean })[]) {
  let kept: ReadonlyMap<string, History> = new Map();
  for (const page of pages) kept = remember(kept, page, !page.off, !!page.paused);
  return kept.get('spindle/speed');
}
const seen = (h?: History) => h?.points.map((p) => [(p.t - START) / 1000, p.n, p.gap]);

test('one entry for each new value, none for the same value seen again', () => {
  const h = after(reading(0, '5'), reading(0, '5'), reading(2, '5'), reading(4, '4.5'));
  expect(seen(h)).toEqual([
    [0, 5, false],
    [2, 5, false],
    [4, 4.5, false],
  ]);
  expect([h!.low.value, h!.high.value]).toEqual(['4.5', '5']);
});

test('a time without a current value is a gap', () => {
  for (const between of [
    reading(0, '5', { quality: 'bad', reason: 'timeout' }),
    reading(2, '7', { quality: 'uncertain', reason: 'stale' }),
    reading(0, null, { quality: null, value_ts: null }),
    { ...reading(2, '7'), off: true },
  ]) {
    const h = after(reading(0, '5'), between, reading(4, '6'), reading(6, '7'));
    expect(seen(h)).toEqual([
      [0, 5, false],
      [4, 6, true],
      [6, 7, false],
    ]);
  }
  // Good again, but still the value from before.
  const same = after(reading(0, '5'), reading(0, '5', { quality: 'bad' }), reading(0, '5'), reading(4, '6'));
  expect(seen(same)).toEqual([
    [0, 5, false],
    [4, 6, true],
  ]);
});

test('after a pause of the page only a new value makes a gap', () => {
  const paused = { ...reading(60, '6'), paused: true };
  expect(seen(after(reading(0, '5'), paused))![1]).toEqual([60, 6, true]);
  const rare = { ...reading(0, '5'), paused: true };
  expect(seen(after(reading(0, '5'), rare, reading(62, '6')))![1]).toEqual([62, 6, false]);
});

test('at most 600 values are kept, the lowest and highest of all', () => {
  const h = after(...Array.from({ length: 700 }, (_, i) => reading(i, String(i))));
  expect(h!.points).toHaveLength(600);
  expect(h!.points[0]!.n).toBe(100);
  expect([h!.low.value, h!.high.value]).toEqual(['0', '699']);
});

test('only finite numbers have a line, and every digit of the extremes is kept', () => {
  expect(after(reading(0, 'true', { data_type: 'bool' }))).toBeUndefined();
  expect(after(reading(0, '15', { data_type: 'string' }))).toBeUndefined();
  expect(after(reading(0, 'NaN', { quality: 'uncertain' }))).toBeUndefined();
  const total = after(reading(0, '18446744073709551615', { data_type: 'uint64' }));
  expect(total!.high.value).toBe('18446744073709551615');
});

test('when the clock of the gateway is set back, the line begins again', () => {
  const h = after(reading(100, '5'), reading(102, '9'), reading(50, '6'), reading(52, '7'));
  expect(seen(h)).toEqual([
    [50, 6, false],
    [52, 7, false],
  ]);
});

test('a value from a time that the clock has not reached yet is not a current one', () => {
  const early = { ...reading(10, '6'), now: at(0) };
  expect(after(early)).toBeUndefined();
  expect(after(reading(0, '5'), early)).toMatchObject({ gap: true, points: [{ n: 5 }] });
});

test('points that are no longer on the page are dropped', () => {
  const kept = remember(new Map(), reading(0, '5'), true, false);
  expect(kept.size).toBe(1);
  expect(remember(kept, { ...values, values: [] }, true, false).size).toBe(0);
});

test('the line follows the time, and is broken at a gap', () => {
  const p = (t: number, n: number, gap = false) => ({ t, n, gap });
  expect(line([p(0, 0), p(50, 10), p(100, 5)])).toBe('M0 25h0L75 3L150 14');
  expect(line([p(0, 0), p(50, 10, true), p(100, 5)])).toBe('M0 25h0M75 3h0L150 14');
  expect(line([p(0, 7), p(10, 7)])).toBe('M0 14h0L150 14');
  expect(line([p(5, 7)])).toBe('M150 14h0');
  expect(line([p(0, -1.7e308), p(10, 1.7e308)])).toBe('M0 25h0L150 3');
});
