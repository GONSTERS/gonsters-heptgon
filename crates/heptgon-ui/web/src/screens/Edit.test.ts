import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import raw from '../../../../../schemas/config/heptgon.schema.json?raw';
import App from '../App.svelte';
import { checkUser } from '../lib/api';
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
  // The tests write into columns that are otherwise hidden until a point has them.
  localStorage.setItem(
    'heptgon.point-columns',
    JSON.stringify(Object.fromEntries(['dataset', 'unit', 'scale', 'deadband', 'bit', 'interval_ms', 'description'].map((k) => [k, true]))),
  );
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
  localStorage.clear();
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

test('a connection with a template shows the template points that run, read only', async () => {
  await open('#edit/connection/press');
  expect(control('template').value).toBe('pump');
  expect(main()).toContain('from/template');
  expect(main()).toContain('does not change the points');
  expect($('[data-cell]')).toBeNull();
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

const cell = (row: number, column: string) =>
  $<HTMLInputElement>(`input[aria-label="${column} of row ${row}"]`)!;
async function set(el: HTMLInputElement | HTMLTextAreaElement, value: string, kind = 'change') {
  el.value = value;
  el.dispatchEvent(new Event('input', { bubbles: true }));
  if (kind === 'change') el.dispatchEvent(new Event('change', { bubbles: true }));
  await settle();
}
const many = (n: number) =>
  Array.from({ length: n }, (_, i) => ({ path: `p${i + 1}`, address: 'a', type: 'f64', scale: { factor: '5.0' } }));
const load = (points: object[]) => {
  connections = [{ id: 'sim-1', value: { ...sim, points }, editable: true }];
};
const saved = async () => {
  await click('Save to the draft');
  return changes()[0].change.value.points;
};

test('an edit that is put back leaves the points as loaded', async () => {
  await open('#edit/connection/sim-1');
  await set(cell(1, 'unit'), 'C');
  await set(cell(1, 'unit'), '');
  await set(cell(1, 'scale.factor'), '6');
  await set(cell(1, 'scale.factor'), '5');
  await click('Save to the draft');
  expect(changes()).toEqual([]);
});

test('cells write numbers, nested fields and omit what is empty', async () => {
  load([{ type: 'f64', path: 'a', address: 'x', scale: { factor: '5.0' }, unit: 'C' }]);
  await open('#edit/connection/sim-1');
  await set(cell(1, 'unit'), '');
  await set(cell(1, 'scale.offset'), '2');
  await set(cell(1, 'deadband.abs'), '0.5');
  await set(cell(1, 'interval_ms'), '100');
  const points = await saved();
  expect(points).toEqual([
    { type: 'f64', path: 'a', address: 'x', scale: { factor: '5.0', offset: 2 }, deadband: { abs: 0.5 }, interval_ms: 100 },
  ]);
  expect(Object.keys(points[0]).slice(0, 4)).toEqual(['type', 'path', 'address', 'scale']);
});

test('add, duplicate and delete; a copy gets its own path and the others stay as they are', async () => {
  const points = [
    { path: 'a', address: '1', type: 'f64', scale: { factor: 5 } },
    { path: 'a_copy', address: '2', type: 'f64', scale: { factor: '5.0' } },
  ];
  load(points);
  await open('#edit/connection/sim-1');
  await click('Duplicate row 1');
  expect(cell(2, 'path').value).toBe('a_copy2');
  expect(document.activeElement).toBe(cell(2, 'path'));
  await click('Delete row 1');
  await click('Add a point');
  expect(document.activeElement).toBe(cell(3, 'path'));
  expect(await saved()).toEqual([
    { ...points[0], path: 'a_copy2' },
    points[1],
    { path: '', address: '', type: '' },
  ]);
});

test('no points left removes the key', async () => {
  await open('#edit/connection/sim-1');
  await click('Delete row 1');
  await click('Save to the draft');
  expect(changes()[0].change.value).not.toHaveProperty('points');
});

test('arrows and Enter move between cells, Tab and text editing are left alone', async () => {
  load(many(3));
  await open('#edit/connection/sim-1');
  const press = (key: string, more: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...more });
    document.activeElement!.dispatchEvent(event);
    return event.defaultPrevented;
  };
  const at = (row: number, column: string) => expect(document.activeElement).toBe(cell(row, column));
  cell(1, 'path').focus();
  press('ArrowDown');
  at(2, 'path');
  press('Enter');
  at(3, 'path');
  // The last row: nothing to go to, and the form is not sent.
  expect(press('Enter')).toBe(true);
  press('Enter', { shiftKey: true });
  at(2, 'path');
  press('ArrowUp');
  at(1, 'path');
  expect(press('Tab')).toBe(false);
  cell(1, 'path').setSelectionRange(1, 1);
  expect(press('ArrowRight', { shiftKey: true })).toBe(false);
  expect(press('ArrowLeft')).toBe(false);
  expect(press('ArrowRight')).toBe(false);
  cell(1, 'path').setSelectionRange(2, 2);
  press('ArrowRight');
  at(1, 'address');
  cell(1, 'address').setSelectionRange(0, 0);
  press('ArrowLeft');
  at(1, 'path');
  expect(changes()).toEqual([]);
});

