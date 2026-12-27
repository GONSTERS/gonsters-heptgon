import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from './App.svelte';
import { events, status, values } from './fixtures';
import { ApiError, get } from './lib/api';
import { gateway } from './lib/gateway.svelte';
import { setLang } from './lib/prefs.svelte';
import { session } from './lib/session.svelte';
import type { EventPage } from './lib/types';

type Answer = [status: number, body?: unknown, headers?: Record<string, string>];
type Request = { method: string; path: string; headers: Headers; body: unknown };

const ANA = { user: 'ana', role: 'viewer' };
const SIGNED_OUT: Answer = [401, { code: 'signed_out' }];

const FINE = 'All values are reaching both outputs';

let answers: Record<string, () => Answer | Promise<Answer>>;
let requests: Request[];
let app: object | undefined;

beforeEach(() => {
  requests = [];
  answers = {
    'GET /api/session': () => [200, ANA],
    'GET /api/status': () => [200, status('allFine')],
    'GET /api/events': () => [200, { ...events, events: requests.at(-1)!.path.endsWith('=0') ? events.events : [] }],
    'GET /api/config': () => [200, { sinks: [], connections: [] }],
    'GET /api/connections/press-01/values': () => [200, values],
    'POST /api/login': () => [204],
    'POST /api/logout': () => [204],
  };
  vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    requests.push({ method, path, headers: new Headers(init.headers), body });
    const [status, json, headers] = await answers[`${method} ${path.split('?')[0]}`]!();
    return new Response(json === undefined ? null : JSON.stringify(json), { status, headers });
  });
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  history.replaceState(null, '', '/');
  session.user = null;
  session.ended = false;
  session.node = '';
  setLang('en');
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const $ = <T extends HTMLElement>(selector: string) => document.querySelector<T>(selector);
const text = (selector: string) => $(selector)?.textContent?.trim();

async function settle() {
  for (let i = 0; i < 10; i++) await Promise.resolve();
  await new Promise((done) => setTimeout(done));
  flushSync();
}

async function open(hash = '') {
  history.replaceState(null, '', `/${hash}`);
  // Unlike a browser, happy-dom fires `hashchange` after that.
  await settle();
  app = mount(App, { target: document.body });
  await settle();
}

async function go(hash: string) {
  history.replaceState(null, '', `/${hash}`);
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await settle();
}

async function signIn(user: string, password: string) {
  for (const [name, value] of [['username', user], ['password', password]]) {
    const field = $<HTMLInputElement>(`[name=${name}]`)!;
    field.value = value!;
    field.dispatchEvent(new Event('input', { bubbles: true }));
  }
  $('form')!.dispatchEvent(new SubmitEvent('submit', { bubbles: true, cancelable: true }));
  await settle();
}

const poll = () => get('/api/events').catch((e: unknown) => e as ApiError);

test('a 401 shows sign-in with the reason and returns to the same hash', async () => {
  await open('#connection/press-01');
  expect(text('h1')).toBe('press-01');
  expect($('[role=alert]')).toBeNull();

  answers['GET /api/events'] = () => SIGNED_OUT;
  await poll();
  await settle();
  expect(text('[role=alert]')).toBe('Your session has ended. Sign in again.');
  expect(location.hash).toBe('#connection/press-01');
  expect($('nav')).toBeNull();
  // The name is known, so the password is the first empty field.
  expect($<HTMLInputElement>('[name=username]')!.value).toBe('ana');
  expect(document.activeElement).toBe($('[name=password]'));

  answers['GET /api/events'] = () => [200, events];
  await signIn('ana', 'correct horse battery');
  expect(location.hash).toBe('#connection/press-01');
  expect(text('h1')).toBe('press-01');
  expect(document.activeElement).toBe($('h1'));
});

test('many 401 at once lead to sign-in once, and a late one does not end the next session', async () => {
  await open();
  const waiting: (() => void)[] = [];
  answers['GET /api/events'] = () => new Promise((done) => waiting.push(() => done(SIGNED_OUT)));
  const polls = [poll(), poll(), poll()];
  await settle();
  waiting[0]!();
  waiting[1]!();
  await settle();
  const field = $<HTMLInputElement>('[name=password]')!;
  field.value = 'half';
  await signIn('ana', 'correct horse battery');
  expect($('nav')).not.toBeNull();
  waiting[2]!();
  const errors = await Promise.all(polls);
  await settle();
  expect(errors.map((e) => (e as ApiError).code)).toEqual(Array(3).fill('signed_out'));
  expect($('nav')).not.toBeNull();
});

