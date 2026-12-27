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
const branch = (name: string) =>
  $$<HTMLButtonElement>('button[aria-expanded]').find((b) => words(b)!.startsWith(`${name} `))!;
const button = (name: string) => $$<HTMLButtonElement>('button').find((b) => words(b) === name);

async function settle() {
  await new Promise((done) => setTimeout(done, 5));
  flushSync();
}
async function press(b: HTMLElement) {
  b.click();
  await settle();
}

const connection = (id: string, asset: string, points: number) => ({
  id,
  connector: 'sim',
  asset,
  points: Array.from({ length: points }, (_, i) => ({ path: `g/p${i + 1}`, topic: `e/s/${asset}/data/g/p${i + 1}` })),
});
const config = (...connections: Config['connections']): Config => ({ sinks: [], connections });

async function open(c?: Config, name: Parameters<typeof status>[0] = 'allFine') {
  if (c) {
    gateway.take(status(name));
    gateway.config = c;
  }
  app = mount(Assets, { target: document.body });
  await settle();
}

test('a small tree has its top level open; points link to their connection and have a topic', async () => {
  await open(config(connection('press-01', 'line1/press01', 2), connection('oven-02', 'line2/oven02', 1)));
  expect(words($('h1'))).toBe('Assets');
  expect($$('button[aria-expanded]').map((b) => [words(b), b.getAttribute('aria-expanded')])).toEqual([
    ['line1 2 points', 'true'],
    ['press01 2 points', 'false'],
    ['line2 1 point', 'true'],
    ['oven02 1 point', 'false'],
  ]);
  expect($('.topic')).toBeNull();
  await press(branch('press01'));
  expect(branch('press01').getAttribute('aria-expanded')).toBe('true');
  // Lists in lists, so that a screen reader knows the level.
  expect($('ul ul ul .topic')).not.toBeNull();
  expect($$('.topic').map(words)).toEqual(['e/s/line1/press01/data/g/p1', 'e/s/line1/press01/data/g/p2']);
  expect($$('li li li a').map((a) => [words(a), a.getAttribute('href')])).toEqual([
    ['g/p1', '#connection/press-01?q=g%2Fp1'],
    ['g/p2', '#connection/press-01?q=g%2Fp2'],
  ]);
  expect(button('Copy topic')!.getAttribute('aria-label')).toBe('Copy topic of g/p1');
  await press(branch('press01'));
  expect($('.topic')).toBeNull();
  await press(branch('line1'));
  expect(branch('press01')).toBeUndefined();
});

test('20,000 points: closed branches are not in the page, an open one shows 200 at a time', async () => {
  const lines = Array.from({ length: 20 }, (_, l) =>
    Array.from({ length: 5 }, (_, a) => connection(`c-${l}-${a}`, `line${l + 1}/asset${a + 1}`, 200)),
  ).flat();
  lines[0] = connection('c-0-0', 'line1/asset1', 450);
  await open(config(...lines));
  const size = () => $$('*').length;
  // 100 assets are too many to open them all.
  expect($$('button[aria-expanded]')).toHaveLength(20);
  expect(size()).toBeLessThan(200);
  await press(branch('line1'));
  await press(branch('asset1'));
  expect($$('.topic')).toHaveLength(200);
  await press(button('Show 200 more')!);
  expect($$('.topic')).toHaveLength(400);
  expect(words(document.activeElement)).toBe('g/p201');
  await press(button('Show 50 more')!);
  expect($$('.topic')).toHaveLength(450);
  expect(button('Show 50 more')).toBeUndefined();
  expect(words(document.activeElement)).toBe('g/p401');
});

test('more than 200 names at the top level are added in steps too', async () => {
  const names = Array.from({ length: 250 }, (_, i) => connection(`c-${i + 1}`, `asset${i + 1}`, 1));
  await open(config(...names));
  expect($$('button[aria-expanded]')).toHaveLength(200);
  await press(button('Show 50 more')!);
  expect($$('button[aria-expanded]')).toHaveLength(250);
  expect(words(document.activeElement)).toBe('asset201 1 point');
  expect(button('Show 50 more')).toBeUndefined();
});