test('20,000 points keep all after an edit on page 50, and a filter finds by path', async () => {
  load(many(20_000));
  await open('#edit/connection/sim-1');
  expect(document.querySelectorAll('input[data-cell$=",0"]')).toHaveLength(200);
  await set($<HTMLInputElement>('#points-page')!, '50');
  expect(cell(9801, 'path').value).toBe('p9801');
  await set(cell(9801, 'unit'), 'bar');
  await set($<HTMLInputElement>('#points-filter')!, 'P1999', 'input');
  expect(document.querySelectorAll('input[data-cell$=",0"]')).toHaveLength(11);
  // Renamed away from the filter: the row stays until the filter changes.
  await set(cell(1999, 'path'), 'other');
  expect(cell(1999, 'path').value).toBe('other');
  const points = await saved();
  expect(points).toHaveLength(20_000);
  expect(points[9800]).toEqual({ ...many(20_000)[9800], unit: 'bar' });
  expect(points[1998].path).toBe('other');
  expect(points[19_999]).toEqual(many(20_000)[19_999]);
}, 60_000);

test('the filter does not mark the form as changed, text that was not added does', async () => {
  await open('#edit/connection/sim-1');
  const asked = vi.fn(() => false);
  vi.stubGlobal('confirm', asked);
  await set($<HTMLInputElement>('#points-filter')!, 'x', 'input');
  location.hash = '#overview';
  await settle();
  expect(asked).not.toHaveBeenCalled();
  app && (await unmount(app));
  document.body.innerHTML = '';
  await open('#edit/connection/sim-1');
  await set($<HTMLTextAreaElement>('#points-paste')!, 'path', 'input');
  location.hash = '#overview';
  await settle();
  expect(asked).toHaveBeenCalledOnce();
});

test('under a filter, delete goes to the next match and a copy clears the filter', async () => {
  load(['aa', 'b', 'ab'].map((path) => ({ path, address: '1', type: 'bool' })));
  await open('#edit/connection/sim-1');
  const filter = () => $<HTMLInputElement>('#points-filter')!;
  await set(filter(), 'a', 'input');
  await click('Delete row 1');
  expect(document.activeElement!.textContent).toContain('row 2');
  await click('Duplicate row 2');
  expect(filter().value).toBe('');
  expect(document.activeElement).toBe(cell(3, 'path'));
});

test('buttons that are off keep the focus', async () => {
  load(many(201));
  let done!: (a: Answer) => void;
  answers['POST /api/config/csv'] = () => new Promise<Answer>((r) => (done = r));
  await open('#edit/connection/sim-1');
  const off = async (name: string) => {
    button(name).focus();
    await click(name);
    expect(button(name).getAttribute('aria-disabled')).toBe('true');
    expect(button(name).disabled).toBe(false);
    expect(document.activeElement).toBe(button(name));
  };
  await off('Next page');
  await set($<HTMLTextAreaElement>('#points-paste')!, 'path,address,type\n');
  await off('Add to the points');
  await click('Add to the points');
  expect(sent('/api/config/csv')).toHaveLength(1);
  done([200, { points: [] }]);
});

test('append warns about paths that are there already', async () => {
  const point = (path: string) => ({ path, address: 'c', type: 'bool' });
  answers['POST /api/config/csv'] = () => [200, { points: [point('temp'), point('n'), point('n')] }];
  await open('#edit/connection/sim-1');
  await set($<HTMLTextAreaElement>('#points-paste')!, 'path,address,type\n');
  await click('Add to the points');
  expect(main()).toContain('2 of them have a path that another point has');
});

