import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { status, values } from '../fixtures';
import { clock as clockText } from '../lib/format';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import type { ConnectionValues, PointValue, Status } from '../lib/types';
import Connection from './Connection.svelte';

const START = Date.parse(values.now);
const at = (second: number) => new Date(START + second * 1000).toISOString();

type Asked = { path: string; q: string; offset: number; signal: AbortSignal };
type Reply = (asked: Asked) => ConnectionValues | [status: number, code: string] | Promise<ConnectionValues | [status: number, code: string]>;

let app: object | undefined;
let asked: Asked[];
let reply: Reply;
let clock: number;

/** One page as the daemon cuts it from all points. */
function pageOf(all: PointValue[]): Reply {
  return ({ q, offset }) => {
    const found = all.filter((p) => p.point.includes(q) || p.address.includes(q));
    return { ...values, now: at(clock), total: found.length, values: found.slice(offset, offset + 200) };
  };
}
const point = (name: string, change: Partial<PointValue> = {}): PointValue => ({
  ...values.values[0]!,
  point: name,
  value_ts: at(clock - 0.4),
  read_ts: at(clock - 0.4),
  ...change,
});

beforeEach(() => {
  vi.useFakeTimers();
  clock = 0;
  asked = [];
  reply = pageOf(structuredClone(values.values));
  vi.stubGlobal('fetch', async (path: string, init: RequestInit) => {
    const url = new URL(path, 'https://gw.example');
    const [q, offset] = [url.searchParams.get('q')!, Number(url.searchParams.get('offset'))];
    const one = { path: url.pathname, q, offset, signal: init.signal! };
    asked.push(one);
    const answer = await reply(one);
    if (Array.isArray(answer)) return new Response(JSON.stringify({ code: answer[1] }), { status: answer[0] });
    return new Response(JSON.stringify(answer));
  });
  gateway.config = {
    sinks: [],
    connections: [{ id: 'press-01', connector: 'modbus', asset: 'line1/press01', points: [] }],
  };
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  gateway.reset();
  setLang('en');
  (window as unknown as { happyDOM: { setViewport(v: object): void } }).happyDOM.setViewport({ width: 1024 });
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const $ = <T extends Element>(selector: string) => document.querySelector<T>(selector);
const $$ = <T extends Element>(selector: string) => [...document.querySelectorAll<T>(selector)];
const words = (e?: Element | null) => e?.textContent?.replace(/\s+/g, ' ').trim();
const row = (name: string) => $$<HTMLTableRowElement>('tbody tr').find((tr) => words(tr.querySelector('button')) === name)!;
const cell = (name: string, column: string) => words(row(name).querySelector(`.${column}`));

async function later(ms: number) {
  await vi.advanceTimersByTimeAsync(ms);
  flushSync();
}

function take(name: Parameters<typeof status>[0], change: (s: Status) => void = () => {}) {
  const s = status(name);
  s.now = at(clock);
  change(s);
  gateway.take(s);
}

/** The gateway goes on: its clock, the status of the frame and the answers. */
async function pass(seconds: number, name: Parameters<typeof status>[0] = 'allFine') {
  for (let i = 0; i < seconds; i += 2) {
    clock += 2;
    take(name);
    await later(2000);
  }
}

async function open(name: Parameters<typeof status>[0] | null = 'allFine', props: object = {}) {
  if (name) take(name);
  app = mount(Connection, { target: document.body, props: { id: 'press-01', ...props } });
  await later(1);
}

async function select(name: string) {
  row(name).querySelector('button')!.click();
  await later(1);
}

const details = () =>
  Object.fromEntries($$('.details dl > div').map((d) => [words(d.querySelector('dt')), words(d.querySelector('dd'))]));

test('facts and the table: value, unit, quality, age and address of each point', async () => {
  await open();
  expect(words($('h1'))).toBe('press-01');
  expect($$('#facts > div').map(words)).toEqual([
    'Protocol Modbus',
    'Asset line1/press01',
    expect.stringMatching(/^Online since \d\d:\d\d$/),
    'Failed reads 0 of 23,400',
  ]);
  expect($('.notice')).toBeNull();
  expect(asked).toHaveLength(1);
  expect(asked[0]).toMatchObject({ path: '/api/connections/press-01/values', q: '', offset: 0 });
  expect($$('tbody tr')).toHaveLength(15);
  expect([...row('spindle/speed').cells].map(words)).toEqual(['spindle/speed', '1,482.5', 'rpm', 'Good', '0.4 s', '', 'hr:100']);
  expect(cell('counter/total', 'val')).toBe('18,446,744,073,709,551,615');
  expect(row('spindle/speed').className).not.toContain('past');
  expect($('.pages')).toBeNull();
  setLang('id');
  await later(1);
  expect([...row('spindle/speed').cells].map(words)).toEqual(['spindle/speed', '1.482,5', 'rpm', 'Baik', '0,4 dtk', '', 'hr:100']);
});

test('a bad value is grey and old, with the reason; a point without a reading says so', async () => {
  await open();
  const oil = row('oil/temperature');
  expect(oil.classList).toContain('past');
  expect([cell('oil/temperature', 'val'), cell('oil/temperature', 'q'), cell('oil/temperature', 'age')]).toEqual([
    '54.2',
    'Bad, the device did not answer in time',
    '6 min',
  ]);
  expect(oil.querySelector('.q .f svg.mark')).not.toBeNull();
  expect([cell('never/read', 'val'), cell('never/read', 'q'), cell('never/read', 'age')]).toEqual(['–', 'Not read yet', '–']);
  expect(row('never/read').classList).toContain('past');

  const strange = point('a', { quality: 'uncertain', reason: 'new\u202ereason' });
  reply = pageOf([strange, point('b', { quality: 'strange', reason: null })]);
  await pass(2);
  expect(cell('a', 'q')).toBe('Uncertain, new�reason');
  expect(row('a').querySelector('.q .w svg.mark')).not.toBeNull();
  expect(row('a').classList).toContain('past');
  expect(cell('b', 'q')).toBe('strange');
  expect(row('b').classList).toContain('past');
});

test('a connection that is down and never had a value does not speak of last ones', async () => {
  reply = pageOf([point('speed', { value: null, value_ts: null, quality: null, reason: null })]);
  await open('deviceDown');
  expect(cell('speed', 'q')).toBe('Not read yet');
  expect(words(document.body)).not.toContain('last ones received');
});

test('a connection that is down: values grey with their age, no line, and it says so', async () => {
  let ts = 0;
  reply = (a) => pageOf([point('speed', { value: String(ts), value_ts: at(ts) })])(a);
  await open();
  for (ts = 2; ts <= 6; ts += 2) await pass(2);
  expect(row('speed').querySelector('.trend svg')).not.toBeNull();
  ts = clock;
  const last = words(row('speed').querySelector('.val'));
  await pass(120, 'deviceDown');
  expect(words($('.notice strong'))).toMatch(/^press-01 has not answered for /);
  expect(words($('main, body'))).toContain('The values below are the last ones received, not current ones.');
  expect(row('speed').classList).toContain('past');
  expect(cell('speed', 'q')).toBe('Good when last read');
  expect(cell('speed', 'age')).toBe('2 min');
  expect(cell('speed', 'val')).toBe(last);
  expect(row('speed').querySelector('.trend svg')).toBeNull();
  expect($$('#facts dt').map(words)).not.toContain('Online since');
});

test('a connection that starts, stops or fails in part has no current values either', async () => {
  await open();
  for (const state of ['connecting', 'retrying', 'stopped', 'disconnected', 'degraded']) {
    take('allFine', (s) => (s.connections[2]!.state = state));
    flushSync();
    expect(row('spindle/speed').classList, state).toContain('past');
  }
});

test('ages come from the clock of the gateway and stand still between two answers', async () => {
  vi.setSystemTime(START + 86_400_000 * 30);
  await open();
  expect(cell('oil/temperature', 'age')).toBe('6 min');
  let release = () => {};
  const held = reply;
  reply = (a) => new Promise((done) => (release = () => done(held(a) as ConnectionValues)));
  await later(1999);
  expect(cell('spindle/speed', 'age')).toBe('0.4 s');
  await later(7000);
  expect(cell('spindle/speed', 'age')).toBe('0.4 s');
  clock = 9;
  release();
  await later(1);
  expect(cell('spindle/speed', 'age')).toBe('9.4 s');
});

test('without a new answer everything becomes old, also when the status still comes', async () => {
  await open();
  reply = () => new Promise(() => {});
  await pass(8);
  expect($('.old')).toBeNull();
  await pass(6);
  expect($('table')!.closest('.old')).not.toBeNull();
  expect(row('spindle/speed').classList).toContain('past');
  expect(words(document.body)).toContain('Last seen ');
});

test('without an answer a row shows the time of its value, not an age that stands still', async () => {
  const time = (second: number) => clockText(at(second), at(clock), 'en');
  reply = pageOf([point('a', { value_ts: at(-60) }), point('b', { value_ts: at(-86_400) }), point('c', { value_ts: null, quality: null })]);
  await open();
  expect([cell('a', 'age'), cell('b', 'age')]).toEqual(['1 min', '1 d']);
  gateway.fail('daemon_unreachable');
  await later(3_600_000);
  expect(cell('a', 'age')).toBe(`from ${time(-60)}`);
  expect(cell('b', 'age')).toBe(`from ${time(-86_400)}`);
  expect(cell('b', 'age')).toMatch(/^from Dec 23, \d\d:\d\d$/);
  expect(cell('c', 'age')).toBe('–');
  setLang('id');
  await later(1);
  expect(cell('a', 'age')).toMatch(/^dari \d\d\.\d\d$/);
  setLang('en');
  await pass(2);
  expect(cell('a', 'age')).toBe('1 min');
  // Only the values stay away.
  reply = () => new Promise(() => {});
  await pass(16);
  expect(cell('a', 'age')).toBe(`from ${time(-60)}`);
});

test('a value from after the time of the gateway is not a current one', async () => {
  reply = pageOf([point('near', { value_ts: at(1) }), point('later', { value_ts: at(300) }), point('bad', { value_ts: at(300), quality: 'bad' })]);
  await open();
  expect([cell('near', 'age'), cell('near', 'q')]).toEqual(['0.0 s', 'Good']);
  expect(row('near').querySelector('.trend svg')).not.toBeNull();
  expect([cell('later', 'age'), cell('later', 'q')]).toEqual(['–', 'Good when last read']);
  expect(row('later').classList).toContain('past');
  expect(row('later').querySelector('.trend svg')).toBeNull();
  expect(cell('bad', 'age')).toBe('–');
});

test('only a time may take a second line, an age stays on one', async () => {
  const wraps = (name: string) => getComputedStyle(row(name).querySelector('.age')!).whiteSpace === 'normal';
  reply = pageOf([point('a'), point('later', { value_ts: at(3600) })]);
  await open();
  expect([cell('a', 'age'), wraps('a')]).toEqual(['0.4 s', false]);
  gateway.fail('daemon_unreachable');
  await later(1);
  expect(cell('a', 'age')).toMatch(/^from /);
  expect(wraps('a')).toBe(true);
  // Nobody knows its age, so its time would look like a true one.
  expect([cell('later', 'age'), wraps('later')]).toEqual(['–', false]);
});

test('an error of the values is explained, and the last ones stay, as old ones', async () => {
  await open();
  const good = reply;
  reply = () => [503, 'busy'];
  await pass(2);
  expect($('table')!.closest('.old')).not.toBeNull();
  expect(words(document.body)).toContain('The gateway has too many requests from web pages right now.');
  reply = good;
  await pass(4);
  expect($('.old')).toBeNull();
  expect(words(document.body)).not.toContain('too many requests');

  gateway.fail('daemon_unreachable');
  await later(1);
  expect($$('.notice strong').map(words)).toEqual(['The gateway service is not answering']);
  expect($('table')!.closest('.old')).not.toBeNull();
});

const many = Array.from({ length: 1234 }, (_, i) => ({
  ...structuredClone(values.values[0]!),
  point: `p/${String(i + 1).padStart(4, '0')}`,
  address: `hr:${i + 1}`,
}));
const button = (name: string) => $$<HTMLButtonElement>('button').find((b) => words(b) === name)!;

async function search(text: string) {
  const field = $<HTMLInputElement>('input[type=search]')!;
  field.value = text;
  field.dispatchEvent(new Event('input', { bubbles: true }));
  await later(1);
}

test('pages of 200 points, only the visible one is asked for', async () => {
  reply = pageOf(many);
  await open();
  expect(words($('.count'))).toBe('1 to 200 of 1,234');
  expect(button('Previous').getAttribute('aria-disabled')).toBe('true');
  button('Previous').click();
  await later(1);
  expect(asked).toHaveLength(1);
  button('Next').click();
  await later(1);
  expect(asked.at(-1)!.offset).toBe(200);
  expect(words($('.count'))).toBe('201 to 400 of 1,234');
  expect(words($('tbody button'))).toBe('p/0201');
  for (let i = 0; i < 9; i++) {
    button('Next').click();
    await later(1);
  }
  expect(words($('.count'))).toBe('1,201 to 1,234 of 1,234');
  expect(button('Next').getAttribute('aria-disabled')).toBe('true');
  asked = [];
  await pass(10);
  expect(new Set(asked.map((a) => a.offset))).toEqual(new Set([1200]));
  expect(asked).toHaveLength(5);

  // A reload took points away.
  reply = pageOf(many.slice(0, 450));
  await pass(2);
  expect(words($('.count'))).toBe('401 to 450 of 450');
  expect($$('tbody tr')).toHaveLength(50);
});

test('a search waits for the end of typing, begins at the first page and cancels the old request', async () => {
  reply = pageOf(many);
  await open();
  button('Next').click();
  await later(1);
  asked = [];
  for (const text of ['p', 'p/', 'p/12']) {
    await search(text);
    await later(200);
  }
  expect(asked).toHaveLength(0);
  const waiting: ((v: ConnectionValues) => void)[] = [];
  const answer = pageOf(many);
  reply = () => new Promise((done) => waiting.push(done));
  await later(100);
  expect(asked).toHaveLength(1);
  expect(asked[0]).toMatchObject({ q: 'p/12', offset: 0 });
  await search(' hr:77 ');
  await later(300);
  expect(asked[0]!.signal.aborted).toBe(true);
  expect(asked[1]).toMatchObject({ q: 'hr:77', offset: 0 });
  // The newer answer comes first, the older one is late.
  waiting[1]!((await answer(asked[1]!)) as ConnectionValues);
  await later(1);
  expect(words($('.count'))).toBe('11 points');
  waiting[0]!((await answer(asked[0]!)) as ConnectionValues);
  await later(1);
  expect(words($('.count'))).toBe('11 points');
  expect(words($('tbody button'))).toBe('p/0077');

  reply = answer;
  await search('nothing');
  await later(301);
  expect($('table')).toBeNull();
  expect(words(document.body)).toContain('No point matches this search.');
  expect($<HTMLInputElement>('input[type=search]')!.value).toBe('nothing');
});

test('a link can bring the search along', async () => {
  reply = pageOf(many);
  await open('allFine', { search: 'p/0042' });
  expect($<HTMLInputElement>('input[type=search]')!.value).toBe('p/0042');
  expect(asked.map((a) => a.q)).toEqual(['p/0042']);
  expect(words($('.count'))).toBe('1 point');
});

test('new values keep the rows, the focus and the selected point', async () => {
  await open();
  await select('spindle/speed');
  const [before, focused] = [$$('tbody tr'), row('spindle/speed').querySelector('button')!];
  focused.focus();
  expect(focused.getAttribute('aria-pressed')).toBe('true');
  const changed: PointValue[] = structuredClone(values.values);
  changed[0] = { ...changed[0]!, value: '1500.25', value_ts: at(2) };
  reply = pageOf(changed);
  await pass(2);
  expect(cell('spindle/speed', 'val')).toBe('1,500.25');
  expect($$('tbody tr').every((tr, i) => tr === before[i])).toBe(true);
  expect(document.activeElement).toBe(focused);
  expect(row('spindle/speed').classList).toContain('sel');
  expect(words($('.details pre'))).toBe('1,500.25 rpm');
  // A reload that adds a point above it.
  reply = pageOf([point('new/first'), ...changed]);
  await pass(2);
  expect($$('tbody tr')).toHaveLength(before.length + 1);
  expect(row('spindle/speed')).toBe(before[0]);
  expect(document.activeElement).toBe(focused);
});

test('the details of the selected point stand below the table, and close again', async () => {
  await open();
  expect(words(document.body)).toContain('Select a point in the table to see its topic and times.');
  await select('spindle/speed');
  const box = $('.details')!;
  expect(box.closest('table')).toBeNull();
  expect(words(box.querySelector('h2'))).toBe('spindle/speed');
  expect(words(box.querySelector('.topic'))).toBe('example/demo/line1/press01/data/spindle/speed');
  expect(details()).toMatchObject({
    'Address in device': 'hr:100',
    'Data type': 'float32',
    'Value received': expect.stringMatching(/^Dec 24, 2026, /),
    'Time from the device': expect.stringMatching(/^Dec 24, 2026, /),
    'Last reading': expect.stringMatching(/^Dec 24, 2026, /),
  });
  expect(details()).not.toHaveProperty('Reason');
  await select('oil/temperature');
  expect(details()).toMatchObject({ Reason: 'the device did not answer in time', 'Time from the device': 'The device sends none' });
  await select('never/read');
  expect(details()).toMatchObject({ 'Last reading': 'Not read yet' });
  await select('recipe/text');
  expect(words($('.details pre'))).toBe(`${'é'.repeat(256)}…`);
  expect(words($('.details'))).toContain('This page gets only the first 256 characters.');
  button('Close').click();
  await later(1);
  expect($('.details')).toBeNull();
  expect(document.activeElement).toBe(row('recipe/text').querySelector('button'));
  await select('recipe/text');
  await select('recipe/text');
  expect($('.details')).toBeNull();
});

test('on a phone the details stand directly below the row', async () => {
  (window as unknown as { happyDOM: { setViewport(v: object): void } }).happyDOM.setViewport({ width: 390 });
  await open();
  await select('counter/total');
  expect($$('.details')).toHaveLength(1);
  expect(row('counter/total').nextElementSibling!.querySelector('.details')).not.toBeNull();
});

test('the line shows numbers only, and the details name the lowest and highest', async () => {
  let n = 5;
  reply = (a) =>
    pageOf([point('speed', { value: String(n), value_ts: at(clock) }), point('door', { data_type: 'bool', value: 'true' })])(a);
  await open();
  for (n of [9.5, 7]) await pass(2);
  expect(row('speed').querySelector('.trend svg')!.getAttribute('aria-hidden')).toBe('true');
  expect(row('speed').querySelector('.trend path')!.getAttribute('d')).toMatch(/^M0 25h0L75 3L150 \d/);
  expect(row('door').querySelector('.trend svg')).toBeNull();
  await select('speed');
  expect(Object.entries(details()).find(([k]) => k!.startsWith('Lowest'))).toEqual([
    expect.stringMatching(/^Lowest and highest seen here since \d\d:\d\d$/),
    '5 to 9.5',
  ]);
  // Another search begins again.
  await search('sp');
  await later(301);
  expect(row('speed').querySelector('.trend path')!.getAttribute('d')).toBe('M150 14h0');
});

test('without a JSON output there is no topic, and it says why', async () => {
  await open('allFine');
  take('allFine', (s) => s.sinks.shift());
  await select('spindle/speed');
  expect($('.details .topic')).toBeNull();
  expect(button('Copy topic')).toBeUndefined();
  expect(words($('.details'))).toContain('No JSON output is set up, so this point has no topic.');
});

test('the topic is copied, or selected when the browser refuses', async () => {
  const write = vi.fn(async (_: string) => {});
  vi.stubGlobal('navigator', { ...navigator, language: 'en', clipboard: { writeText: write } });
  await open();
  await select('spindle/speed');
  const said = $('.details [role=status]')!;
  expect(words(said)).toBe('');
  button('Copy topic').click();
  await later(1);
  expect(write).toHaveBeenCalledWith('example/demo/line1/press01/data/spindle/speed');
  expect(words(said)).toBe('Copied');
  await later(5000);
  expect(words(said)).toBe('');
  write.mockRejectedValue(new DOMException('no', 'NotAllowedError'));
  button('Copy topic').click();
  await later(1);
  expect(words(said)).toBe('Press Ctrl+C to copy.');
  expect(String(getSelection())).toBe('example/demo/line1/press01/data/spindle/speed');
});

test('a connection that a reload removed is said so, and it may come back', async () => {
  await open();
  const all = reply;
  reply = () => [404, 'not_found'];
  await pass(2);
  expect(words(document.body)).toContain('This connection is no longer in the config.');
  expect(words(document.body)).not.toContain('Loading');
  expect($('table')).toBeNull();
  expect($$<HTMLAnchorElement>('a').map((a) => a.getAttribute('href'))).toEqual(['#connections', '#connections']);
  expect(words($('h1'))).toBe('press-01');
  // Another error says nothing new about the config.
  for (const answer of [[503, 'busy'], [502, 'daemon_unreachable']] as [number, string][]) {
    reply = () => answer;
    await pass(12);
    expect(words(document.body), answer[1]).toContain('This connection is no longer in the config.');
    expect($('table'), answer[1]).toBeNull();
  }
  reply = all;
  await pass(12);
  expect(words(document.body)).not.toContain('no longer in the config');
  expect($('table')).not.toBeNull();
});

test('a connection that comes back begins with new recent values', async () => {
  let n = 5;
  const all: Reply = (a) => pageOf([point('speed', { value: String(n), value_ts: at(clock) })])(a);
  reply = all;
  await open();
  reply = () => [404, 'not_found'];
  await pass(2);
  reply = all;
  for (n of [9, 7]) await pass(4);
  await select('speed');
  expect(Object.values(details())).toContain('7 to 9');
});

test('a status without the connection does not mean that it was removed', async () => {
  // At its start the gateway answers before it has registered its connections.
  const starts = () => take('allFine', (s) => (s.connections = s.sinks = []));
  const json = { id: 'json-uns', type: 'mqtt-json', url: 'mqtt://uns.plant.example:1883', sparkplug: null };
  gateway.config = { ...gateway.config!, sinks: [json] };
  await open();
  await select('spindle/speed');
  const [same, focused] = [row('spindle/speed'), document.activeElement];
  starts();
  await later(1);
  expect(words(document.body)).not.toContain('no longer in the config');
  expect(row('spindle/speed')).toBe(same);
  expect(document.activeElement).toBe(focused);
  expect(words($('.details h2'))).toBe('spindle/speed');
  expect(words($('.details .topic'))).toBe('example/demo/line1/press01/data/spindle/speed');
  expect([...same.classList]).toEqual(expect.arrayContaining(['past', 'sel']));
  expect(cell('spindle/speed', 'q')).toBe('Good when last read');
  expect(words(document.body)).toContain('not current ones');
  await pass(2);
  expect(row('spindle/speed').classList).not.toContain('past');
  expect(words($('.details h2'))).toBe('spindle/speed');
});

test('while the gateway starts and nothing was loaded, the page is loading', async () => {
  const good = reply;
  reply = () => new Promise(() => {});
  take('allFine', (s) => (s.connections = []));
  await open(null);
  expect(words(document.body)).toBe('All connections press-01 Loading …');
  await unmount(app!);
  reply = () => [503, 'busy'];
  await open(null);
  expect(words(document.body)).toContain('The gateway has too many requests from web pages right now.');
  expect(words(document.body)).not.toContain('no longer in the config');
  reply = good;
  await later(10_000);
  expect($('table')).not.toBeNull();
});

test('an id that never existed says the same; before the first status it is loading', async () => {
  let answer: (a: Awaited<ReturnType<Reply>>) => void = () => {};
  reply = () => new Promise((done) => (answer = done));
  await open(null, { id: 'nothing\u202e' });
  expect(words(document.body)).toBe('All connections nothing� Loading …');
  take('allFine');
  await later(1);
  expect(words(document.body)).toBe('All connections nothing� Loading …');
  answer([404, 'not_found']);
  await later(1);
  expect(words(document.body)).toContain('This connection is no longer in the config.');
  expect(words(document.body)).not.toContain('Loading');
});

test('markup and very long names from outside are only text', async () => {
  const name = `<img src=x onerror=alert(1)>${'n'.repeat(228)}`;
  const text = '<b>x</b>\u202e';
  reply = pageOf([point(name, { data_type: 'string', value: text, unit: text, address: text, topic: text })]);
  await open();
  expect(words($('tbody button'))).toBe(name);
  await select(name);
  expect($$('main img, table img, table b, .details b, .details img')).toHaveLength(0);
  expect(document.body.textContent).not.toContain('\u202e');
  for (const place of ['tbody button', '.val', '.unit', '.adr', '.topic', 'h2', 'pre']) {
    expect($(`${place} bdi`), place).not.toBeNull();
  }
});

test('nothing on the page can change anything', async () => {
  await open('deviceDown');
  expect($$('button').map(words).filter((w) => !values.values.some((p) => p.point === w))).toEqual([]);
  expect($$('form')).toHaveLength(0);
});