test('a new config keeps what is open', async () => {
  await open(config(connection('press-01', 'line1/press01', 1)));
  await press(branch('press01'));
  branch('press01').focus();
  const same = branch('press01');
  gateway.config = config(connection('new', 'line1/new', 1), connection('press-01', 'line1/press01', 2));
  await settle();
  expect($$('.topic')).toHaveLength(2);
  expect(branch('press01')).toBe(same);
  expect(document.activeElement).toBe(same);
});

test('without a JSON output there are no topics, and it says why', async () => {
  await open(config(connection('press-01', 'line1/press01', 1)));
  const s = status('allFine');
  s.sinks.shift();
  gateway.take(s);
  await press(branch('press01'));
  expect($$('li li li a').map(words)).toEqual(['g/p1']);
  expect($('.topic')).toBeNull();
  expect(button('Copy topic')).toBeUndefined();
  expect(words(document.body)).toContain('No JSON output is set up, so points have no topic.');
  // The gateway starts: its status has no output yet, but the config has one.
  s.sinks = [];
  gateway.take({ ...s });
  const sinks = [{ id: 'json-uns', type: 'mqtt-json', url: 'mqtt://uns.plant.example:1883', sparkplug: null }];
  gateway.config = { ...gateway.config!, sinks };
  await settle();
  expect($$('.topic')).toHaveLength(1);
  expect(words(document.body)).not.toContain('No JSON output');
});

test('loading, a config that does not come, and an empty one', async () => {
  await open();
  expect(words(document.body)).toBe('Assets Loading …');
  vi.stubGlobal('fetch', async () => new Response('{"code":"daemon_refused"}', { status: 502 }));
  gateway.take(status('allFine'));
  gateway.keepConfig(gateway.status!);
  await settle();
  vi.unstubAllGlobals();
  expect(words(document.body)).toContain('The service heptgond on the gateway refused to answer');
  expect(words(document.body)).not.toContain('Loading');
  gateway.config = config();
  await settle();
  expect(words(document.body)).toContain('No connection is set up, so nothing is read.');
  gateway.fail('daemon_unreachable');
  await settle();
  expect(words($('.notice strong'))).toBe('The gateway service is not answering');
});

test('names are only text', async () => {
  const c = connection('press-01', 'line1/<img src=x>\u202e', 1);
  c.points[0]!.path = '<b>x</b>\u202e';
  await open(config(c));
  await press($$<HTMLButtonElement>('button[aria-expanded]')[1]!);
  expect($('img, li b')).toBeNull();
  expect(document.body.textContent).not.toContain('\u202e');
  expect(words($('li li li a bdi'))).toBe('<b>x</b>�');
});

test('a search keeps the matching assets and points and opens them', async () => {
  await open(config(connection('press-01', 'line1/press01', 3), connection('oven-02', 'line2/oven02', 2)));
  const find = async (text: string) => {
    const input = $<HTMLInputElement>('input[type=search]')!;
    input.value = text;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    await settle();
  };
  const links = () => $$('li.point a').map(words);
  await find('OVEN');
  expect($$('button[aria-expanded]').map(words)).toEqual(['line2 2 points', 'oven02 2 points']);
  expect(links()).toEqual(['g/p1', 'g/p2']);
  await find('g/p3');
  expect(links()).toEqual(['g/p3']);
  expect(words($('[role=status]'))).toBe('1 point');
  await press(branch('press01'));
  expect(links()).toEqual([]);
  await find('nothing-here');
  expect(words($('[role=status]'))).toBe('Nothing found');
  await find('');
  expect(links()).toEqual([]);
  expect(branch('line1').getAttribute('aria-expanded')).toBe('true');
});
