import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from '../App.svelte';
import { events, status } from '../fixtures';
import { get } from '../lib/api';
import { drafts, useVersion } from '../lib/draft.svelte';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import { session } from '../lib/session.svelte';

type Answer = [status: number, body?: unknown];

const SHA = 'a'.repeat(64);
const SHA2 = 'b'.repeat(64);
const TEXT = '\uFEFFnode:\r\n  site: s\r\n\t# tab\r\n';
const NOTHING = { diagnostics: [], refused: null, added: [], removed: [], restarted: [], unchanged: [] };
const file = (more: object = {}) => ({
  text: TEXT,
  sha256: SHA,
  managed: true,
  writable: true,
  reason: null,
  running: { state: 'same', check: null },
  ...more,
});
/** As the server: from then on the file holds what was sent. */
function applied(): Answer {
  const { text } = posts('/api/config/apply').at(-1)!.body;
  answers['GET /api/config/file'] = () => [200, file({ text, sha256: SHA2 })];
  return [
    200,
    { version: { id: 2, ts: 1, user: 'eve', note: '', sha256: SHA2 }, result: { result: 'applied' } },
  ];
}

let answers: Record<string, () => Answer | Promise<Answer>>;
let requests: { method: string; path: string; body: any }[];
let app: object | undefined;
let role: string;
let user: string;

beforeEach(() => {
  requests = [];
  role = 'engineer';
  user = 'eve';
  answers = {
    'GET /api/session': () => [200, { user, role }],
    'GET /api/status': () => [200, status('allFine')],
    'GET /api/events': () => [200, { ...events, events: [] }],
    'GET /api/config': () => [200, { sinks: [], connections: [] }],
    'GET /api/config/file': () => [200, file()],
    'POST /api/config/check': () => [200, { ...NOTHING, restarted: ['connection:press-01'] }],
    'POST /api/config/apply': () => applied(),
    'POST /api/login': () => [204],
    'POST /api/logout': () => [204],
  };
  vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    requests.push({ method, path, body: init.body ? JSON.parse(String(init.body)) : undefined });
    const [status, json] = await answers[`${method} ${path.split('?')[0]}`]!();
    return new Response(json === undefined ? null : JSON.stringify(json), { status });
  });
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  history.replaceState(null, '', '/');
  session.user = null;
  session.ended = false;
  for (const name of Object.keys(drafts)) delete drafts[name];
  gateway.reset();
  setLang('en');
  vi.unstubAllGlobals();
});

const $ = <T extends HTMLElement>(selector: string) => document.querySelector<T>(selector);
const main = () => $('main')!.textContent!.replace(/\s+/g, ' ');
const button = (name: string | RegExp) =>
  [...document.querySelectorAll('button')].find((b) =>
    typeof name === 'string' ? b.textContent!.trim() === name : name.test(b.textContent!),
  );
const area = () => $<HTMLTextAreaElement>('textarea[name=config]')!;
const posts = (path: string) => requests.filter((r) => r.method === 'POST' && r.path === path);

async function settle() {
  for (let i = 0; i < 10; i++) await Promise.resolve();
  await new Promise((done) => setTimeout(done, 5));
  flushSync();
}
async function go(hash: string) {
  history.replaceState(null, '', `/${hash}`);
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await settle();
}
async function open(hash = '#yaml') {
  history.replaceState(null, '', `/${hash}`);
  await settle();
  app = mount(App, { target: document.body });
  await settle();
}
async function click(name: string | RegExp) {
  button(name)!.click();
  await settle();
}
async function type(value: string) {
  area().value = value;
  area().dispatchEvent(new Event('input', { bubbles: true }));
  await settle();
}
const apply = () => button(/^\s*Apply/);
const EDITED = 'node:\n  site: t\n\t# tab\n';
const EDITED_RAW = '\uFEFFnode:\r\n  site: t\r\n\t# tab\r\n';

async function ready() {
  await open();
  await type(EDITED);
  await click('Check');
}