test('other errors do not sign out', async () => {
  await open();
  for (const [status, code] of [
    [502, 'daemon_refused'],
    [403, 'forbidden'],
    [401, 'bad_credentials'],
    [500, 'internal'],
  ] as const) {
    answers['GET /api/events'] = () => [status, { code }];
    expect(await poll()).toMatchObject({ status, code });
  }
  answers['GET /api/events'] = () => Promise.reject(new TypeError('failed'));
  expect(await poll()).toMatchObject({ status: 0, code: 'no_connection' });
  await settle();
  expect($('nav')).not.toBeNull();
});

test('the first visit asks for a sign-in without a reason', async () => {
  answers['GET /api/session'] = () => SIGNED_OUT;
  await open();
  expect(text('h1')).toBe('Sign in');
  expect(document.title).toBe('Sign in - Heptgon');
  expect($('[role=alert]')).toBeNull();
  expect(document.activeElement).toBe($('[name=username]'));
  expect($('[name=username]')!.getAttribute('autocomplete')).toBe('username');
  expect($('[name=password]')!.getAttribute('autocomplete')).toBe('current-password');

  await signIn('', '');
  expect(text('[role=alert]')).toBe('Enter your user name and password.');
  expect(requests.some((r) => r.method === 'POST')).toBe(false);

  answers['GET /api/session'] = () => [200, ANA];
  await signIn(' ana ', ' correct horse battery ');
  expect(requests.find((r) => r.method === 'POST')).toMatchObject({
    path: '/api/login',
    body: { user: 'ana', password: ' correct horse battery ' },
  });
  expect(text('.headline')).toBe(FINE);
});

test.each<[Answer | null, string, string]>([
  [[401, { code: 'bad_credentials' }], 'name or password is wrong', 'kata sandi salah'],
  [[429, { code: 'too_many_attempts' }, { 'Retry-After': '45' }], 'in 45 seconds', '45 detik'],
  [[429, { code: 'too_many_attempts' }, { 'Retry-After': '61' }], 'in 2 minutes', '2 menit'],
  [[503, { code: 'busy' }], 'busy', 'sibuk'],
  [null, 'No connection to the gateway', 'Tidak ada sambungan ke gateway'],
  [[403, { code: 'bad_origin' }], '(bad_origin)', '(bad_origin)'],
  [[502, 'not our JSON'], '(502)', '(502)'],
])('a refused sign-in says what to do: %j', async (answer, english, indonesian) => {
  answers['GET /api/session'] = () => SIGNED_OUT;
  answers['POST /api/login'] = () => answer ?? Promise.reject(new TypeError('failed'));
  await open();
  await signIn('ana', 'wrong');
  expect(text('[role=alert]')).toContain(english);
  expect(document.activeElement).toBe($('[name=password]'));
  const language = $<HTMLSelectElement>('select')!;
  language.value = 'id';
  language.dispatchEvent(new Event('change', { bubbles: true }));
  await settle();
  expect(text('[role=alert]')).toContain(indonesian);
});

test('a page that cannot start says why, and only once', async () => {
  answers['GET /api/session'] = () => [500, { code: 'internal' }];
  await open();
  expect(text('[role=alert]')).toContain('(internal)');
  answers['GET /api/session'] = () => [200, ANA];
  await signIn('ana', 'correct horse battery');
  $('details button')!.click();
  await settle();
  expect(text('h1')).toBe('Sign in');
  expect($('[role=alert]')).toBeNull();
});

test('a browser that drops the cookie is told so', async () => {
  answers['GET /api/session'] = () => SIGNED_OUT;
  await open();
  await signIn('ana', 'correct horse battery');
  expect(text('[role=alert]')).toContain('cookies');
});

