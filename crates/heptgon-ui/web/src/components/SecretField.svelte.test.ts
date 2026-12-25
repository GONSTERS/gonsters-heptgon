import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { setLang } from '../lib/prefs.svelte';
import type { Field } from '../lib/schema';
import SchemaFields from './SchemaFields.svelte';

const FIELDS: Field[] = [
  { key: 'password', kind: 'text', required: false, help: '', secret: true },
];
const DIR = '/var/lib/heptgon/secrets';
const VALUE = 'hunter2-very-secret';

type Answer = [status: number, body?: unknown];
let answers: { list: () => Answer | Promise<Answer>; put: () => Answer | Promise<Answer> };
let requests: { method: string; path: string; body: any }[];
let app: object | undefined;
let form: HTMLFormElement;
let typed: number;
let submitted: number;

beforeEach(() => {
  requests = [];
  typed = submitted = 0;
  answers = { list: () => [200, { dir: DIR, names: ['broker', 'old'] }], put: () => [204] };
  vi.stubGlobal('confirm', vi.fn(() => true));
  vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    requests.push({ method, path, body: init.body ? JSON.parse(String(init.body)) : undefined });
    const [status, json] = await answers[method === 'GET' ? 'list' : 'put']();
    return new Response(json === undefined ? null : JSON.stringify(json), { status });
  });
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  localStorage.clear();
  sessionStorage.clear();
  setLang('en');
  vi.unstubAllGlobals();
});

async function show(start: Record<string, unknown> = {}) {
  let value = $state.raw(start);
  form = document.body.appendChild(document.createElement('form'));
  form.addEventListener('input', () => typed++);
  form.addEventListener('change', () => typed++);
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    submitted++;
  });
  app = mount(SchemaFields, {
    // Svelte delegates at the mount target, so the target is inside the form, as in the app.
    target: form.appendChild(document.createElement('div')),
    props: {
      fields: FIELDS,
      get value() {
        return value;
      },
      onchange: (v: Record<string, unknown>) => (value = v),
    },
  });
  flushSync();
  return () => value;
}

async function settle() {
  for (let i = 0; i < 5; i++) await new Promise((done) => setTimeout(done));
  flushSync();
}
const button = (name: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === name)!;
const input = (label: string) => {
  const l = [...document.querySelectorAll('label')].find((l) => l.textContent!.trim() === label)!;
  return document.getElementById(l.htmlFor) as HTMLInputElement;
};
async function openPanel() {
  button('Set a new password for password').click();
  await settle();
}
async function fill(name: string, value = VALUE) {
  for (const [el, text] of [
    [input('Name to keep it under'), name],
    [input('New password'), value],
  ] as const) {
    el.value = text;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  }
  flushSync();
}
async function save(name: string, value = VALUE) {
  await fill(name, value);
  button('Save password').click();
  await settle();
}
const puts = () => requests.filter((r) => r.method === 'PUT');
/** Everywhere the value could have stayed. */
function nowhere() {
  const kept = [
    document.body.innerHTML,
    ...[...document.querySelectorAll('input, textarea')].map((e) => (e as HTMLInputElement).value),
    JSON.stringify(localStorage),
    JSON.stringify(sessionStorage),
    location.href,
  ].join('\n');
  expect(kept).not.toContain(VALUE);
}

test('the password is sent once, cleared, and the field gets the reference', async () => {
  const value = await show();
  await openPanel();
  expect(input('New password').type).toBe('password');
  expect(input('New password').autocomplete).toBe('new-password');
  expect(document.body.textContent).toContain('broker');
  await save('plc-1');
  expect(puts()).toEqual([{ method: 'PUT', path: '/api/secrets/plc-1', body: { value: VALUE } }]);
  expect(confirm).not.toHaveBeenCalled();
  expect(value().password).toBe(`\${file:${DIR}/plc-1}`);
  expect(document.body.textContent).toContain('Saved as plc-1.');
  expect(document.body.textContent).toContain('next reload that restarts');
  nowhere();
});

test('the input is empty while the gateway has not answered', async () => {
  let answer!: (a: Answer) => void;
  answers.put = () => new Promise((done) => (answer = done));
  await show();
  await openPanel();
  await save('plc-1');
  expect(input('New password').value).toBe('');
  button('Save password').click();
  await settle();
  expect(puts()).toHaveLength(1);
  answer([204]);
  await settle();
  nowhere();
});

test.each<[number, string, string]>([
  [409, 'invalid_request', 'The store is full'],
  [400, 'invalid_request', 'did not accept the password'],
  [413, 'too_large', 'did not accept the password'],
  [500, 'internal', 'could not be saved (internal)'],
])('after %i the input is empty, the field unchanged and nothing echoed', async (status, code, words) => {
  answers.put = () => [status, { code, error: `bad value ${VALUE}` }];
  const value = await show({ password: '${env:OLD}' });
  await openPanel();
  await save('plc-1');
  expect(document.querySelector('[role=alert]')!.textContent).toContain(words);
  expect(value().password).toBe('${env:OLD}');
  nowhere();
});

test('a list that cannot be read sends nothing and clears the input', async () => {
  await show();
  await openPanel();
  answers.list = () => Promise.reject(new Error(VALUE));
  await save('plc-1');
  expect(puts()).toEqual([]);
  expect(document.querySelector('[role=alert]')!.textContent).toContain('No connection');
  nowhere();
});

test('names that cannot be listed are not a password that could not be saved', async () => {
  answers.list = () => [502, { code: 'daemon_unreachable' }];
  await show();
  await openPanel();
  expect(document.querySelector('[role=alert]')!.textContent).toContain('stored names could not be read (daemon_unreachable)');
});

test('a name that has a password is replaced only after a yes', async () => {
  vi.mocked(confirm).mockReturnValueOnce(false);
  const value = await show();
  await openPanel();
  await save('old');
  expect(vi.mocked(confirm).mock.calls[0]![0]).toContain('old');
  expect(vi.mocked(confirm).mock.calls[0]![0]).toContain('save it under a new name');
  expect(puts()).toEqual([]);
  expect(value()).toEqual({});
  nowhere();
  await save('old');
  expect(puts()).toHaveLength(1);
  expect(value().password).toBe(`\${file:${DIR}/old}`);
});

test.each(['', 'A', 'a/b', '..', 'x'.repeat(65)])('the name %j is not sent', async (name) => {
  await show();
  await openPanel();
  await save(name);
  expect(puts()).toEqual([]);
  expect(document.querySelector('[role=alert]')).not.toBeNull();
  nowhere();
});

test('keys: Enter saves and does not submit the form; typing does not reach it', async () => {
  await show();
  await openPanel();
  expect(document.activeElement).toBe(input('Name to keep it under'));
  typed = 0;
  await fill('plc-1');
  expect(typed).toBe(0);
  const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
  input('New password').dispatchEvent(enter);
  await settle();
  expect(enter.defaultPrevented).toBe(true);
  expect(submitted).toBe(0);
  expect(puts()).toHaveLength(1);
  expect(document.activeElement).toBe(button('Set a new password for password'));
});

test('Indonesian', async () => {
  setLang('id');
  await show();
  expect(button('Isi kata sandi baru untuk password')).toBeDefined();
});