test('pasted cells go as CSV and are appended or replace the points', async () => {
  const added = [{ path: 'b', address: 'c', type: 'bool' }];
  answers['POST /api/config/csv'] = () => [200, { points: added }];
  await open('#edit/connection/sim-1');
  await set($<HTMLTextAreaElement>('#points-paste')!, 'path\taddress\ttype\nb\tc\tbool\n');
  await click('Add to the points');
  expect(sent('/api/config/csv')[0]!.body).toEqual({ csv: 'path,address,type\nb,c,bool\n' });
  expect($<HTMLTextAreaElement>('#points-paste')!.value).toBe('');
  expect(cell(2, 'path').value).toBe('b');
  await set($<HTMLTextAreaElement>('#points-paste')!, 'path,address,type\nb,c,bool\n');
  vi.stubGlobal('confirm', () => false);
  await click('Replace the points');
  expect(sent('/api/config/csv')).toHaveLength(1);
  vi.stubGlobal('confirm', () => true);
  await click('Replace the points');
  expect(await saved()).toEqual(added);
});

test('a CSV error names the line and changes nothing', async () => {
  answers['POST /api/config/csv'] = () => [422, { code: 'csv', message: "line 2: 'type' is empty", line: 2 }];
  await open('#edit/connection/sim-1');
  await set($<HTMLTextAreaElement>('#points-paste')!, 'path\taddress\ttype\nb\tc\t\n');
  await click('Add to the points');
  expect($('[role=alert]')!.textContent).toContain("line 2: 'type' is empty");
  expect(document.activeElement).toBe($('[role=alert]'));
  await click('Save to the draft');
  expect(changes()).toEqual([]);
});

test('a chosen file fills the box; a file that is not UTF-8 is refused', async () => {
  await open('#edit/connection/sim-1');
  const choose = async (bytes: Uint8Array<ArrayBuffer>) => {
    const input = $<HTMLInputElement>('#points-file')!;
    Object.defineProperty(input, 'files', { configurable: true, value: [new File([bytes], 'p.csv')] });
    input.dispatchEvent(new Event('change', { bubbles: true }));
    await settle();
    await settle();
  };
  await choose(new TextEncoder().encode('path,address,type\n'));
  expect($<HTMLTextAreaElement>('#points-paste')!.value).toBe('path,address,type\n');
  await choose(new Uint8Array([0xb0, 0x43]));
  expect($('[role=alert]')!.textContent).toContain('UTF-8');
});

test('pasted points that were not added stop a save, while the table is there', async () => {
  vi.stubGlobal('confirm', () => true);
  await open('#edit/connection/sim-1');
  await set($<HTMLTextAreaElement>('#points-paste')!, 'path,address,type\n', 'input');
  await click('Save to the draft');
  expect($('[role=alert]')!.textContent).toContain('Add the pasted points or clear the box');
  await type('asset', 'c');
  await click('Save to the draft');
  expect(changes()).toEqual([]);
  // The box is gone with a template: it does not hold the form back.
  await type('template', 'pump');
  await click('Save to the draft');
  expect(changes()).toHaveLength(1);
});

test('a template that the file writes as ~ keeps the points table', async () => {
  connections[0]!.value = { ...sim, template: null };
  await open('#edit/connection/sim-1');
  expect($('#points-paste')).not.toBeNull();
  expect(main()).not.toContain('does not change the points');
});

test('a map name that is typed and not added counts as a change', async () => {
  const asked = vi.fn(() => false);
  vi.stubGlobal('confirm', asked);
  await open('#edit/connection/press');
  const name = control('New name');
  name.value = 'm';
  name.dispatchEvent(new Event('input', { bubbles: true }));
  name.dispatchEvent(new Event('change', { bubbles: true }));
  await settle();
  location.hash = '#overview';
  await settle();
  expect(asked).toHaveBeenCalledOnce();
});

const nodes = (n: number) =>
  Array.from({ length: n }, (_, i) => ({ address: `ns=2;s=N${i}`, name: `Node ${i}`, data_type: null }));
const opc = { id: 'ua', connector: 'opcua', asset: 'a', points: [{ path: 'Node_1', address: 'x', type: 'f64' }] };
const openOpc = async () => {
  connections = [{ id: 'ua', value: opc, editable: true }];
  await open('#edit/connection/ua');
};
const read = (results: object[]) => () => [200, { connection: 'sim-1', results }] as Answer;
const later = (path: string) => {
  let done!: (a: Answer) => void;
  answers[path] = () => new Promise<Answer>((r) => (done = r));
  return (a: Answer) => done(a);
};

