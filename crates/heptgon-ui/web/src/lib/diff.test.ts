import { expect, test } from 'vitest';
import { diff, hunks } from './diff';

const ops = (a: string, b: string) => diff(a, b).map((r) => r.op + r.line);

test('insert, delete and replace', () => {
  expect(ops('a\nc\n', 'a\nb\nc\n')).toEqual([' a\n', '+b\n', ' c\n']);
  expect(ops('a\nb\nc\n', 'a\nc\n')).toEqual([' a\n', '-b\n', ' c\n']);
  expect(ops('a\nb\nc\n', 'a\nx\nc\n')).toEqual([' a\n', '-b\n', '+x\n', ' c\n']);
  expect(ops('', 'a')).toEqual(['+a']);
  expect(ops('a', '')).toEqual(['-a']);
});

test('a change of only the line end or the last newline is a change', () => {
  expect(ops('a\r\nb\r\n', 'a\r\nb\n')).toEqual([' a\r\n', '-b\r\n', '+b\n']);
  expect(ops('a\n', 'a')).toEqual(['-a\n', '+a']);
});

test('20,000 lines take less than 500 ms, changed here and there or everywhere', () => {
  const old = Array.from({ length: 20_000 }, (_, i) => `line ${i}\n`);
  const some = old.map((line, i) => (i % 100 === 7 ? `new ${i}\n` : line));
  for (const next of [some, old.map((l) => `x ${l}`)]) {
    const start = performance.now();
    const rows = diff(old.join(''), next.join(''));
    expect(performance.now() - start).toBeLessThan(500);
    expect(rows.filter((r) => r.op !== '-').map((r) => r.line)).toEqual(next);
    expect(rows.filter((r) => r.op !== '+').map((r) => r.line)).toEqual(old);
  }
  expect(diff(old.join(''), some.join('')).filter((r) => r.op === '+')).toHaveLength(200);
});

test('only the neighbourhood of a change is shown', () => {
  const old = Array.from({ length: 20 }, (_, i) => `${i}\n`).join('');
  const shown = hunks(diff(old, old.replace('10\n', 'ten\n')));
  expect(shown.map((r) => ('skipped' in r ? r.skipped : r.op))).toEqual([7, ' ', ' ', ' ', '-', '+', ' ', ' ', ' ', 6]);
});
