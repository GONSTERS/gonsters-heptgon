import { expect, test } from 'vitest';
import { shown, typed } from './eol';

const BOM = '\uFEFF';

test('untouched text goes back exactly: CRLF, mixed ends, lone CR, tabs, BOM', () => {
  for (const raw of [`${BOM}a:\r\n\tb\r\n`, 'a\nb\r\nc\rd', '', 'a', BOM]) {
    expect(typed(raw, shown(raw), raw)).toBe(raw);
  }
  expect(shown(`${BOM}a\r\nb\rc`)).toBe('a\nb\nc');
});

test('an edit keeps the ends of the other lines, and new lines get the usual one', () => {
  const raw = `${BOM}a: 1\r\nb: 2\r\nc: 3\r\n`;
  expect(typed(raw, 'a: 1\nb: 9\nc: 3\n', raw)).toBe(`${BOM}a: 1\r\nb: 9\r\nc: 3\r\n`);
  expect(typed(raw, 'a: 1\nnew\nb: 2\nc: 3\n', raw)).toBe(`${BOM}a: 1\r\nnew\r\nb: 2\r\nc: 3\r\n`);
  expect(typed(raw, 'a: 1\nb: 2\nc: 3\nd', raw)).toBe(`${BOM}a: 1\r\nb: 2\r\nc: 3\r\nd`);
  expect(typed('a\r\nb\nc\r\n', 'a\nB\nc\n', 'x\r\n')).toBe('a\r\nB\nc\r\n');
});

test('after everything was removed, undo brings the ends of the file back', () => {
  const raw = 'a\r\nb\r\n';
  expect(typed(typed(raw, '', raw), 'a\nb\n', raw)).toBe(raw);
});

test('after everything was removed, undo gives back mixed line ends too', () => {
  const raw = '\uFEFFa\r\nb\nc\rd\r\n';
  expect(typed(typed(raw, '', raw), shown(raw), raw)).toBe(raw);
});