test('the frame shows the gateway, the user and where one is', async () => {
  await open('#overview');
  expect(text('header')).toContain('edge-01');
  expect(text('summary')).toBe('ana, Viewer');
  const entries = [...document.querySelectorAll('nav a')].map((a) => a.textContent);
  expect(entries).toEqual(['Overview', 'Connections', 'Assets', 'Outputs', 'Alarms', 'Activity', 'Gateways', 'Manual', 'About']);
  expect(text('nav [aria-current]')).toBe('Overview');
  // Nobody moved yet, so the focus stays at the top.
  expect(document.activeElement).toBe(document.body);

  await go('#outputs');
  expect(text('nav [aria-current=page]')).toBe('Outputs');
  expect(document.title).toBe('Outputs - Heptgon');
  expect(document.activeElement).toBe($('h1'));
  await go('#connection/press-01');
  expect(text('nav [aria-current]')).toBe('Connections');
  expect(document.title).toBe('press-01 - Heptgon');
});

test('an unknown address leads to the overview', async () => {
  await open('#nonsense');
  expect(location.hash).toBe('#overview');
  await go('#connection/%');
  expect(location.hash).toBe('#overview');
  expect(text('.headline')).toBe(FINE);
});

test('without an answer of the daemon the frame has no gateway name', async () => {
  answers['GET /api/status'] = () => [502, { code: 'daemon_unreachable' }];
  await open();
  expect($('header .m')).toBeNull();
  expect($('nav')).not.toBeNull();
});

test('the frame asks for the status on every screen, and that notices the end of a session', async () => {
  vi.useFakeTimers();
  try {
    history.replaceState(null, '', '/#assets');
    app = mount(App, { target: document.body });
    const later = async (ms: number) => {
      await vi.advanceTimersByTimeAsync(ms);
      flushSync();
    };
    const asked = () => requests.filter((r) => r.path === '/api/status').length;
    await later(100);
    expect(asked()).toBe(1);
    await later(6000);
    expect(asked()).toBe(4);

    answers['GET /api/status'] = () => SIGNED_OUT;
    await later(2000);
    expect(text('[role=alert]')).toBe('Your session has ended. Sign in again.');
    const before = asked();
    await later(20_000);
    expect(asked()).toBe(before);

    // Another day, the first answer takes its time: nothing old is shown meanwhile.
    let answer = (_: Answer) => {};
    answers['GET /api/status'] = () => new Promise((done) => (answer = done));
    history.replaceState(null, '', '/#overview');
    window.dispatchEvent(new HashChangeEvent('hashchange'));
    for (const name of ['username', 'password']) {
      const field = $<HTMLInputElement>(`[name=${name}]`)!;
      field.value = 'ana';
      field.dispatchEvent(new Event('input', { bubbles: true }));
    }
    $('form')!.dispatchEvent(new SubmitEvent('submit', { bubbles: true, cancelable: true }));
    await later(100);
    const heading = $('h1');
    expect(text('h1')).toBe('Overview');
    expect($('#path')).toBeNull();
    expect(document.activeElement).toBe(heading);
    answer([200, status('allFine')]);
    await later(100);
    expect(text('.headline')).toBe(FINE);
    expect(document.activeElement).toBe(heading);
  } finally {
    vi.useRealTimers();
  }
});

/** The page with a clock that the test moves. `asked` counts the requests for a path. */
async function clocked(hash: string) {
  vi.useFakeTimers();
  history.replaceState(null, '', `/${hash}`);
  app = mount(App, { target: document.body });
  const later = async (ms: number) => {
    await vi.advanceTimersByTimeAsync(ms);
    flushSync();
  };
  await later(100);
  return { later, asked: (path: string) => requests.filter((r) => r.path === path).length };
}
const broker = { id: 'json-uns', url: 'mqtts://uns.plant.example:8883', sparkplug: null };

