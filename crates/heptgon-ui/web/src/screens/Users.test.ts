import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { setLang } from '../lib/prefs.svelte';
import { session } from '../lib/session.svelte';
import Account from './Account.svelte';
import Users from './Users.svelte';

let requests: { method: string; path: string; body: unknown }[];
let refuse: string | undefined;
let app: object | undefined;

beforeEach(() => {
  setLang('en');
  requests = [];
  refuse = undefined;
  session.user = { user: 'eve', role: 'engineer' };
  vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    requests.push({ method, path, body: init.body ? JSON.parse(String(init.body)) : undefined });
    if (method === 'GET') {
      return new Response(JSON.stringify([{ user: 'eve', role: 'engineer' }, { user: 'bob', role: 'viewer' }]));
    }
    return refuse
      ? new Response(JSON.stringify({ code: refuse }), { status: 409 })
      : new Response(null, { status: 204 });
  });
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  session.user = null;
  vi.unstubAllGlobals();
});

async function settle() {
  await new Promise((done) => setTimeout(done, 10));
  flushSync();
}
const button = (name: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim().replace(/\s+/g, ' ') === name)!;
const inputs = () => [...document.querySelectorAll('input')];
function type(input: HTMLInputElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
}

test('an Engineer adds a user and cannot act on the own account', async () => {
  app = mount(Users, { target: document.body });
  await settle();
  expect(button('Remove user eve')).toBeUndefined();
  expect(button('Remove user bob')).toBeDefined();
  const [name, password] = inputs();
  type(name!, ' ann ');
  type(password!, 'correct horse');
  button('Add a user').click();
  await settle();
  expect(requests.find((r) => r.method === 'POST')).toEqual({
    method: 'POST',
    path: '/api/users',
    body: { user: 'ann', role: 'viewer', password: 'correct horse' },
  });
  expect(document.querySelector('[role=status]')!.textContent).toContain('ann was added');
  expect(inputs()[1]!.value).toBe('');
});

test('a refusal is said in words', async () => {
  refuse = 'last_engineer';
  vi.stubGlobal('confirm', () => true);
  app = mount(Users, { target: document.body });
  await settle();
  button('Remove user bob').click();
  await settle();
  expect(requests.some((r) => r.method === 'DELETE' && r.path === '/api/users/bob')).toBe(true);
  expect(document.querySelector('[role=alert]')!.textContent).toContain('The last Engineer');
});

test('the own password is sent only when the two new ones agree', async () => {
  app = mount(Account, { target: document.body });
  flushSync();
  const [current, next, again] = inputs();
  type(current!, 'the old password');
  type(next!, 'the new password');
  type(again!, 'another password');
  button('Change password').click();
  await settle();
  expect(requests).toEqual([]);
  type(again!, 'the new password');
  button('Change password').click();
  await settle();
  expect(requests).toEqual([
    { method: 'POST', path: '/api/password', body: { current: 'the old password', new: 'the new password' } },
  ]);
  expect(current!.value).toBe('');
});