test('Read values sends the draft with the form applied, and saves nothing', async () => {
  answers['POST /api/config/test-read'] = read([
    { point: 'temp', quality: 'good', reason: null, value: 1.5 },
    { point: 'p', quality: 'bad', reason: 'timeout', value: null },
    { point: 'big', quality: 'uncertain', reason: null, value: 18446744073709551615 },
  ]);
  await open('#edit/connection/sim-1');
  expect(main()).toContain('second session');
  await click('Read values');
  expect(sent('/api/config/test-read')[0]!.body).toEqual({ text: TEXT, connection: 'sim-1' });
  expect(changes()).toEqual([]);
  await type('asset', 'c');
  expect(main()).not.toContain('Test read at');
  await click('Read values');
  expect(changes()[0].change.value.asset).toBe('c');
  expect(sent('/api/config/test-read')[1]!.body).toEqual({ text: AFTER, connection: 'sim-1' });
  expect(draftOf('eve').text).toBe(TEXT);
  expect(main()).toContain('Test read at');
  expect(main()).toContain('temp1.5Good');
  expect(main()).toContain('Badthe device did not answer in time');
  expect(main()).toContain('≈');
  expect(main()).not.toContain('sign-in');
});

test('a read that runs says so; its result is dropped when the form changes or is left', async () => {
  vi.stubGlobal('confirm', () => true);
  const done = later('POST /api/config/test-read');
  await open('#edit/connection/sim-1');
  await click('Read values');
  expect(main()).toContain('Reading values');
  expect(button('Read values').getAttribute('aria-disabled')).toBe('true');
  await click('Read values');
  expect(sent('/api/config/test-read')).toHaveLength(1);
  await type('asset', 'c');
  expect(main()).not.toContain('Reading values');
  done([200, { connection: 'sim-1', results: [] }]);
  await settle();
  expect(main()).not.toContain('Test read at');
  await click('Read values');
  await go('#overview');
  done([200, { connection: 'sim-1', results: [] }]);
  await settle();
  expect(main()).not.toContain('Test read at');
});

test('what a test refuses is said in words', async () => {
  await open('#edit/connection/sim-1');
  for (const [status, body, words] of [
    [422, { code: 'new_secret_reference', references: ['x'] }, 'Use "Set a new password"'],
    [422, { code: 'reload_invalid', diagnostics: [{ path: 'p.address', message: 'bad address' }] }, 'p.address: bad address'],
    [422, { code: 'invalid', check: { diagnostics: [{ path: 'id', message: 'duplicate' }] } }, 'id: duplicate'],
    [429, { code: 'rate_limited' }, 'Another test'],
    [501, { code: 'not_supported' }, 'cannot do this'],
    [502, { code: 'source_error', error: 'connect failed' }, 'connect failed'],
    [502, { code: 'daemon_unreachable' }, 'heptgond is not answering'],
    [502, { code: 'daemon_refused' }, 'refused the request'],
    [403, { code: 'not_active' }, 'no recent input'],
    [409, { code: 'file_unparsable' }, 'not readable YAML'],
    [500, { code: 'internal' }, 'The request failed (internal)'],
  ] as const) {
    answers['POST /api/config/test-read'] = () => [status, body];
    await click('Read values');
    expect($('[role=alert]')!.textContent, body.code).toContain(words);
  }
  answers['POST /api/config/test-read'] = read([]);
  await click('Read values');
  expect(main()).toContain('gave no values');
  expect($('[role=alert]')).toBeNull();
});

test('an mqtt test says that it proves sign-in only; browse is for OPC UA', async () => {
  connections = [{ id: 'm', value: { id: 'm', connector: 'mqtt', asset: 'a' }, editable: true }];
  await open('#edit/connection/m');
  expect(main()).toContain('proves only the sign-in');
  expect(main()).toContain('Only OPC UA, EtherNet/IP and ADS connections can be browsed');
  expect(button('Browse')).toBeUndefined();
});