test('the config is asked for once, on every screen, and again only when it can be another one', async () => {
  let s = status('allFine');
  answers['GET /api/status'] = () => [200, (s = { ...s, now: new Date(Date.parse(s.now) + 2000).toISOString() })];
  answers['GET /api/config'] = () => [200, { sinks: [broker], connections: [] }];
  const { later, asked } = await clocked('#overview');
  const config = () => asked('/api/config');
  await later(60_000);
  await visit('#outputs', later);
  expect($('main')!.textContent).toContain(broker.url);
  await visit('#overview', later);
  await later(60_000);
  expect(config()).toBe(1);

  s = { ...s, epoch: 'next' };
  await later(4000);
  expect(config()).toBe(2);
  s = structuredClone(s);
  s.connections[0]!.points++;
  await later(4000);
  expect(config()).toBe(3);
  s = { ...s, sinks: s.sinks.slice(1) };
  await later(4000);
  expect(config()).toBe(4);
  // The state of a connection is not in the config.
  s = structuredClone(s);
  s.connections[0]!.state = 'retrying';
  await later(4000);
  expect(config()).toBe(4);

  const reload = { id: 9, ts: s.now, kind: 'reload', target: 'edge-01', state: 'failed', code: 'reload_invalid' };
  const page = { ...events, epoch: s.epoch, events: [reload] };
  answers['GET /api/events'] = () => {
    const after = Number(requests.at(-1)!.path.split('=')[1]);
    return [200, { ...page, events: page.events.filter((e) => e.id > after) }];
  };
  await later(10_000);
  expect(config()).toBe(4);
  page.events = [{ ...reload, id: 10, ts: s.now, state: 'applied', code: null as never }];
  await later(10_000);
  expect(config()).toBe(5);
  // The same event again, on a new visit of the screen.
  await visit('#outputs', later);
  await visit('#overview', later);
  await later(10_000);
  expect(config()).toBe(5);
});

async function visit(hash: string, later: (ms: number) => Promise<void>) {
  history.replaceState(null, '', `/${hash}`);
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await later(100);
}

test('a reload is noticed on every screen by its event', async () => {
  const page: EventPage = structuredClone(events);
  answers['GET /api/events'] = () => [200, page];
  const { later, asked } = await clocked('#outputs');
  await later(5000);
  expect(asked('/api/config')).toBe(1);
  const ts = new Date(Date.parse(status('allFine').now) + 1000).toISOString();
  page.events = [{ id: 5, ts, kind: 'reload', target: 'edge-01', state: 'applied', code: null }];
  await later(8000);
  expect(asked('/api/config')).toBe(2);
});

test('events that were missed may have been a reload', async () => {
  let page: EventPage = structuredClone(events);
  answers['GET /api/events'] = () => [200, page];
  const { later, asked } = await clocked('#outputs');
  const last = page.events.at(-1)!;
  // The next one is the oldest that is left, so nothing is missing.
  page = { ...page, oldest: last.id + 1, events: [{ ...last, id: last.id + 1 }] };
  await later(8000);
  expect(asked('/api/config')).toBe(1);
  page = { ...page, oldest: last.id + 3, events: [{ ...last, id: last.id + 3 }] };
  await later(8000);
  expect(asked('/api/config')).toBe(2);
});

test('each screen shows its own content', async () => {
  answers['GET /api/config'] = () => [
    200,
    {
      sinks: [],
      connections: [
        { id: 'press-01', connector: 'modbus', asset: 'line1/press01', points: [{ path: 'oil/level', topic: 't' }] },
      ],
    },
  ];
  await open('#connections');
  expect(document.querySelectorAll('tbody tr')).toHaveLength(3);
  await go('#assets');
  expect(text('main tr.branch')).toContain('line1');
  await go('#connection/press-01');
  await settle();
  expect(document.querySelectorAll('tbody tr')).toHaveLength(15);
  await go('#connection/press-01?q=oil%2Flevel');
  expect($<HTMLInputElement>('input[type=search]')!.value).toBe('oil/level');
  expect(document.title).toBe('press-01 - Heptgon');
  await settle();
  expect(requests.findLast((r) => r.path.includes('/values'))!.path).toContain('q=oil%2Flevel');
  expect(requests.every((r) => r.method === 'GET')).toBe(true);
});

