import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import raw from '../../../../../schemas/config/heptgon.schema.json?raw';
import App from '../App.svelte';
import { events, status } from '../fixtures';
import { draftOf, drafts, isDirty } from '../lib/draft.svelte';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import { session } from '../lib/session.svelte';

type Answer = [status: number, body?: unknown];

const SHA = 'a'.repeat(64);
const TEXT = '\uFEFF# mine\r\nconnections: []\r\n';
const AFTER = '\uFEFF# mine\r\nconnections:\r\n  - id: new\r\n';
const sim = {
  id: 'sim-1',
  connector: 'sim',
  asset: 'a/b',
  interval_ms: '1_000',
  sim: { seed: '18446744073709551615' },
  points: [{ path: 'temp', address: 'sine', type: 'f64', scale: { factor: '5.0' } }],
};
const templated = { id: 'press', connector: 'modbus', asset: 'a', template: 'pump', params: { n: '1' } };
const sink = { id: 'uns', type: 'mqtt-json', url: 'mqtt://h', queue: { max_bytes: '1GiB' } };

let connections: { id: string; value: object; editable: boolean }[];
let answers: Record<string, () => Answer | Promise<Answer>>;
let requests: { method: string; path: string; body: any }[];
let app: object | undefined;
let role: string;

beforeEach(() => {
  requests = [];
  role = 'engineer';
  connections = [
    { id: 'sim-1', value: sim, editable: true },
    { id: 'press', value: templated, editable: true },
  ];
  answers = {
    'GET /api/session': () => [200, { user: 'eve', role }],
    'GET /api/status': () => [200, status('allFine')],
    'GET /api/events': () => [200, { ...events, events: [] }],
    'GET /api/config': () => [
      200,
      {
        sinks: [],
        connections: [
          { id: 'press', connector: 'modbus', asset: 'a', points: [{ path: 'from/template', topic: null }] },
        ],
      },
    ],
    'GET /api/config/file': () => [
      200,
      { text: TEXT, sha256: SHA, managed: true, writable: true, reason: null, running: { state: 'same', check: null } },
    ],
    'GET /api/config/schema': () => [200, JSON.parse(raw)],
    'POST /api/config/items': () => [
      200,
      { connections, sinks: [{ id: 'uns', value: sink, editable: true }], templates: ['pump'] },
    ],
    'POST /api/config/change': () => [200, { text: AFTER }],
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
  for (const name of Object.keys(drafts)) delete drafts[name];
  gateway.reset();
  setLang('en');
  vi.unstubAllGlobals();
});

const $ = <T extends Element>(selector: string) => document.querySelector<T>(selector);
const main = () => $('main')!.textContent!.replace(/\s+/g, ' ');
const sent = (path: string) => requests.filter((r) => r.method === 'POST' && r.path === path);
const changes = () => sent('/api/config/change').map((r) => r.body);
const button = (name: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === name)!;

async function settle() {
  for (let i = 0; i < 10; i++) await Promise.resolve();
  await new Promise((done) => setTimeout(done, 10));
  flushSync();
}
async function open(hash: string) {
  history.replaceState(null, '', `/${hash}`);
  app = mount(App, { target: document.body });
  await settle();
  await settle();
}
async function click(name: string) {
  button(name).click();
  await settle();
  await settle();
}
function control(name: string) {
  const label = [...document.querySelectorAll('label')].find((l) => l.textContent!.trim() === name)!;
  return document.getElementById(label.htmlFor) as HTMLInputElement;
}
async function type(name: string, value: string) {
  const el = control(name);
  el.value = value;
  el.dispatchEvent(new Event('change', { bubbles: true }));
  await settle();
}

test('saving without a change sends none and leaves the draft clean', async () => {
  await open('#edit/connection/sim-1');
  expect(control('interval_ms').value).toBe('1_000');
  expect(control('interval_ms').getAttribute('aria-invalid')).toBeNull();
  expect(control('seed').getAttribute('aria-invalid')).toBeNull();
  await click('Save to the draft');
  // Edited and put back: still the same.
  await type('asset', 'x');
  await type('asset', 'a/b');
  await type('interval_ms', '1000');
  await click('Save to the draft');
  expect(changes()).toEqual([]);
  expect(draftOf('eve').text).toBe(TEXT);
  expect(isDirty(draftOf('eve'))).toBe(false);
  expect(main()).toContain('Nothing was changed');
});

test('a draft typed by hand is the input, and the answer becomes the draft on Config', async () => {
  const typed = '\uFEFFconnections: []\r\n# by hand\r\n';
  Object.assign(draftOf('eve'), { text: typed, base: { text: TEXT, sha256: SHA } });
  await open('#edit/connection/sim-1');
  expect(sent('/api/config/items')[0]!.body).toEqual({ text: typed });
  await type('asset', 'c');
  await click('Save to the draft');
  expect(changes()).toEqual([
    { text: typed, change: { op: 'replace', kind: 'connection', id: 'sim-1', value: { ...sim, asset: 'c' } } },
  ]);
  expect(draftOf('eve').text).toBe(AFTER);
  expect(location.hash).toBe('#yaml');
  expect(sent('/api/config/check')).toEqual([]);
});

test('a new connection gets the block of its connector, and only that one', async () => {
  await open('#edit/connection');
  await click('Save to the draft');
  expect(changes()).toEqual([]);
  await type('id', 'n');
  await type('connector', 'modbus');
  await type('host', 'plc');
  await type('connector', 'sim');
  await type('seed', '7');
  await click('Save to the draft');
  expect(changes()[0].change).toEqual({
    op: 'add',
    kind: 'connection',
    value: { id: 'n', connector: 'sim', sim: { seed: 7 } },
  });
});

test('a change of connector drops the old block, and going back restores it', async () => {
  await open('#edit/connection/sim-1');
  await type('connector', 'modbus');
  await type('connector', 'sim');
  await click('Save to the draft');
  expect(changes()).toEqual([]);
  await type('connector', 'modbus');
  await click('Save to the draft');
  expect(changes()[0].change.value).not.toHaveProperty('sim');
});

test('points pass through and are read only', async () => {
  await open('#edit/connection/sim-1');
  expect(main()).toContain('temp');
  expect(main()).toContain('This form does not change points.');
});

test('a connection with a template shows the template points that run, read only', async () => {
  await open('#edit/connection/press');
  expect(control('template').value).toBe('pump');
  expect(main()).toContain('from/template');
  expect(main()).toContain('This form does not change points.');
});

for (const [code, reason] of [
  ['flow_style', 'written as [...]'],
  ['would_change_more', 'would change more than this entry'],
  ['unparsable', 'not readable YAML'],
] as const) {
  test(`${code} stays on the form with the reason and a way to Config`, async () => {
    answers['POST /api/config/change'] = () => [422, { code, message: 'x' }];
    await open('#edit/connection/sim-1');
    await type('asset', 'c');
    await click('Save to the draft');
    expect(location.hash).toBe('#edit/connection/sim-1');
    expect($('[role=alert]')!.textContent).toContain(reason);
    expect(document.activeElement).toBe($('[role=alert]'));
    expect($('a[href="#yaml"].b')).not.toBeNull();
    expect(control('asset').value).toBe('c');
    expect(draftOf('eve').text).toBe(TEXT);
  });
}

test('every other error of a change stays on the form with its own words', async () => {
  await open('#edit/connection/sim-1');
  await type('asset', 'c');
  for (const [code, words] of [
    ['duplicate_id', 'more than one entry would have this id'],
    ['no_item', 'no entry with this id'],
    ['too_large', 'larger than 1 MiB'],
    ['busy', 'busy'],
    ['not_active', 'no recent input'],
    ['forbidden', 'role'],
    ['tls_required', 'TLS'],
    ['bad_origin', 'address of this page'],
    ['bad_request', 'did not accept'],
    ['internal', 'internal'],
  ] as const) {
    answers['POST /api/config/change'] = () => [400, { code }];
    await click('Save to the draft');
    expect($('[role=alert]')!.textContent, code).toContain(words);
    expect(location.hash).toBe('#edit/connection/sim-1');
  }
  expect(draftOf('eve').text).toBe(TEXT);
});

test('an unreadable draft, a locked entry and a missing one say so', async () => {
  answers['POST /api/config/items'] = () => [422, { code: 'unparsable', message: 'bad', line: 3 }];
  await open('#edit/connection/sim-1');
  expect(main()).toContain('not readable YAML');
  expect(main()).toContain('Line 3');
  expect($('a[href="#yaml"].b')).not.toBeNull();
  await unmount(app!);
  document.body.innerHTML = '';
  app = undefined;

  answers['POST /api/config/items'] = () => [
    200,
    { connections: [{ id: 'sim-1', value: sim, editable: false }], sinks: [], templates: [] },
  ];
  await open('#edit/connection/sim-1');
  expect(main()).toContain('cannot be changed by a form');
  expect(button('Save to the draft')).toBeUndefined();
  history.replaceState(null, '', '/#edit/sink/nope');
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await settle();
  await settle();
  expect(main()).toContain('The draft has no entry with the id nope.');
});

test('remove asks first, says that retained messages stay, and leads to Config', async () => {
  const asked: string[] = [];
  let yes = false;
  vi.stubGlobal('confirm', (text: string) => (asked.push(text), yes));
  await open('#edit/sink/uns');
  await click('Remove');
  expect(asked[0]).toContain('Retained messages stay on the broker');
  expect(changes()).toEqual([]);
  yes = true;
  await click('Remove');
  expect(changes()[0].change).toEqual({ op: 'remove', kind: 'sink', id: 'uns' });
  expect(location.hash).toBe('#yaml');
  expect(draftOf('eve').text).toBe(AFTER);
});

test('a draft that changed while the answer was on its way is not overwritten', async () => {
  let finish!: () => void;
  answers['POST /api/config/change'] = () => new Promise((done) => (finish = () => done([200, { text: AFTER }])));
  await open('#edit/connection/sim-1');
  await type('asset', 'c');
  await click('Save to the draft');
  draftOf('eve').text = 'typed: meanwhile\n';
  finish();
  await settle();
  expect(draftOf('eve').text).toBe('typed: meanwhile\n');
  expect(main()).toContain('The draft changed');
});

test('a viewer sees why, nothing is asked, and there is no link', async () => {
  role = 'viewer';
  await open('#edit/connection');
  expect(main()).toContain('Only an Engineer');
  expect(requests.some((r) => r.path.startsWith('/api/config/'))).toBe(false);
  history.replaceState(null, '', '/#connections');
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await settle();
  expect($('a[href^="#edit/"]')).toBeNull();
});

test('without TLS the form says why', async () => {
  answers['GET /api/config/file'] = () => [403, { code: 'tls_required' }];
  await open('#edit/connection');
  expect(main()).toContain('only over TLS');
  expect($('form')).toBeNull();
});

test('an Engineer finds the forms from the lists', async () => {
  await open('#connections');
  expect($('a[href="#edit/connection"]')).not.toBeNull();
  history.replaceState(null, '', '/#outputs');
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await settle();
  expect($('a[href="#edit/sink"]')).not.toBeNull();
  expect($('a[href^="#edit/sink/"]')).not.toBeNull();
  history.replaceState(null, '', `/#connection/${status('allFine').connections[0]!.id}`);
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await settle();
  expect($('a[href^="#edit/connection/"]')).not.toBeNull();
});

async function go(hash: string) {
  history.pushState(null, '', `/${hash}`);
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await settle();
}
const unload = () => {
  const event = new Event('beforeunload', { cancelable: true });
  window.dispatchEvent(event);
  return event.defaultPrevented;
};

test('leaving a changed form asks first, an unchanged one does not', async () => {
  const asked: string[] = [];
  let yes = false;
  vi.stubGlobal('confirm', (text: string) => (asked.push(text), yes));
  await open('#edit/connection/sim-1');
  expect(unload()).toBe(false);
  await go('#connections');
  expect(asked).toEqual([]);
  await go('#edit/connection/sim-1');
  await settle();
  await type('asset', 'c');
  expect(unload()).toBe(true);
  await go('#overview');
  await click('Sign out');
  expect(asked).toEqual([
    'Leave the form? What you typed in it is not saved.',
    'Leave the form? What you typed in it is not saved.',
  ]);
  expect(location.hash).toBe('#edit/connection/sim-1');
  expect(control('asset').value).toBe('c');
  expect(sent('/api/logout')).toEqual([]);
  yes = true;
  await go('#overview');
  expect(location.hash).toBe('#overview');
  expect(unload()).toBe(false);
});

test('text that is typed and not yet committed counts as a change', async () => {
  await open('#edit/connection/sim-1');
  control('asset').dispatchEvent(new Event('input', { bubbles: true }));
  expect(unload()).toBe(true);
});

test('who leaves while a save is on its way keeps the old draft', async () => {
  vi.stubGlobal('confirm', () => true);
  let finish!: () => void;
  answers['POST /api/config/change'] = () => new Promise((done) => (finish = () => done([200, { text: AFTER }])));
  await open('#edit/connection/sim-1');
  await type('asset', 'c');
  await click('Save to the draft');
  await go('#overview');
  finish();
  await settle();
  expect(draftOf('eve').text).toBe(TEXT);
  expect(location.hash).toBe('#overview');
});

test('after a draft that moved, the form can be opened again', async () => {
  vi.stubGlobal('confirm', () => true);
  await open('#edit/connection/sim-1');
  await type('asset', 'c');
  draftOf('eve').text = 'typed: meanwhile\n';
  await click('Save to the draft');
  expect(changes()).toEqual([]);
  await click('Open the form again');
  expect(sent('/api/config/items').at(-1)!.body).toEqual({ text: 'typed: meanwhile\n' });
  expect(control('asset').value).toBe('a/b');
});

test('a file that cannot be read says why', async () => {
  answers['GET /api/config/file'] = () => [
    200,
    { text: null, sha256: null, managed: true, writable: false, reason: 'io', running: { state: 'unknown', check: null } },
  ];
  await open('#edit/connection');
  expect(main()).toContain('The web service cannot read the config file.');
});

test('running template points are shown only for the template as loaded', async () => {
  await open('#edit/connection/press');
  await type('template', '');
  await type('template', 'pump');
  expect(main()).toContain('from/template');
  answers['POST /api/config/items'] = () => [
    200,
    { connections, sinks: [], templates: ['pump', 'other'] },
  ];
  await go('#overview');
  await go('#edit/connection/press');
  await settle();
  await type('template', 'other');
  expect(main()).not.toContain('from/template');
});

test('a block that was emptied does not come back', async () => {
  await open('#edit/connection/sim-1');
  await type('connector', 'modbus');
  await type('connector', 'sim');
  await type('seed', '');
  await type('connector', 'modbus');
  await type('connector', 'sim');
  await click('Save to the draft');
  expect(changes()[0].change.value).not.toHaveProperty('sim');
});

test('a number retyped in a text field is not written anew', async () => {
  connections = [{ id: 'sim-1', value: { ...sim, asset: 5 }, editable: true }];
  await open('#edit/connection/sim-1');
  await type('asset', 'x');
  await type('asset', '5');
  await click('Save to the draft');
  expect(changes()).toEqual([]);
});