test('10,000 nodes stay usable, and ticked ones become points with valid unique paths', async () => {
  const found = nodes(10_000);
  found[1] = { address: 'ns=2;s=a', name: 'Node_1', data_type: null };
  found[2] = { address: 'ns=2;s=b', name: ' Suhu (°C)/é '.repeat(9), data_type: 'i16' as never };
  found[3] = { address: 'ns=2;s=c', name: '__', data_type: null };
  answers['POST /api/config/browse'] = () => [200, { connection: 'ua', nodes: found }];
  await openOpc();
  expect(main()).toContain('may be incomplete');
  await click('Browse');
  const boxes = () => [...document.querySelectorAll<HTMLInputElement>('input[type=checkbox]')];
  expect(boxes()).toHaveLength(200);
  boxes()[1]!.click();
  boxes()[2]!.click();
  boxes()[3]!.click();
  await set($<HTMLInputElement>('#browse-filter')!, 'n9999', 'input');
  expect(boxes()).toHaveLength(1);
  boxes()[0]!.click();
  await settle();
  await click('Add 4 ticked to the points');
  expect(main()).toContain('Points added: 4');
  expect(boxes()).toHaveLength(1);
  const points = await saved();
  expect(points).toHaveLength(5);
  expect(points[1]).toEqual({ path: 'Node_1_2', address: 'ns=2;s=a', type: 'float64' });
  expect(points[2].type).toBe('i16');
  expect(points[2].path).toMatch(/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/);
  expect(points[3].path).toBe('node');
  expect(points[4]).toEqual({ path: 'Node_9999', address: 'ns=2;s=N9999', type: 'float64' });
}, 60_000);

test('a browse that runs is dropped on a change of settings, and an empty one says so', async () => {
  const done = later('POST /api/config/browse');
  await openOpc();
  await click('Browse');
  expect(main()).toContain('can take up to a minute');
  await type('asset', 'c');
  done([200, { connection: 'ua', nodes: nodes(1) }]);
  await settle();
  expect($('#browse-filter')).toBeNull();
  answers['POST /api/config/browse'] = () => [200, { connection: 'ua', nodes: [] }];
  await click('Browse');
  expect(main()).toContain('Browse found no nodes');
});

test('a password set on a sink goes to the draft only as its reference', async () => {
  answers['GET /api/secrets'] = () => [200, { dir: '/s', names: [] }];
  answers['PUT /api/secrets/broker'] = () => [204];
  await open('#edit/sink/uns');
  await click('Set a new password for password');
  const value = $<HTMLInputElement>('input[type=password]')!;
  await set($<HTMLInputElement>('input[data-secret-name]')!, 'broker');
  await set(value, 'hunter2-very-secret');
  await click('Save password');
  expect(value.isConnected).toBe(false);
  await click('Save to the draft');
  expect(changes()[0].change.value.password).toBe('${file:/s/broker}');
  const kept = [JSON.stringify(changes()), JSON.stringify(drafts), location.href, document.body.innerHTML];
  expect(kept.join()).not.toContain('hunter2');
});

test('a sink keeps allow_password_without_tls through a save, and the form can set it', async () => {
  const uns = (value: object) => {
    answers['POST /api/config/items'] = () => [
      200,
      { connections, sinks: [{ id: 'uns', value, editable: true }], templates: [] },
    ];
  };
  // Set in the file: an edit of another field sends it back unchanged.
  uns({ ...sink, allow_password_without_tls: true });
  await open('#edit/sink/uns');
  expect(control('allow_password_without_tls').value).toBe('true');
  await type('url', 'mqtt://other');
  await click('Save to the draft');
  expect(changes()[0].change.value).toMatchObject({ url: 'mqtt://other', allow_password_without_tls: true });
  await unmount(app!);
  document.body.innerHTML = '';
  for (const name of Object.keys(drafts)) delete drafts[name];
  requests = [];
  // Not set in the file: chosen in the form.
  uns(sink);
  await open('#edit/sink/uns');
  expect(control('allow_password_without_tls').value).toBe('');
  await type('allow_password_without_tls', 'true');
  await click('Save to the draft');
  expect(changes()[0].change.value.allow_password_without_tls).toBe(true);
});

test('a password that was typed and not saved is refused by Save, and leaving asks', async () => {
  answers['GET /api/secrets'] = () => [200, { dir: '/s', names: [] }];
  vi.stubGlobal('confirm', vi.fn(() => false));
  await open('#edit/sink/uns');
  await click('Set a new password for password');
  await set($<HTMLInputElement>('input[type=password]')!, 'hunter2-very-secret');
  await click('Save to the draft');
  expect($('main > form [role=alert]')!.textContent).toContain('Save the password you typed');
  expect(changes()).toEqual([]);
  expect(unload()).toBe(true);
  await go('#overview');
  expect(confirm).toHaveBeenCalledOnce();
  expect(location.hash).toBe('#edit/sink/uns');
  expect(document.body.innerHTML).not.toContain('hunter2');
  await set($<HTMLInputElement>('input[type=password]')!, '');
  expect(unload()).toBe(false);
});