test('events are asked for by number, the last 500 are kept, and a restart begins again', async () => {
  let page: EventPage = structuredClone(events);
  answers['GET /api/events'] = () => {
    const after = Number(requests.at(-1)!.path.split('=')[1]);
    return [200, { ...page, events: page.events.filter((e) => e.id > after) }];
  };
  const { later, asked } = await clocked('#assets');
  await visit('#overview', later);
  const rows = () => [...document.querySelectorAll('#log .what')].map((e) => e.textContent);
  expect(rows()).toHaveLength(4);
  const sink = { ts: page.now, kind: 'sink', target: 'json-uns', state: 'connected', code: null };
  page.events.push({ ...sink, id: 5 });
  await later(5000);
  expect(asked('/api/events?after=4')).toBe(1);
  expect(rows()[0]).toBe('Output json-uns is connected to its broker again');
  page.events = Array.from({ length: 499 }, (_, i) => ({ ...sink, id: 6 + i }));
  await later(5000);
  expect(gateway.log!.events).toHaveLength(500);
  expect(gateway.log!.events[0]!.id).toBe(5);
  expect(rows()).toHaveLength(5);

  page = { ...page, epoch: 'next', events: [{ ...events.events[0]!, id: 1 }] };
  const section = $('#log');
  const link = $('#log a')!;
  link.focus();
  // Every moment in between: the section stays, and with it the focus.
  for (let ms = 0; ms < 6000; ms += 100) {
    await later(100);
    expect($('#log')).toBe(section);
    expect(rows().length).toBeGreaterThan(0);
  }
  expect(document.activeElement).toBe(link);
  expect(rows()).toEqual(['Gateway started']);
});

test('a config that did not come is asked for again after 30 seconds, not faster', async () => {
  answers['GET /api/config'] = () => [502, { code: 'daemon_refused' }];
  const { later, asked } = await clocked('#outputs');
  await later(29_000);
  expect(asked('/api/config')).toBe(1);
  answers['GET /api/config'] = () => [200, { sinks: [broker], connections: [] }];
  await later(3000);
  expect(asked('/api/config')).toBe(2);
  expect($('main')!.textContent).toContain(broker.url);
});

test('an older config never replaces a newer one', async () => {
  let s = status('allFine');
  answers['GET /api/status'] = () => [200, s];
  const waiting: ((url: string) => void)[] = [];
  answers['GET /api/config'] = () =>
    new Promise((done) =>
      waiting.push((url) => done([200, { sinks: [{ ...broker, url }], connections: [] }])),
    );
  const { later } = await clocked('#outputs');
  s = { ...s, epoch: 'next' };
  await later(2000);
  expect(waiting).toHaveLength(2);
  waiting[1]!('mqtts://new.example');
  await later(100);
  waiting[0]!('mqtts://old.example');
  await later(100);
  expect($('main')!.textContent).toContain('new.example');
  expect($('main')!.textContent).not.toContain('old.example');
});

test('answers that were on their way at sign-out are not kept', async () => {
  const waiting: (() => void)[] = [];
  const slow = (body: unknown) => () =>
    new Promise<Answer>((done) => waiting.push(() => done([200, body])));
  answers['GET /api/config'] = slow({ sinks: [broker], connections: [] });
  answers['GET /api/events'] = slow(events);
  const { later } = await clocked('#overview');
  answers['GET /api/status'] = slow(status('bothDown'));
  await later(2000);
  expect(waiting).toHaveLength(3);
  $('details button')!.click();
  await later(100);
  expect(text('h1')).toBe('Sign in');
  session.node = '';
  for (const answer of waiting) answer();
  await later(100);
  expect(gateway.status).toBeUndefined();
  expect(gateway.found).toEqual([]);
  expect(gateway.config).toBeUndefined();
  expect(gateway.log).toBeUndefined();
  expect(session.node).toBe('');
});

test('a new fault is said once to a screen reader, not at the start and not with each minute', async () => {
  let s = status('allFine');
  answers['GET /api/status'] = () => [200, s];
  const { later } = await clocked('#assets');
  const said = () => text('[role=status]');
  expect(said()).toBe('');
  s = status('deviceDown');
  await later(2000);
  expect(said()).toBe('press-01 has not answered for 6 minutes');
  s = { ...s, now: new Date(Date.parse(s.now) + 120_000).toISOString() };
  await later(2000);
  expect(said()).toBe('press-01 has not answered for 6 minutes');
  // Another target of the same kind.
  s = structuredClone(s);
  [s.connections[0], s.connections[2]] = [
    { ...s.connections[2]!, id: 'filler-01' },
    { ...s.connections[0]!, id: 'press-01' },
  ];
  await later(2000);
  expect(said()).toBe('filler-01 has not answered for 8 minutes');
  answers['GET /api/status'] = () => [502, { code: 'daemon_unreachable' }];
  await later(2000);
  expect(said()).toBe('The gateway service is not answering');
  answers['GET /api/status'] = () => [200, status('allFine')];
  await later(8000);
  expect(said()).toBe(FINE);
  // Who reads through the page later does not find it. When the fault returns, it is said again.
  await later(12_000);
  expect(said()).toBe('');
  for (let i = 0; i < 2; i++) {
    answers['GET /api/status'] = () => [200, status('deviceDown')];
    await later(2000);
    expect(said()).toBe('press-01 has not answered for 6 minutes');
    await later(12_000);
    expect(said()).toBe('');
    answers['GET /api/status'] = () => [200, status('allFine')];
    await later(2000);
  }
  $('details button')!.click();
  await later(100);
  expect(said()).toBe('');
});