test('a viewer has no link and no editor, and the file is not asked for', async () => {
  role = 'viewer';
  await open();
  expect($('nav a[href="#yaml"]')).toBeNull();
  expect($('textarea')).toBeNull();
  expect(main()).toContain('Only an Engineer');
  expect(requests.some((r) => r.path.startsWith('/api/config/file'))).toBe(false);
});

test('CRLF, tab and BOM reach the API as they are in the file', async () => {
  await ready();
  expect(area().value).toBe('node:\n  site: s\n\t# tab\n'.replace('s\n\t', 't\n\t'));
  expect(posts('/api/config/check')[0]!.body).toEqual({ text: EDITED_RAW });
  await click('Apply 1 change');
  expect(posts('/api/config/apply')[0]!.body).toEqual({ base_sha256: SHA, text: EDITED_RAW, note: '' });
  expect(main()).toContain('Applied. heptgond runs this config now.');
});

test('apply is off until the text in the box is the checked one', async () => {
  await open();
  expect(apply()).toBeUndefined();
  await type(EDITED);
  expect(apply()).toBeUndefined();
  await click('Check');
  expect(apply()!.disabled).toBe(false);
  expect(main()).toContain('Restart: connection press-01');
  expect($('.diff')!.textContent).toContain('site: t');
  await type(EDITED + '# more\n');
  expect(apply()).toBeUndefined();
});

test('a removed connection says that its retained messages stay', async () => {
  answers['POST /api/config/check'] = () => [200, { ...NOTHING, removed: ['connection:press-01'] }];
  await ready();
  expect(main()).toContain('retained messages');
});

test('a diagnostic jumps to its line', async () => {
  answers['POST /api/config/check'] = () => [
    200,
    { ...NOTHING, diagnostics: [{ path: 'node.site', line: 2, column: 3, message: 'bad site' }] },
  ];
  await ready();
  expect(apply()).toBeUndefined();
  await click(/Line 2/);
  expect(document.activeElement).toBe(area());
  expect(area().value.slice(area().selectionStart, area().selectionEnd)).toBe('  site: t');
});

test('a second apply is not sent while one runs, also after leaving the tab', async () => {
  let finish!: () => void;
  answers['POST /api/config/apply'] = () => new Promise((done) => (finish = () => done(applied())));
  await ready();
  apply()!.click();
  apply()!.click();
  await settle();
  await go('#overview');
  await go('#yaml');
  expect(area().readOnly).toBe(true);
  expect(apply()?.disabled ?? true).toBe(true);
  expect(useVersion('eve', 'x')).toBe(false);
  expect(posts('/api/config/apply')).toHaveLength(1);
  finish();
  await settle();
  expect(main()).toContain('Applied.');
});

test('a stale draft gets the new file and keeps its own text', async () => {
  await ready();
  answers['POST /api/config/apply'] = () => [409, { code: 'changed' }];
  answers['GET /api/config/file'] = () => [200, file({ text: 'hand: edit\n', sha256: SHA2 })];
  await click('Apply 1 change');
  expect(main()).toContain('Nothing was changed');
  expect(main()).not.toContain('Applied.');
  expect(area().value).toContain('site: t');
  expect(apply()?.disabled ?? true).toBe(true);
  await click('Open the new file');
  expect(area().value).toBe('hand: edit\n');
  expect($<HTMLTextAreaElement>('textarea[name=kept]')!.value).toContain('site: t');
});

test('a draft survives another tab and the end of the session, and nobody else sees it', async () => {
  await open();
  await type(EDITED);
  await go('#overview');
  await go('#yaml');
  expect(area().value).toBe(EDITED);

  const unload = new Event('beforeunload', { cancelable: true });
  window.dispatchEvent(unload);
  expect(unload.defaultPrevented).toBe(true);

  answers['GET /api/events'] = () => [401, { code: 'signed_out' }];
  await get('/api/events').catch(() => {});
  await settle();
  expect(main()).toContain('Your draft of the config is kept');

  answers['GET /api/events'] = () => [200, events];
  user = 'bo';
  session.user = { user: 'bo', role: 'engineer' };
  await settle();
  expect(area().value).not.toContain('site: t');
  session.user = { user: 'eve', role: 'engineer' };
  await settle();
  expect(area().value).toBe(EDITED);
});

