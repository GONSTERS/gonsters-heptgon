import { expect, test } from 'vitest';
import { values } from '../fixtures';
import {
  age,
  amount,
  clock,
  day,
  formatValue,
  moment,
  plain,
  roughly,
  shortAge,
  span,
  time,
} from './format';
import type { PointValue } from './types';

const point = (data_type: string, value: string | null): PointValue => ({
  ...values.values[0]!,
  data_type,
  value,
});
const both = (p: PointValue) => [formatValue(p, 'en'), formatValue(p, 'id')];
const fixture = (name: string): PointValue => values.values.find((p) => p.point === name)!;

test('numbers keep every digit and use the separators of the language', () => {
  for (const [type, value, en, id] of [
    ['uint64', '18446744073709551615', '18,446,744,073,709,551,615', '18.446.744.073.709.551.615'],
    ['int64', '-9223372036854775808', '-9,223,372,036,854,775,808', '-9.223.372.036.854.775.808'],
    ['float64', '-0.000012', '-0.000012', '-0,000012'],
    ['float64', '1482.123456789012', '1,482.123456789012', '1.482,123456789012'],
    ['float32', '71.0', '71.0', '71,0'],
    ['float64', '-0.0', '-0.0', '-0,0'],
    ['float64', '1e300', '1e300', '1e300'],
    ['float64', '-1.5e-7', '-1.5e-7', '-1,5e-7'],
    ['float64', `0.${'1'.repeat(120)}`, `0.${'1'.repeat(120)}`, `0,${'1'.repeat(120)}`],
    ['float64', 'NaN', 'NaN', 'NaN'],
    ['float64', '-Infinity', '-Infinity', '-Infinity'],
    ['int16', '0', '0', '0'],
  ] as const) {
    expect(both(point(type, value)), value).toEqual([en, id]);
  }
});

test('all other values are the text of the daemon', () => {
  for (const [type, value] of [
    ['bool', 'true'],
    ['bool', 'false'],
    ['string', '<img src=x onerror=alert(1)>'],
    ['string', '1482.5'],
    ['string', ''],
    ['bytes', 'SGVwdGdvbg=='],
    ['datetime', '2026-12-24T05:00:00.000Z'],
    ['json', '1.5'],
    ['array<int32>', '[1,-2,3]'],
  ] as const) {
    expect(both(point(type, value)), value).toEqual([value, value]);
  }
});

test('no value is a dash, and a value that was cut says so', () => {
  expect(both(point('int16', null))).toEqual(['–', '–']);
  expect(both(fixture('never/read'))).toEqual(['–', '–']);
  expect(both(fixture('recipe/text'))).toEqual(Array(2).fill(`${'é'.repeat(256)}…`));
});

test('control characters become visible and change neither the line nor the reading order', () => {
  expect(formatValue(fixture('recipe/note'), 'en')).toBe('lot �4321�␊שלום␉end');
  expect(plain('a\r\n\u0000\u001b\u007f\u0085\u2028\u2029b')).toBe('a␍␊␀␛␡���b');
  expect(plain('\u061c\u200e\u200f\u202a\u202b\u202d\u202e\u2066\u2067\u2068\u2069')).toBe('�'.repeat(11));
  expect(plain('é °C 😀 שלום <b>')).toBe('é °C 😀 שלום <b>');
});

test('an age is counted in seconds and never negative', () => {
  expect(age('2026-12-24T07:29:59.600Z', '2026-12-24T07:30:00.000Z')).toBeCloseTo(0.4);
  expect(age('2026-12-24T07:24:00Z', '2026-12-24T07:30:00.000Z')).toBe(360);
  expect(age('2026-12-24T07:30:01Z', '2026-12-24T07:30:00.000Z')).toBe(0);
  expect(age('2026-12-24T07:24:00Z', '')).toBeNaN();
  // The clock of the gateway was set back: nobody knows how old it is.
  expect(age('2026-12-24T07:30:01.001Z', '2026-12-24T07:30:00.000Z')).toBeNaN();
});

test('the age in a table is short and rounded down', () => {
  const said = (seconds: number) => [shortAge(seconds, 'en'), shortAge(seconds, 'id')];
  expect(said(0)).toEqual(['0.0 s', '0,0 dtk']);
  expect(said(0.39)).toEqual(['0.3 s', '0,3 dtk']);
  expect(said(9.99)).toEqual(['9.9 s', '9,9 dtk']);
  expect(said(10)).toEqual(['10 s', '10 dtk']);
  expect(said(59.9)).toEqual(['59 s', '59 dtk']);
  expect(said(60)).toEqual(['1 min', '1 mnt']);
  expect(said(3599)).toEqual(['59 min', '59 mnt']);
  expect(said(7200)).toEqual(['2 h', '2 jam']);
  expect(said(86_400 * 2000)).toEqual(['2,000 d', '2.000 hari']);
  expect(said(NaN)).toEqual(['–', '–']);
});