test('after a pause of the page the old picture is marked until the next answer', async () => {
  const { later } = await clocked('#overview');
  let hidden = true;
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
  await later(20_000);
  const answer: (() => void)[] = [];
  answers['GET /api/status'] = () =>
    new Promise((done) => answer.push(() => done([200, status('allFine')])));
  hidden = false;
  document.dispatchEvent(new Event('visibilitychange'));
  await later(1);
  expect(text('.headline')).toBe(FINE);
  expect($('#path')!.closest('.old')).not.toBeNull();
  answer[0]!();
  await later(1);
  expect($('.old')).toBeNull();
  vi.restoreAllMocks();
});

test('an answer that is no status is said so, and the page goes on', async () => {
  answers['GET /api/status'] = () => [200, { node: 'edge-01' }];
  await open();
  expect(text('.headline')).toBe('This page gets no data from the gateway');
  expect($('nav')).not.toBeNull();
});

test('the skip link leads to the content and keeps the address', async () => {
  await open('#assets');
  $('.skip')!.click();
  await settle();
  expect(document.activeElement).toBe($('main'));
  expect(location.hash).toBe('#assets');
});

test('the menu closes with Escape and when the focus leaves', async () => {
  await open();
  const menu = $<HTMLDetailsElement>('details')!;
  menu.open = true;
  $('details select')!.focus();
  $('details select')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  await settle();
  expect(menu.open).toBe(false);
  expect(document.activeElement).toBe($('summary'));
  menu.open = true;
  $('nav a')!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
  await settle();
  expect(menu.open).toBe(false);
});

test('sign out shows sign-in without a reason, or says that it failed', async () => {
  await open();
  const button = $('details button')!;
  answers['POST /api/logout'] = () => Promise.reject(new TypeError('failed'));
  button.click();
  await settle();
  expect(text('details [role=alert]')).toContain('You are still signed in.');

  answers['POST /api/logout'] = () => [204];
  button.click();
  await settle();
  expect(text('h1')).toBe('Sign in');
  expect($('[role=alert]')).toBeNull();
  expect($<HTMLInputElement>('[name=username]')!.value).toBe('');
});

test('only requests within a minute of a key, click or touch count as active', async () => {
  vi.useFakeTimers({ toFake: ['performance'] });
  answers['GET /api/events'] = () => [200, {}];
  const active = async () => {
    await get('/api/events');
    return requests.at(-1)!.headers.get('x-heptgon-active');
  };
  vi.advanceTimersByTime(3_600_000);
  expect(await active()).toBeNull();
  for (const kind of ['keydown', 'click', 'touchstart']) {
    window.dispatchEvent(new Event(kind));
    expect(await active(), kind).toBe('1');
    vi.advanceTimersByTime(59_000);
    expect(await active(), kind).toBe('1');
    vi.advanceTimersByTime(1_001);
    expect(await active(), kind).toBeNull();
  }
  window.dispatchEvent(new Event('mousemove'));
  window.dispatchEvent(new Event('scroll'));
  expect(await active()).toBeNull();
});