test('sign out asks before a draft is lost', async () => {
  const confirm = vi.fn(() => false);
  vi.stubGlobal('confirm', confirm);
  await open();
  await type(EDITED);
  await click('Sign out');
  expect(confirm).toHaveBeenCalledOnce();
  expect(posts('/api/logout')).toHaveLength(0);
  confirm.mockReturnValue(true);
  await click('Sign out');
  expect(posts('/api/logout')).toHaveLength(1);
  expect(drafts['eve']).toBeUndefined();
});

test.each<[number, object, string[]]>([
  [403, { code: 'forbidden' }, ['Nothing was changed', 'Engineer']],
  [403, { code: 'tls_required' }, ['Nothing was changed', 'TLS']],
  [403, { code: 'not_active' }, ['Nothing was changed']],
  [403, { code: 'bad_origin' }, ['Nothing was changed', 'address']],
  [413, { code: 'too_large' }, ['Nothing was changed', '1 MiB']],
  [409, { code: 'apply_busy' }, ['Another apply is running']],
  [409, { code: 'not_managed' }, ['heptgon-ui setup']],
  [409, { code: 'file_unreadable', reason: 'missing' }, ['Nothing was changed', 'does not exist']],
  [422, { code: 'file_unparsable' }, ['Nothing was changed', 'by hand']],
  [422, { code: 'new_secret_reference', references: ['${file:/x}'] }, ['Nothing was changed', '${file:/x}']],
  [422, { code: 'invalid', check: { ...NOTHING, refused: 'node.site cannot change' } }, ['Nothing was changed', 'node.site cannot change']],
  [502, { code: 'daemon_unreachable' }, ['Nothing was changed', 'systemctl status heptgond']],
  [502, { code: 'daemon_refused' }, ['Nothing was changed']],
  [502, { code: 'daemon_invalid' }, ['Nothing was changed']],
  [500, { code: 'internal' }, ['not known whether']],
  [400, { code: 'bad_request' }, ['Nothing was changed']],
  [502, { code: 'what' }, ['not known whether', 'what']],
  [422, { code: 'reload_failed', reason: 'no queue', diagnostics: [], restored: true, reloaded: true, restart_needed: false }, ['Not applied', 'no queue', 'old file is back', 'runs the old config']],
  [422, { code: 'reload_failed', reason: 'boom', diagnostics: [], restored: true, reloaded: false, restart_needed: true }, ['did not confirm', 'may need a restart']],
  [500, { code: 'restore_failed', reason: 'boom', diagnostics: [], restored: false, reloaded: false, restart_needed: true }, ['could not be put back', 'may need a restart']],
  [409, { code: 'not_applied', restored: true, result: { result: 'applied' } }, ['Not applied', 'old file is back']],
  [409, { code: 'not_applied', restored: false, result: { result: 'applied' } }, ['Not applied', 'edited by hand']],
])('an apply answered %i %j is told as it is', async (code, body, words) => {
  await ready();
  answers['POST /api/config/apply'] = () => [code, body];
  await click('Apply 1 change');
  for (const word of words) expect(main()).toContain(word);
  expect(main()).not.toContain('Applied.');
  expect(area().value).toBe(EDITED);
});

test('no answer to an apply does not say that it was applied', async () => {
  await ready();
  answers['POST /api/config/apply'] = () => Promise.reject(new TypeError('failed'));
  await click('Apply 1 change');
  expect(main()).toContain('not known whether');
});

