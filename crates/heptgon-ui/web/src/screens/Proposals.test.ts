import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from '../App.svelte';
import { events, status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import { session } from '../lib/session.svelte';

type Answer = [status: number, body?: unknown];

const BEFORE = 'connections:\n- id: press\n  host: a\n- id: gone\n';
const AFTER = 'connections:\n- id: press\n  host: evil\u202Emoc\n';
const proposal = (more: object = {}) => ({
  id: 2,
  agent: 'bot',
  reason: '<img src=x onerror=alert(1)> \u202Egnp.exe',
  created: '2026-12-01T00:00:00.000Z',
  state: 'open',
  base_sha256: 'a'.repeat(64),
  outdated: false,
  agent_gone: null,
  ...more,
});
const detail = (more: object = {}) => ({
  ...proposal(),
  change: {},
  sha256: 'a'.repeat(64),
  before: BEFORE,
  after: AFTER,
  problem: null,
  ...more,
});
const item = (id: string, more: object = {}) => ({ id, value: { id, ...more }, editable: true });

let answers: Record<string, (body: { text: string }) => Answer>;
let requests: { method: string; path: string; body: unknown }[];
let app: object | undefined;
let role: string;

beforeEach(() => {
  requests = [];
  role = 'engineer';
  answers = {
    'GET /api/session': () => [200, { user: 'eve', role }],
    'GET /api/status': () => [200, status('allFine')],
    'GET /api/events': () => [200, { ...events, events: [] }],
    'GET /api/config': () => [200, { sinks: [], connections: [] }],
    'GET /api/proposals': () => [200, { proposals: [proposal()] }],
    'GET /api/proposals/2': () => [200, detail()],
    'POST /api/config/items': ({ text }) => [
      200,
      {
        connections: text === BEFORE ? [item('press', { host: 'a' }), item('gone')] : [item('press', { host: 'evil\u202Emoc' })],
        sinks: [],
        templates: [],
      },
    ],
    'POST /api/proposals/2/apply': () => [200, { version: { sha256: 'b' }, result: { result: 'applied' } }],
    'POST /api/proposals/2/reject': () => [200, { id: 2, state: 'rejected' }],
  };
  vi.stubGlobal('fetch', async (path: string, init: RequestInit) => {
    const method = init.method ?? 'GET';
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    requests.push({ method, path, body });
    const [code, answer] = (answers[`${method} ${path}`] ?? (() => [404, { code: 'not_found' }]))(body);
    return new Response(JSON.stringify(answer ?? {}), { status: code });
  });
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  session.user = null;
  gateway.reset();
  setLang('en');
  history.replaceState(null, '', '/');
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
});

const $ = <T extends HTMLElement>(selector: string) => document.querySelector<T>(selector);
const main = () => $('main')!.textContent!.replace(/\s+/g, ' ');
const button = (name: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent!.replace(/\s+/g, ' ').trim() === name);
async function settle() {
  for (let i = 0; i < 10; i++) await Promise.resolve();
  await new Promise((done) => setTimeout(done, 5));
  flushSync();
}
async function open() {
  history.replaceState(null, '', '/#proposals');
  await settle();
  app = mount(App, { target: document.body });
  await settle();
}
async function click(name: string) {
  button(name)!.click();
  await settle();
}
const applied = () => requests.filter((r) => r.path.endsWith('/apply'));

test('agent, reason, entries and diff are shown as plain text, control characters visible', async () => {
  await open();
  await click('Review proposal 2');
  expect(main()).toContain('bot');
  expect(main()).toContain('<img src=x onerror=alert(1)> �gnp.exe');
  expect($('main img')).toBeNull();
  expect(main()).not.toContain('\u202E');
  expect($('.diff')!.textContent).toContain('evil�moc');
  expect(document.activeElement?.tagName).toBe('H2');
});

test('changed addresses and removals stand before the rest', async () => {
  await open();
  await click('Review proposal 2');
  const first = $('.first')!.textContent!.replace(/\s+/g, ' ');
  expect(first).toContain('press');
  expect(first).toContain('a');
  expect(first).toContain('evil�moc');
  expect(first).toContain('Removed: connection gone');
  const text = main();
  expect(text.indexOf('Check these first')).toBeLessThan(text.indexOf('Entries that change'));
  expect(text.indexOf('Entries that change')).toBeLessThan(text.indexOf('- is only in'));
});

test('apply sends the file that was seen, reject asks', async () => {
  const confirm = vi.fn(() => false);
  vi.stubGlobal('confirm', confirm);
  await open();
  await click('Review proposal 2');
  await click('Reject');
  expect(requests.some((r) => r.path.endsWith('/reject'))).toBe(false);
  await click('Apply');
  expect(applied()[0]!.body).toEqual({ base_sha256: 'a'.repeat(64) });
  expect($('[role=status]:not(.unseen)')!.textContent).toContain('Applied');
});

test('an outdated proposal cannot be applied', async () => {
  answers['GET /api/proposals'] = () => [200, { proposals: [proposal({ outdated: true })] }];
  answers['GET /api/proposals/2'] = () => [200, detail({ outdated: true })];
  await open();
  expect(main()).toContain('Outdated');
  await click('Review proposal 2');
  expect(button('Apply')!.disabled).toBe(true);
  expect(button('Reject')!.disabled).toBe(false);
});

test('a token that works no more is said, and apply asks', async () => {
  const confirm = vi.fn((_: string) => false);
  vi.stubGlobal('confirm', confirm);
  answers['GET /api/proposals/2'] = () => [200, detail({ agent_gone: 'revoked' })];
  await open();
  await click('Review proposal 2');
  expect(main()).toContain('was revoked');
  await click('Apply');
  expect(confirm.mock.calls[0]![0]).toContain('revoked');
  expect(applied()).toEqual([]);
});

test('a creator who is no Engineer any more is said, in both languages', async () => {
  answers['GET /api/proposals/2'] = () => [200, detail({ agent_gone: 'creator' })];
  await open();
  await click('Review proposal 2');
  expect(main()).toContain('no longer an Engineer');
  setLang('id');
  flushSync();
  expect(main()).toContain('bukan Engineer lagi');
});

test('without the summary nothing can be applied', async () => {
  answers['POST /api/config/items'] = () => [503, { code: 'busy' }];
  await open();
  await click('Review proposal 2');
  expect(button('Apply')!.disabled).toBe(true);
  expect($('[role=alert]')).not.toBeNull();
});

test('a refused apply is told', async () => {
  answers['POST /api/proposals/2/apply'] = () => [409, { code: 'changed' }];
  await open();
  await click('Review proposal 2');
  await click('Apply');
  expect($('[role=alert]')!.textContent).toContain('changed');
});

test('a viewer gets no action; Indonesian is there', async () => {
  role = 'viewer';
  setLang('id');
  await open();
  expect(main()).toContain('Hanya Engineer');
  expect($('main button')).toBeNull();
  expect(requests.some((r) => r.path.startsWith('/api/proposals'))).toBe(false);
});

const many = Array.from({ length: 2500 }, (_, i) => `  - p${i}\n`).join('');

test('more changed lines than are drawn cannot be applied, and it is said why', async () => {
  answers['GET /api/proposals/2'] = () => [200, detail({ after: BEFORE + many })];
  await open();
  await click('Review proposal 2');
  expect($('.diff')!.textContent).not.toContain('p2499');
  expect(button('Apply')!.disabled).toBe(true);
  expect(button('Reject')!.disabled).toBe(false);
  expect(main()).toContain('too long to show');
  setLang('id');
  flushSync();
  expect(main()).toContain('terlalu panjang');
});

test('a pure removal longer than what is drawn can be applied: the summary states it', async () => {
  const before = `${BEFORE}${many}`;
  answers['GET /api/proposals/2'] = () => [200, detail({ before, after: 'connections:\n- id: press\n  host: a\n' })];
  answers['POST /api/config/items'] = ({ text }) => [
    200,
    { connections: text === before ? [item('press'), item('gone')] : [item('press')], sinks: [], templates: [] },
  ];
  await open();
  await click('Review proposal 2');
  expect(button('Apply')!.disabled).toBe(false);
  expect(main()).not.toContain('too long to show');
});