const fresh = { id: 'ua', connector: 'opcua', asset: 'a' };

test.each([undefined, []])('a browse of a connection with points %j sends a placeholder point, and keeps none', async (points) => {
  connections = [{ id: 'ua', value: points ? { ...fresh, points } : fresh, editable: true }];
  answers['POST /api/config/browse'] = () => [200, { connection: 'ua', nodes: nodes(1) }];
  await open('#edit/connection/ua');
  await click('Browse');
  expect(changes()[0].change.value.points).toEqual([{ path: 'browse-placeholder', address: 'i=2258', type: 'float64' }]);
  expect(sent('/api/config/browse')[0]!.body).toEqual({ text: AFTER, connection: 'ua' });
  expect(main()).not.toContain('browse-placeholder');
  expect(unload()).toBe(false);
  await click('Read values');
  expect(changes()).toHaveLength(1);
  document.querySelector<HTMLInputElement>('input[type=checkbox]')!.click();
  await settle();
  await click('Add 1 ticked to the points');
  await click('Save to the draft');
  expect(changes().at(-1).change.value.points).toEqual([{ path: 'Node_0', address: 'ns=2;s=N0', type: 'float64' }]);
});

test.each(['eip', 'ads'])('an %s connection can be browsed', async (connector) => {
  connections = [{ id: 'p', value: { id: 'p', connector, asset: 'a' }, editable: true }];
  answers['POST /api/config/browse'] = () => [200, { connection: 'p', nodes: nodes(1) }];
  await open('#edit/connection/p');
  await click('Browse');
  expect(changes()[0].change.value.points).toEqual([{ path: 'browse-placeholder', address: 'x', type: 'float64' }]);
});

test('a node whose address is in the points cannot be ticked again', async () => {
  answers['POST /api/config/browse'] = () => [200, { connection: 'ua', nodes: nodes(2) }];
  await openOpc();
  await click('Browse');
  const boxes = () => [...document.querySelectorAll<HTMLInputElement>('input[type=checkbox]')];
  expect($('.nodes [role=status]')!.textContent).toContain('2');
  boxes()[0]!.click();
  await settle();
  await click('Add 1 ticked to the points');
  expect(boxes().map((b) => [b.disabled, b.checked])).toEqual([[true, false], [false, false]]);
  expect(main()).toContain('already in the points');
});

test('a map name that was typed and not added stops Save', async () => {
  connections[1] = { id: 'press', value: templated, editable: true };
  await open('#edit/connection/press');
  const box = control('New name');
  box.value = 'm';
  box.dispatchEvent(new Event('input', { bubbles: true }));
  await click('Save to the draft');
  expect(changes()).toEqual([]);
  expect(main()).toContain('Add the new name or clear its box first.');
});

test('a multi-line cell of a point keeps its line breaks', async () => {
  connections[0] = {
    id: 'sim-1',
    value: { ...sim, points: [{ path: 'temp', address: 'sine', type: 'f64', description: 'a\nb' }] },
    editable: true,
  };
  await open('#edit/connection/sim-1');
  const cell = $<HTMLTextAreaElement>('textarea[aria-label="description of row 1"]')!;
  expect(cell.value).toBe('a\nb');
});

/** As the server ends it: the next request says so. */
const endSession = async () => {
  answers['GET /api/session'] = () => [401, { code: 'signed_out' }];
  // Not by focus: the page asks at most once a second.
  await checkUser().catch(() => {});
  await settle();
  expect(session.user).toBeNull();
};
const signIn = async (user: string) => {
  session.user = { user, role: 'engineer' };
  session.ended = false;
  await settle();
  await settle();
};

test('a form gets its input back after the server ended the session, for the same user', async () => {
  await open('#edit/connection/sim-1');
  await type('asset', 'x/y');
  // Typed, and the control not left.
  const interval = control('interval_ms');
  interval.focus();
  interval.value = '250';
  interval.dispatchEvent(new Event('input', { bubbles: true }));
  await endSession();
  await signIn('eve');
  expect(control('asset').value).toBe('x/y');
  expect(control('interval_ms').value).toBe('250');
  expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toContain('x/y');
});

test('another user does not get the input of a form', async () => {
  await open('#edit/connection/sim-1');
  await type('asset', 'x/y');
  await endSession();
  await signIn('mallory');
  expect(control('asset').value).toBe('a/b');
});