test.each<[object | Answer, string]>([
  [[403, { code: 'tls_required' }], 'TLS'],
  [[403, { code: 'not_active' }], 'Load the file again'],
  [file({ managed: false, writable: false, reason: 'not_managed' }), 'heptgon-ui setup'],
  [file({ text: null, sha256: null, writable: false, reason: 'not_utf8' }), 'UTF-8'],
  [file({ running: { state: 'differs', check: { ...NOTHING, added: ['sink:x'] } } }), 'does not run this file'],
  [file({ running: { state: 'unknown', check: null } }), 'could not be compared'],
])('the page says why it cannot be used: %j', async (answer, word) => {
  answers['GET /api/config/file'] = () => (Array.isArray(answer) ? (answer as Answer) : [200, answer]);
  await open();
  expect(main()).toContain(word);
});

test('a version opened as a draft keeps the unapplied one, and Indonesian is there', async () => {
  await open();
  await type(EDITED);
  await go('#overview');
  expect(useVersion('eve', 'old: version\n')).toBe(true);
  setLang('id');
  await go('#yaml');
  expect(area().value).toBe('old: version\n');
  expect($<HTMLTextAreaElement>('textarea[name=kept]')!.value).toContain('site: t');
  expect(button('Periksa')).toBeDefined();
  expect(posts('/api/config/apply')).toHaveLength(0);
});

const disk = (text: string, sha256: string) =>
  (answers['GET /api/config/file'] = () => [200, file({ text, sha256 })]);

test('a hand edit after an apply takes the applied message with it', async () => {
  await ready();
  disk(EDITED_RAW, SHA2);
  await click('Apply 1 change');
  expect(main()).toContain('Applied.');
  disk('hand: edit\n', SHA);
  await click('Load the file again');
  expect(area().value).toBe('hand: edit\n');
  expect(main()).not.toContain('Applied.');
});

test.each<[string, () => Promise<Answer> | Answer]>([
  ['no answer', () => Promise.reject(new TypeError('failed'))],
  ['internal', () => [500, { code: 'internal' }]],
  ['restore_failed', () => [500, { code: 'restore_failed', restored: false }]],
])('after %s the draft stays, also when the server puts the old file back later', async (_, answer) => {
  await ready();
  answers['POST /api/config/apply'] = answer;
  // The new file is written, the server is still at the reload.
  disk(EDITED_RAW, SHA2);
  await click('Apply 1 change');
  expect(area().value).toBe(EDITED);
  disk(TEXT, SHA);
  await click('Load the file again');
  expect(area().value).toBe(EDITED);
  expect(main()).not.toContain('changed since your draft');
});

test('the result of a check appears in a live region that was there before', async () => {
  await open();
  await type(EDITED);
  const live = $('[aria-live=polite]')!;
  expect(live).not.toBeNull();
  expect(live.textContent!.trim()).toBe('');
  await click('Check');
  expect($('[aria-live=polite]')).toBe(live);
  expect(live.textContent).toContain('The text is valid.');
});

test('the focus does not fall away with a button that disappears', async () => {
  vi.stubGlobal('confirm', () => true);
  await ready();
  apply()!.focus();
  await click('Apply 1 change');
  expect(document.activeElement?.getAttribute('role')).toBe('status');

  await type('x: 1\n');
  button('Discard my changes')!.focus();
  await click('Discard my changes');
  expect(document.activeElement).toBe(area());

  await type('x: 2\n');
  disk('hand: edit\n', SHA);
  await click('Load the file again');
  button('Open the new file')!.focus();
  await click('Open the new file');
  expect(document.activeElement).toBe(area());
  button('Remove this copy')!.focus();
  await click('Remove this copy');
  expect(document.activeElement).toBe(area());
});

test('discard goes back to the base, then takes the file as it is now', async () => {
  vi.stubGlobal('confirm', () => true);
  await ready();
  // The reload after the apply does not come, so the page still holds the file from before it.
  answers['GET /api/config/file'] = () => [403, { code: 'not_active' }];
  await click('Apply 1 change');
  await type('x: 1\n');
  await click('Discard my changes');
  expect(area().value).toBe(EDITED);
});