test('a past time is said in words, rounded down', () => {
  const said = (seconds: number) => [span(seconds, 'en'), span(seconds, 'id')];
  expect(said(59)).toEqual(['less than a minute', 'kurang dari satu menit']);
  expect(said(60)).toEqual(['1 minute', '1 menit']);
  expect(said(3599)).toEqual(['59 minutes', '59 menit']);
  expect(said(3600)).toEqual(['1 hour', '1 jam']);
  expect(said(11_400)).toEqual(['3 hours 10 minutes', '3 jam 10 menit']);
  expect(said(86_400 + 7_300)).toEqual(['1 day 2 hours', '1 hari 2 jam']);
  expect(said(40 * 86_400)).toEqual(['40 days', '40 hari']);
});

test('a time to come is only said roughly', () => {
  const said = (seconds: number) => [roughly(seconds, 'en'), roughly(seconds, 'id')];
  expect(said(0)).toEqual(['less than a minute', 'kurang dari satu menit']);
  expect(said(119)).toEqual(['about 1 minute', 'sekitar 1 menit']);
  expect(said(9 * 60)).toEqual(['about 9 minutes', 'sekitar 9 menit']);
  expect(said(43 * 60)).toEqual(['about 40 minutes', 'sekitar 40 menit']);
  expect(said(110 * 60)).toEqual(['about 110 minutes', 'sekitar 110 menit']);
  expect(said(18_408)).toEqual(['about 5 hours', 'sekitar 5 jam']);
  expect(said(47 * 3600)).toEqual(['about 47 hours', 'sekitar 47 jam']);
  expect(said(3.9 * 86_400)).toEqual(['about 3 days', 'sekitar 3 hari']);
});

/** In the time zone of this computer, as in the browser. */
const local = (h: number, day = 24, year = 2026) => new Date(year, 11, day, h, 4, 9).toISOString();

test('a time has 24 hours, and the date only if it is not the day of the gateway', () => {
  const now = local(23);
  expect(clock(local(16), now, 'en')).toBe('16:04');
  expect(clock(local(16), now, 'id')).toBe('16.04');
  expect(clock(local(0), now, 'en')).toBe('00:04');
  expect(clock(local(16, 23), now, 'en')).toBe('Dec 23, 16:04');
  expect(clock(local(16, 23), now, 'id')).toBe('23 Des, 16.04');
  expect(clock(local(16, 24, 2025), now, 'en')).toBe('Dec 24, 2025, 16:04');
  expect(moment(local(16), 'en')).toBe('Dec 24, 2026, 16:04:09');
  expect(moment(local(16), 'id')).toBe('24 Des 2026, 16.04.09');
});

test('a list of events has the day in words and the time to the second', () => {
  expect(day(local(16), 'en')).toBe('Thursday, December 24, 2026');
  expect(day(local(0, 23), 'id')).toBe('Rabu, 23 Desember 2026');
  expect([time(local(0), 'en'), time(local(16), 'id')]).toEqual(['00:04:09', '16.04.09']);
});

test('stored bytes are said in the unit of their limit', () => {
  const MIB = 1 << 20;
  expect(amount(98 * MIB, 256 * MIB, 'en')).toBe('98 of 256 MiB');
  expect(amount(98 * MIB, 256 * MIB, 'id')).toBe('98 dari 256 MiB');
  expect(amount(1.52 * MIB, 256 * MIB, 'id')).toBe('1,5 dari 256 MiB');
  expect(amount(690, 256 * MIB, 'en')).toBe('< 0.1 of 256 MiB');
  expect(amount(0, 256 * MIB, 'en')).toBe('0 of 256 MiB');
  expect(amount(300 * MIB, 1.5 * 1024 * MIB, 'en')).toBe('0.2 of 1.5 GiB');
  // Not rounded up to a limit that is not reached.
  expect(amount(256 * MIB - 100, 256 * MIB, 'en')).toBe('255 of 256 MiB');
  expect(amount(98 * MIB, 0, 'en')).toBe('98 MiB');
  expect(amount(690, 0, 'en')).toBe('690 B');
});
