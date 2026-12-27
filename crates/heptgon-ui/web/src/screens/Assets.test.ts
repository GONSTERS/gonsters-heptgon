import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, test, vi } from 'vitest';
import { status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import type { Config } from '../lib/types';
import Assets from './Assets.svelte';

let app: object | undefined;

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  gateway.reset();
  setLang('en');
});

const $ = <T extends Element>(selector: string) => document.querySelector<T>(selector);
const $$ = <T extends Element>(selector: string) => [...document.querySelectorAll<T>(selector)];
const words = (e?: Element | null) => e?.textContent?.replace(/\s+/g, ' ').trim();
const button = (name: string) => $$<HTMLButtonElement>('button').find((b) => words(b) === name);
const branches = () => $$('tr.branch .twist').map(words);
const points = () => $$('tr.point button').map(words);

async function settle() {
  await new Promise((done) => setTimeout(done, 5));
  flushSync();
}
async function press(b: HTMLElement) {
  b.click();
  await settle();
}
async function find(text: string) {
  const input = $<HTMLInputElement>('input[type=search]')!;
  input.value = text;
  input.dispatchEvent(new Event('input', { bubbles: true }));
  await settle();
}

const connection = (id: string, asset: string, count: number) => ({
  id,
  connector: 'sim',
  asset,
  points: Array.from({ length: count }, (_, i) => ({ path: `g/p${i + 1}`, topic: `e/s/${asset}/data/g/p${i + 1}` })),
});
const config = (...connections: Config['connections']): Config => ({
  node: { enterprise: 'e', site: 's' },
  sinks: [],
  connections,
});

let asked: string[] = [];

async function open(c?: Config) {
  asked = [];
  vi.stubGlobal('fetch', async (path: string) => {
    asked.push(path);
    const id = decodeURIComponent(path.split('/')[3]!);
    const value = {
      point: 'g/p1', topic: '', address: 'sine', data_type: 'float64', unit: 'rpm', value: '12.5',
      quality: 'good', reason: null, value_ts: '2026-12-27T00:00:00Z',
    };
    return new Response(JSON.stringify({ connection: id, now: '2026-12-27T00:00:01Z', total: 1, values: [value] }));
  });
  if (c) {
    gateway.take(status('allFine'));
    gateway.config = c;
  }
  app = mount(Assets, { target: document.body });
  await settle();
}

test('points stand under their hierarchy and datasets, with their values and details', async () => {
  await open(config(connection('press-01', 'line1/press01', 2), connection('oven-02', 'line2/oven02', 1)));
  expect(branches()).toEqual(['e', 's', 'line1', 'press01', 'g', 'line2', 'oven02', 'g']);
  expect(points()).toEqual(['p1', 'p2', 'p1']);
  await vi.waitFor(() => expect(asked).toHaveLength(2));
  expect(asked).toEqual([
    '/api/connections/press-01/values?q=&offset=0&limit=2',
    '/api/connections/oven-02/values?q=&offset=0&limit=1',
  ]);
  expect(words($('tr.point'))).toContain('12.5');
  expect(words($('tr.point'))).toContain('rpm');
  const panel = $('.panel-side')!;
  expect(words(panel)).toContain('line1/press01');
  expect(words(panel)).toContain('sine');
  expect(panel.querySelector('a')!.getAttribute('href')).toBe('#connection/press-01?q=g%2Fp1');
});

test('a branch hides what is below it, and all can be closed and opened', async () => {
  await open(config(connection('press-01', 'line1/press01', 2)));
  const branch = $$<HTMLButtonElement>('.twist').find((b) => words(b) === 'press01')!;
  await press(branch);
  expect(points()).toEqual([]);
  expect(branches()).toEqual(['e', 's', 'line1', 'press01']);
  await press(button('Close all')!);
  expect(branches()).toEqual(['e']);
  await press(button('Open all')!);
  expect(points()).toEqual(['p1', 'p2']);
});

test('a search keeps the matching points and what is above them', async () => {
  await open(config(connection('press-01', 'line1/press01', 3), connection('oven-02', 'line2/oven02', 2)));
  await press(button('Close all')!);
  await find('OVEN');
  expect(branches()).toEqual(['e', 's', 'line2', 'oven02', 'g']);
  expect(points()).toEqual(['p1', 'p2']);
  await find('press01/g/p3');
  expect(points()).toEqual(['p3']);
  await find('nothing-here');
  expect(words($('[role=status]'))).toBe('Nothing found');
  expect($('table')).toBeNull();
});

test('many points are shown 200 at a time and only their values are asked for', async () => {
  await open(config(connection('press-01', 'line1/press01', 450)));
  await press(button('Open all')!);
  expect(points()).toHaveLength(200);
  asked = [];
  await press(button('Next page')!);
  expect(points()[0]).toBe('p201');
  expect(branches()).toEqual(['e', 's', 'line1', 'press01', 'g']);
  await vi.waitFor(() => expect(asked).not.toEqual([]));
  expect(asked).toEqual(['/api/connections/press-01/values?q=&offset=200&limit=200']);
});

test('without a JSON output there are no topics, and it says why', async () => {
  await open(config(connection('press-01', 'line1/press01', 1)));
  const s = status('allFine');
  s.sinks.shift();
  gateway.take(s);
  await settle();
  expect($('.topic')).toBeNull();
  expect(words(document.body)).toContain('No JSON output is set up, so points have no topic.');
});

test('loading and an empty config', async () => {
  await open();
  expect(words(document.body)).toBe('Assets The hierarchy with live values. Loading …');
  gateway.take(status('allFine'));
  gateway.config = config();
  await settle();
  expect(words(document.body)).toContain('No connection is set up, so nothing is read.');
});

test('names are only text', async () => {
  const c = connection('press-01', 'line1/<img src=x>\u202e', 1);
  c.points[0]!.path = '<b>x</b>\u202e';
  await open(config(c));
  expect($('img, td b, th b')).toBeNull();
  expect(document.body.textContent).not.toContain('\u202e');
});