test('the web service is asked for sign-ins only on Activity, and nothing of them is left for the next user', async () => {
  answers['GET /api/session'] = () => [200, { user: 'ana', role: 'engineer' }];
  const login = { id: 1, ts: events.now, kind: 'login', target: 'bo', state: 'ok', code: '10.0.0.7' };
  answers['GET /api/audit'] = () => [200, { ...events, epoch: 'ui', events: [login] }];
  const { later } = await clocked('#overview');
  const audits = () => requests.filter((r) => r.path.startsWith('/api/audit')).length;
  await later(20_000);
  expect(audits()).toBe(0);
  await visit('#activity', later);
  expect(audits()).toBe(1);
  expect($('main')!.textContent).toContain('signed in');
  expect(gateway.timeline.some((e) => e.source === 'ui')).toBe(true);

  answers['GET /api/status'] = () => SIGNED_OUT;
  await later(2000);
  expect(text('h1')).toBe('Sign in');
  expect(gateway.timeline).toEqual([]);
});

test('a gateway service without events is an older one, and the page says what to check', async () => {
  answers['GET /api/events'] = () => [404, { code: 'not_found' }];
  const { later } = await clocked('#activity');
  await later(5000);
  expect($('main')!.textContent).toContain('New events cannot be shown now.');
  expect($('main')!.textContent).toContain('have the same version');
  answers['GET /api/events'] = () => [200, events];
  await later(10_000);
  expect($('main')!.textContent).not.toContain('New events cannot be shown now.');
});

/** Hides the tab, or shows it again. */
function tab() {
  let hidden = false;
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
  return (to: boolean) => {
    hidden = to;
    document.dispatchEvent(new Event('visibilitychange'));
  };
}
/** The answers for an Engineer, whose sign-in is in the log. */
function engineer(user = 'ana') {
  answers['GET /api/session'] = () => [200, { user, role: 'engineer' }];
  const login = { id: 1, ts: events.now, kind: 'login', target: user, state: 'ok', code: '10.0.0.7' };
  answers['GET /api/audit'] = () => [200, { ...events, epoch: 'ui', events: [login] }];
}

test('another user who signed in in another tab finds nothing of the one before', async () => {
  engineer();
  const { later, asked } = await clocked('#activity');
  await later(10_000);
  expect($('main')!.textContent).toContain('10.0.0.7');
  await visit('#overview', later);
  expect(gateway.timeline.some((e) => e.source === 'ui')).toBe(false);
  const hide = tab();
  hide(true);
  await later(20_000);

  answers['GET /api/session'] = () => [200, { user: 'bo', role: 'viewer' }];
  // Not even the 403 has come.
  answers['GET /api/audit'] = () => new Promise(() => {});
  const statuses = asked('/api/status');
  hide(false);
  await later(100);
  expect(text('summary')).toBe('bo, Viewer');
  expect(document.activeElement).toBe($('h1'));
  // One for the old user, one because everything begins anew.
  expect(asked('/api/status')).toBe(statuses + 2);
  await visit('#activity', later);
  expect($('main')!.textContent).toContain('Only Engineers see sign-ins and sign-outs here.');
  expect($('main')!.textContent).not.toContain('10.0.0.7');
  expect(asked('/api/audit?after=0')).toBe(1);
});

test('on Activity itself the next user does not see the sign-ins either, whatever the answers do', async () => {
  engineer();
  const { later } = await clocked('#activity');
  const hide = tab();
  hide(true);
  await later(1);
  expect($('main')!.textContent).not.toContain('10.0.0.7');
  let answer = (_: Answer) => {};
  answers['GET /api/session'] = () => new Promise((done) => (answer = done));
  answers['GET /api/audit'] = () => [500, { code: 'internal' }];
  hide(false);
  await later(20_000);
  expect($('main')!.textContent).toContain('New sign-ins cannot be shown now.');
  expect($('main')!.textContent).not.toContain('10.0.0.7');
  answer([200, { user: 'bo', role: 'viewer' }]);
  await later(1);
  expect(text('summary')).toBe('bo, Viewer');
  expect($('main')!.textContent).not.toContain('sign-ins cannot');
  expect(document.querySelectorAll('tbody tr').length).toBeLessThanOrEqual(4);
});

test('nothing of the page of the old user is left: typed text and messages', async () => {
  engineer();
  const { later } = await clocked('#connection/press-01');
  const field = $<HTMLInputElement>('input[type=search]')!;
  field.value = 'secret';
  field.dispatchEvent(new Event('input', { bubbles: true }));
  answers['POST /api/logout'] = () => [503, { code: 'busy' }];
  $('details button')!.click();
  await later(400);
  expect($('details [role=alert]')).not.toBeNull();
  const hide = tab();
  hide(true);
  // The same user with another role is another one here.
  answers['GET /api/session'] = () => [200, { user: 'ana', role: 'viewer' }];
  hide(false);
  await later(100);
  expect(text('summary')).toBe('ana, Viewer');
  expect($('details [role=alert]')).toBeNull();
  expect(text('h1')).toBe('press-01');
  expect($<HTMLInputElement>('input[type=search]')!.value).toBe('');
});

