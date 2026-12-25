import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from '../App.svelte';
import { events, status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import { session } from '../lib/session.svelte';

type Answer = [status: number, body?: unknown];

const TOKEN = 'f'.repeat(64);
const agent = (name: string, more: object = {}) => ({
  name,
  scope: 'read',
  created: '2026-12-01T00:00:00.000Z',
  expires: '2027-03-01T00:00:00.000Z',
  expired: false,
  created_by: 'eve',
  ...more,
});

let answers: Record<string, () => Answer>;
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
    'GET /api/agents': () => [200, { agents: [agent('bot'), agent('old', { scope: 'propose', expired: true })] }],
    'POST /api/agents': () => [201, { agent: agent('new'), token: TOKEN }],
    'DELETE /api/agents/bot': () => [204],
  };
  vi.stubGlobal('fetch', async (path: string, init: RequestInit) => {
    const method = init.method ?? 'GET';
    requests.push({ method, path, body: init.body ? JSON.parse(String(init.body)) : undefined });
    const [code, body] = (answers[`${method} ${path}`] ?? (() => [404, { code: 'not_found' }]))();
    return new Response(code === 204 ? null : JSON.stringify(body ?? {}), { status: code });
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
async function open(hash = '#agents') {
  history.replaceState(null, '', `/${hash}`);
  await settle();
  app = mount(App, { target: document.body });
  await settle();
}
async function go(hash: string) {
  history.replaceState(null, '', `/${hash}`);
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await settle();
}
async function create(name: string, scope = 'read') {
  const set = (selector: string, value: string, type: string) => {
    const field = $<HTMLInputElement>(selector)!;
    field.value = value;
    field.dispatchEvent(new Event(type, { bubbles: true }));
  };
  set('[name=name]', name, 'input');
  set('[name=scope]', scope, 'change');
  $('main form')!.dispatchEvent(new SubmitEvent('submit', { bubbles: true, cancelable: true }));
  await settle();
}
const shown = () => [...document.querySelectorAll('input')].some((i) => i.value === TOKEN) || main().includes(TOKEN);

test('the list shows scope and expiry in words, and what read access shows is said', async () => {
  await open();
  const rows = [...document.querySelectorAll('main tbody tr')].map((r) => r.textContent!.replace(/\s+/g, ' '));
  expect(rows[0]).toContain('bot');
  expect(rows[0]).toContain('Read');
  expect(rows[1]).toContain('Read and propose');
  expect(rows[1]).toContain('Expired');
  expect(main()).toContain('model provider');
  expect(main()).toContain('live values');
});

test('the token is shown once and is gone after leaving', async () => {
  await open();
  await create('new', 'propose');
  expect(requests.find((r) => r.method === 'POST')!.body).toEqual({ name: 'new', scope: 'propose', days: 90 });
  expect($<HTMLInputElement>('input[readonly]')!.value).toBe(TOKEN);
  expect(document.activeElement).toBe($('input[readonly]'));
  expect(main()).toContain('only now');
  expect(JSON.stringify({ ...localStorage, ...sessionStorage }) + location.href).not.toContain(TOKEN);
  await go('#overview');
  await go('#agents');
  expect(shown()).toBe(false);
});

test('a refused name is told', async () => {
  answers['POST /api/agents'] = () => [409, { code: 'agent_exists' }];
  await open();
  await create('bot');
  expect($('[role=alert]')!.textContent).toContain('already');
});

test('revoke asks first', async () => {
  const confirm = vi.fn((_: string) => false);
  vi.stubGlobal('confirm', confirm);
  await open();
  button('Revoke bot')!.click();
  await settle();
  expect(confirm.mock.calls[0]![0]).toContain('bot');
  expect(requests.some((r) => r.method === 'DELETE')).toBe(false);
  confirm.mockReturnValue(true);
  button('Revoke bot')!.click();
  await settle();
  expect(requests.some((r) => r.method === 'DELETE' && r.path === '/api/agents/bot')).toBe(true);
});

test('a viewer has no link and nothing is asked for; Indonesian is there', async () => {
  role = 'viewer';
  setLang('id');
  await open();
  expect($('nav a[href="#agents"]')).toBeNull();
  expect($('nav a[href="#proposals"]')).toBeNull();
  expect(main()).toContain('Hanya Engineer');
  expect($('main form')).toBeNull();
  expect(requests.some((r) => r.path.startsWith('/api/agents'))).toBe(false);
});