test('input of a form is dropped when the entry is another by now', async () => {
  await open('#edit/connection/sim-1');
  await type('asset', 'x/y');
  await endSession();
  connections[0] = { id: 'sim-1', value: { ...sim, asset: 'other' }, editable: true };
  await signIn('eve');
  expect(control('asset').value).toBe('other');
});

test('Back or a link that is refused puts the history back where the form is', async () => {
  await open('#edit/connection/sim-1');
  await type('asset', 'x');
  const go = vi.spyOn(history, 'go').mockImplementation(() => {});
  vi.stubGlobal('confirm', () => false);
  const arrive = async (state: unknown, hash: string) => {
    history.replaceState(state, '', `/${hash}`);
    window.dispatchEvent(new HashChangeEvent('hashchange'));
    await settle();
  };
  // Back to the entry before the form, then a link, which makes a new entry.
  await arrive({ at: -1 }, '#connections');
  expect(go).toHaveBeenLastCalledWith(1);
  await arrive(null, '#outputs');
  expect(go).toHaveBeenLastCalledWith(-1);
  go.mockRestore();
});

test('held input is gone once another user opens a form', async () => {
  await open('#edit/connection/sim-1');
  await type('asset', 'x/y');
  await endSession();
  await signIn('mallory');
  await endSession();
  await signIn('eve');
  expect(control('asset').value).toBe('a/b');
});

test('held input is gone on sign-out', async () => {
  answers['POST /api/logout'] = () => [204];
  await open('#edit/connection/sim-1');
  await type('asset', 'x/y');
  await endSession();
  await go('#overview');
  await signIn('eve');
  await click('Sign out');
  await signIn('eve');
  await go('#edit/connection/sim-1');
  await settle();
  expect(control('asset').value).toBe('a/b');
});

test('Back between two equal addresses keeps the history position', async () => {
  const arrive = async (state: unknown, hash: string, event = new HashChangeEvent('hashchange') as Event) => {
    history.replaceState(state, '', `/${hash}`);
    window.dispatchEvent(event);
    await settle();
  };
  await open('#overview');
  // A typed address that names no screen, then Back: the same address, so no hashchange.
  await arrive(null, '#junk');
  await arrive({ at: 0 }, '#overview', new PopStateEvent('popstate'));
  await arrive(null, '#edit/connection/sim-1');
  await settle();
  await type('asset', 'x');
  const back = vi.spyOn(history, 'go').mockImplementation(() => {});
  vi.stubGlobal('confirm', () => false);
  await arrive({ at: 0 }, '#overview');
  expect(back).toHaveBeenLastCalledWith(1);
  back.mockRestore();
});

test('a connection is edited one step at a time, or all on one page', async () => {
  await open('#edit/connection/sim-1');
  const shown = () => [...document.querySelectorAll<HTMLElement>('.step')].map((s) => !s.hidden);
  expect(shown()).toEqual([true, false, false, false]);
  await click('Next');
  expect(shown()).toEqual([false, true, false, false]);
  await click('Show all fields on one page');
  expect(shown()).toEqual([true, true, true, true]);
  expect(localStorage.getItem('heptgon.form-all')).toBe('1');
});

const steps = () => [...document.querySelectorAll<HTMLElement>('.step')].map((s) => !s.hidden);
const inStep = (n: number) =>
  [...document.querySelectorAll(`[data-step="${n}"] label.m`)].map((l) => l.textContent!.trim());
const labels = () => [0, 1, 2].flatMap(inStep);

test('an output is edited one step at a time like a connection', async () => {
  await open('#edit/sink/uns');
  expect(steps()).toEqual([true, false, false]);
  expect(inStep(0)).toEqual(['id', 'type']);
  expect(inStep(1)).toContain('url');
  expect(inStep(2)).toContain('overflow');
  await click('Next');
  expect(steps()).toEqual([false, true, false]);
  await click('Next');
  expect(steps()).toEqual([false, false, true]);
  expect(button('Next')).toBeUndefined();
  await click('Show all fields on one page');
  expect(steps()).toEqual([true, true, true]);
});

test('an output offers every type and shows the fields of the chosen one', async () => {
  await open('#edit/sink/uns');
  const types = [...(control('type') as unknown as HTMLSelectElement).options].map((o) => o.value);
  expect(types.filter(Boolean)).toEqual(['mqtt-json', 'mqtt-sparkplug', 'http-push', 'influxdb', 'postgresql', 'mssql', 'kafka', 'file', 'amqp', 'opcua-server']);
  expect(labels()).toContain('retain');
  expect(labels()).not.toContain('topic');
  expect(labels()).not.toContain('group_id');
  await type('type', 'kafka');
  expect(labels()).toEqual(expect.arrayContaining(['topic', 'sasl', 'batch_max']));
  for (const key of ['retain', 'client_id', 'qos', 'table']) expect(labels()).not.toContain(key);
  await type('type', 'postgresql');
  expect(labels()).toContain('table');
  expect(labels()).not.toContain('topic');
  await type('type', 'mqtt-sparkplug');
  expect(labels()).toContain('group_id');
  expect(labels()).not.toContain('retain');
});