test('for the same user nothing changes when the tab is visible again, also when nobody answers', async () => {
  engineer();
  const { later, asked } = await clocked('#activity');
  const hide = tab();
  const scroll = vi.spyOn(window, 'scrollTo');
  const user = session.user;
  const [heading, row] = [$('h1'), $('tbody tr:last-child')!];
  row.tabIndex = -1;
  row.focus();
  const same = [200, { user: 'ana', role: 'engineer' }] as Answer;
  for (const answer of [() => same, () => Promise.reject(new TypeError('failed')), () => [503, { code: 'busy' }] as Answer, () => [200, 'x'] as Answer, () => [200] as Answer]) {
    answers['GET /api/session'] = answer;
    const before = asked('/api/session');
    hide(true);
    await later(20_000);
    expect(asked('/api/session')).toBe(before);
    hide(false);
    await later(100);
    expect(asked('/api/session')).toBe(before + 1);
    expect([session.user === user, $('h1') === heading, document.activeElement === row]).toEqual([true, true, true]);
    expect(text('summary')).toBe('ana, Engineer');
    expect($('main')!.textContent).toContain('10.0.0.7');
  }
  expect(scroll).not.toHaveBeenCalled();
});

test('a session that ended meanwhile leads to sign-in, and a late answer does not change the next user', async () => {
  engineer();
  const { later, asked } = await clocked('#overview');
  const hide = tab();
  let late = (_: Answer) => {};
  answers['GET /api/session'] = () => new Promise((done) => (late = done));
  hide(true);
  hide(false);
  await later(1);
  const first = late;
  answers['GET /api/session'] = () => SIGNED_OUT;
  await later(1000);
  hide(true);
  hide(false);
  await later(1);
  expect(text('[role=alert]')).toBe('Your session has ended. Sign in again.');

  // Nobody is signed in here, so there is nothing to compare.
  await later(1000);
  const before = asked('/api/session');
  hide(true);
  hide(false);
  await later(1);
  expect(asked('/api/session')).toBe(before);
  first([200, { user: 'bo', role: 'viewer' }]);
  await later(1);
  expect(text('h1')).toBe('Sign in');
});

test('two windows side by side: the one that gets the focus asks who is signed in, once', async () => {
  engineer();
  const { later, asked } = await clocked('#activity');
  const hide = tab();
  const focus = () => window.dispatchEvent(new Event('focus'));
  const before = asked('/api/session');
  // A change of tabs gives both, in one order or the other.
  hide(true);
  hide(false);
  focus();
  await later(100);
  focus();
  await later(2000);
  expect(asked('/api/session')).toBe(before + 1);
  focus();
  hide(true);
  hide(false);
  await later(2000);
  expect(asked('/api/session')).toBe(before + 2);
  expect(text('summary')).toBe('ana, Engineer');

  answers['GET /api/session'] = () => [200, { user: 'bo', role: 'viewer' }];
  answers['GET /api/audit'] = () => new Promise(() => {});
  focus();
  await later(100);
  expect(asked('/api/session')).toBe(before + 3);
  expect(text('summary')).toBe('bo, Viewer');
  expect($('main')!.textContent).not.toContain('10.0.0.7');
});

test('the place in the list is not kept for another user', async () => {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(4300);
  engineer();
  const { later } = await clocked('#activity');
  const hide = tab();
  hide(true);
  await later(1);
  expect($('main')!.innerHTML).toContain('4300px');
  answers['GET /api/session'] = () => [200, { user: 'cy', role: 'engineer' }];
  answers['GET /api/audit'] = () => new Promise(() => {});
  hide(false);
  await later(100);
  expect(text('summary')).toBe('cy, Engineer');
  expect($('main')!.innerHTML).not.toContain('4300px');
  expect(document.activeElement).toBe($('h1'));
});
