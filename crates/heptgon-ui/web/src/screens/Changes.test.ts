import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from '../App.svelte';
import { events, status } from '../fixtures';
import { draftOf, drafts } from '../lib/draft.svelte';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import { session } from '../lib/session.svelte';

type Answer = [status: number, body?: unknown];

const NOW = '\uFEFFsite: now\r\n';
const OLD = '\uFEFFsite: old\r\n';
const version = (id: number, more: object = {}) => ({
  id,
  ts: 1_700_000_000 + id,
  user: 'eve',
  note: `note ${id}`,
  sha256: String(id).repeat(64),
  current: false,
  ...more,
});
const file = {
  text: NOW,
  sha256: 'a'.repeat(64),
  managed: true,
  writable: true,
  reason: null,
  running: { state: 'same', check: null },
};

let answers: Record<string, () => Answer>;
let requests: { method: string; path: string }[];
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
    'GET /api/config/file': () => [200, file],
    'GET /api/config/versions': () => [
      200,
      { versions: [version(3, { current: true }), version(2), version(1, { user: '', note: '' })] },
    ],
    'GET /api/config/versions/2': () => [200, { id: 2, text: OLD }],
    'GET /api/config/versions/3': () => [200, { id: 3, text: NOW }],
    'POST /api/logout': () => [204],
  };
  vi.stubGlobal('fetch', async (path: string, init: RequestInit) => {
    const method = init.method ?? 'GET';
    requests.push({ method, path });
    const [code, body] = (answers[`${method} ${path}`] ?? (() => [404, { code: 'not_found' }]))();
    return new Response(code === 204 ? null : JSON.stringify(body ?? {}), { status: code });
  });
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  session.user = null;
  session.ended = false;
  for (const user in drafts) delete drafts[user];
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
async function open(hash = '#changes') {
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
async function click(name: string) {
  button(name)!.click();
  await settle();
}

test('the versions are listed newest first, with who saved them and which one the file has', async () => {
  await open();
  const rows = [...document.querySelectorAll('main tbody tr')].map((r) => r.textContent!.replace(/\s+/g, ' '));
  expect(rows).toHaveLength(3);
  expect(rows[0]).toContain('Version 3');
  expect(rows[0]).toContain('The file now');
  expect(rows[1]).toContain('note 2');
  expect(rows[1]).toContain('eve');
  expect(rows[1]).not.toContain('The file now');
  expect(rows[2]).toContain('Found on disk');
});

test('the diff says which side is which: - is the current file, + the chosen version', async () => {
  await open();
  await click('Compare version 2');
  expect(main()).toContain('- is only in the current file, + is only in version 2');
  const line = (op: string) => $(`.diff .${op}`)!.textContent;
  expect(line('d')).toContain('site: now');
  expect(line('d')).toContain('only in the current file');
  expect(line('a')).toContain('site: old');
  expect(line('a')).toContain('only in version 2');
  expect(document.activeElement?.tagName).toBe('H2');
});

test('a version with the text of the file has no diff', async () => {
  await open();
  await click('Compare version 3');
  expect(main()).toContain('same as the current file');
  expect($('.diff')).toBeNull();
});

test('using a version opens it as a draft on the config page and sends nothing', async () => {
  await open();
  await click('Compare version 2');
  await click('Use this version');
  expect(location.hash).toBe('#yaml');
  expect(draftOf('eve').text).toBe(OLD);
  expect($<HTMLTextAreaElement>('textarea[name=config]')!.value).toBe('site: old\n');
  expect(requests.filter((r) => r.method !== 'GET')).toEqual([]);
});

test('it asks before a kept copy is overwritten', async () => {
  const confirm = vi.fn(() => false);
  vi.stubGlobal('confirm', confirm);
  Object.assign(draftOf('eve'), { text: 'mine\n', base: { text: NOW, sha256: file.sha256 }, kept: 'older\n' });
  await open();
  await click('Compare version 2');
  await click('Use this version');
  expect(confirm).toHaveBeenCalledOnce();
  expect(location.hash).toBe('#changes');
  expect(draftOf('eve').text).toBe('mine\n');
  confirm.mockReturnValue(true);
  await click('Use this version');
  expect(draftOf('eve').kept).toBe('mine\n');
  expect(draftOf('eve').text).toBe(OLD);
});

test('a version cannot be used while an apply runs', async () => {
  draftOf('eve').busy = 'apply';
  await open();
  await click('Compare version 2');
  expect(button('Use this version')!.disabled).toBe(true);
  expect(main()).toContain('Applying');
});

test('no versions yet', async () => {
  answers['GET /api/config/versions'] = () => [200, { versions: [] }];
  await open();
  expect(main()).toContain('No versions yet');
  expect($('main table')).toBeNull();
});

test('a list and a version that cannot be read are told', async () => {
  await open();
  await click('Compare version 1');
  expect(main()).toContain('no longer there');
  answers['GET /api/config/versions'] = () => [403, { code: 'tls_required' }];
  await click('Load the versions again');
  expect(main()).toContain('TLS');
});

test('a viewer has no link and nothing is asked for; Indonesian is there', async () => {
  role = 'viewer';
  setLang('id');
  await open();
  expect($('nav a[href="#changes"]')).toBeNull();
  expect(main()).toContain('Hanya Engineer');
  expect(requests.some((r) => r.path.startsWith('/api/config/versions'))).toBe(false);
});

test('the page is read again when an apply ends, and the chosen version stays', async () => {
  const d = draftOf('eve');
  d.busy = 'apply';
  await open();
  await click('Compare version 2');
  answers['GET /api/config/versions'] = () => [200, { versions: [version(4, { current: true }), version(2)] }];
  answers['GET /api/config/file'] = () => [200, { ...file, text: OLD }];
  // As `applyDraft` ends.
  d.busy = '';
  d.round++;
  await settle();
  expect(main()).toContain('Version 4');
  expect(main()).toContain('same as the current file');
});

test('the chosen version is marked as current, not as a pressed button', async () => {
  await open();
  await click('Compare version 2');
  expect(button('Compare version 2')!.getAttribute('aria-current')).toBe('true');
  expect(button('Compare version 3')!.hasAttribute('aria-current')).toBe(false);
  expect($('[aria-pressed]')).toBeNull();
});

test('an unedited version does not take the place of the kept copy', async () => {
  const confirm = vi.fn(() => true);
  vi.stubGlobal('confirm', confirm);
  Object.assign(draftOf('eve'), { text: 'mine\n', base: { text: NOW, sha256: file.sha256 } });
  await open();
  await click('Compare version 2');
  // A dirty draft and no kept copy: nothing to ask.
  await click('Use this version');
  expect(confirm).not.toHaveBeenCalled();
  expect(draftOf('eve').kept).toBe('mine\n');
  await go('#changes');
  await click('Compare version 3');
  await click('Use this version');
  expect(confirm).not.toHaveBeenCalled();
  expect(draftOf('eve').kept).toBe('mine\n');
  expect(draftOf('eve').text).toBe(NOW);
});

test('the question names the draft that is open now', async () => {
  const confirm = vi.fn((_: string) => false);
  vi.stubGlobal('confirm', confirm);
  Object.assign(draftOf('eve'), { text: 'mine\n', base: { text: NOW, sha256: file.sha256 }, kept: 'older\n' });
  await open();
  await click('Compare version 2');
  await click('Use this version');
  expect(confirm.mock.calls[0]![0]).toContain('The draft that is open now');
});

test('an unreadable current file is told, and the version can still be opened', async () => {
  answers['GET /api/config/file'] = () => [200, { ...file, text: null, sha256: null, reason: 'not_utf8' }];
  await open();
  await click('Compare version 2');
  expect(main()).toContain('nothing to compare with');
  expect($('.diff')).toBeNull();
  expect(button('Use this version')!.disabled).toBe(false);
});

test('a stale sign of input names the button of this page', async () => {
  answers['GET /api/config/versions'] = () => [403, { code: 'not_active' }];
  await open();
  expect(main()).toContain('Select Load the versions again');
});

test('the notes that the service writes itself are in the language of the page', async () => {
  answers['GET /api/config/versions'] = () => [
    200,
    { versions: [version(2, { note: 'restored after a failed reload' }), version(1, { user: '', note: 'found on disk' })] },
  ];
  setLang('id');
  await open();
  expect(main()).toContain('Dikembalikan setelah reload gagal');
  expect(main()).not.toContain('restored after');
  expect(main()).not.toContain('found on disk');
});

test('the note of an applied proposal is in the language of the page', async () => {
  answers['GET /api/config/versions'] = () => [200, { versions: [version(2, { note: 'proposal 7 by agent bot' })] }];
  setLang('id');
  await open();
  expect(main()).toContain('Usulan 7 dari agen bot');
});