test('certificate settings are offered only where the daemon takes them', async () => {
  await open('#edit/sink/uns');
  expect(labels()).toEqual(expect.arrayContaining(['ca_file', 'client_cert_file', 'client_key_file']));
  await type('type', 'opcua-server');
  expect(labels()).toEqual(expect.arrayContaining(['server_cert_file', 'server_key_file', 'application_uri']));
  for (const key of ['ca_file', 'client_cert_file', 'client_key_file']) expect(labels()).not.toContain(key);
  for (const other of ['mssql', 'amqp', 'file']) {
    await type('type', other);
    expect(labels()).toContain('ca_file');
    expect(labels()).not.toContain('client_cert_file');
    expect(labels()).not.toContain('client_key_file');
  }
});

test('a setting that the new type does not take is left out, and comes back with the old type', async () => {
  answers['POST /api/config/items'] = () => [
    200,
    { connections, sinks: [{ id: 'uns', value: { ...sink, retain: false }, editable: true }], templates: [] },
  ];
  await open('#edit/sink/uns');
  await type('type', 'kafka');
  await click('Save to the draft');
  expect(changes()[0].change.value).toEqual({ id: 'uns', type: 'kafka', url: 'mqtt://h', queue: { max_bytes: '1GiB' } });
  await unmount(app!);
  document.body.innerHTML = '';
  for (const name of Object.keys(drafts)) delete drafts[name];
  await open('#edit/sink/uns');
  await type('type', 'kafka');
  await type('type', 'mqtt-json');
  expect(control('retain').value).toBe('false');
});

const influx = (value: object) => {
  answers['POST /api/config/items'] = () => [
    200,
    { connections, sinks: [{ id: 'uns', value: { ...sink, type: 'influxdb', ...value }, editable: true }], templates: [] },
  ];
};

test('the InfluxDB version and sign-in are read from the output', async () => {
  influx({ url: 'https://db:8086/api/v2/write?org=plant&bucket=uns', password: '${env:T}' });
  await open('#edit/sink/uns');
  expect(control('InfluxDB version').value).toBe('2');
  expect(control('Sign-in').value).toBe('token');
  expect(labels()).toContain('password (API token)');
  expect(labels()).not.toContain('username');
});

test.each([
  ['1', 'https://db:8086/write?db=uns', 'password'],
  ['2', 'https://db:8086/api/v2/write?org=ORG&bucket=BUCKET', 'token'],
  ['3', 'https://db:8086/api/v2/write?bucket=DATABASE', 'token'],
])('choosing InfluxDB %s.x sets the write URL of the same server and its usual sign-in', async (version, url, auth) => {
  influx({ url: 'https://db:8086/api/v2/write?org=plant&bucket=uns' });
  await open('#edit/sink/uns');
  // Away first, so that the choice of 2.x is a change too.
  await type('InfluxDB version', version === '2' ? '1' : '2');
  await type('InfluxDB version', version);
  expect(control('url').value).toBe(url.replace('db=uns', 'db=DATABASE'));
  expect(control('Sign-in').value).toBe(auth);
});

test('a token sign-in leaves the user name out, and it comes back', async () => {
  influx({ url: 'https://db:8086/write?db=uns', username: 'writer', password: '${env:P}' });
  await open('#edit/sink/uns');
  expect(control('InfluxDB version').value).toBe('1');
  expect(control('Sign-in').value).toBe('password');
  await type('Sign-in', 'token');
  await click('Save to the draft');
  expect(changes()[0].change.value).not.toHaveProperty('username');
  await unmount(app!);
  document.body.innerHTML = '';
  for (const name of Object.keys(drafts)) delete drafts[name];
  await open('#edit/sink/uns');
  await type('Sign-in', 'token');
  await type('Sign-in', 'password');
  expect(control('username').value).toBe('writer');
});

test('only an InfluxDB output asks for its version', async () => {
  await open('#edit/sink/uns');
  expect(labels()).not.toContain('InfluxDB version');
});
