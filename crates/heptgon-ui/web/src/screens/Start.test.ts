import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import raw from '../../../../../schemas/config/heptgon.schema.json?raw';
import App from '../App.svelte';
import { events, status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import { session } from '../lib/session.svelte';

type Answer = [status: number, body?: unknown];

const EMPTY = { text: null, sha256: null, managed: true, writable: false, reason: 'empty', running: { state: 'unknown', check: null } };

let answers: Record<string, () => Answer>;
let requests: { method: string; path: string; body: any }[];
let app: object | undefined;
let role: string;

beforeEach(() => {
  requests = [];
  role = 'engineer';
  answers = {
    'GET /api/session': () => [200, { user: 'eve', role }],
    'GET /api/status': () => [502, { code: 'daemon_unreachable' }],
    'GET /api/events': () => [502, { code: 'daemon_unreachable' }],
    'GET /api/config': () => [200, { sinks: [], connections: [] }],
    'GET /api/config/file': () => [200, EMPTY],
    'GET /api/config/schema': () => [200, JSON.parse(raw)],
    'POST /api/first-run': () => [200, { sha256: 'a'.repeat(64) }],
  };
  vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    requests.push({ method, path, body: init.body ? JSON.parse(String(init.body)) : undefined });
    const answer = answers[`${method} ${path.split('?')[0]}`];
    const [status, json] = answer ? answer() : [404, { code: 'not_found' }];
    return new Response(json === undefined ? null : JSON.stringify(json), { status });
  });
  vi.useFakeTimers();
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  history.replaceState(null, '', '/');
  session.user = null;
  gateway.reset();
  setLang('en');
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const $ = <T extends Element>(selector: string) => document.querySelector<T>(selector);
const main = () => $('main')!.textContent!.replace(/\s+/g, ' ');
const sent = () => requests.filter((r) => r.path === '/api/first-run');
const button = (name: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === name)!;

async function wait(ms = 50) {
  await vi.advanceTimersByTimeAsync(ms);
  flushSync();
}
async function open(hash: string) {
  history.replaceState(null, '', `/${hash}`);
  app = mount(App, { target: document.body });
  await wait();
  await wait();
}
/** The control with this label in the section with this heading. */
function control(section: string, name: string) {
  const heading = [...document.querySelectorAll('h2')].find((h) => h.textContent!.trim() === section)!;
  const label = [...heading.closest('section')!.querySelectorAll('label')].find(
    (l) => l.textContent!.trim() === name,
  )!;
  return document.getElementById(label.htmlFor) as HTMLInputElement;
}
async function type(section: string, name: string, value: string) {
  const el = control(section, name);
  el.value = value;
  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
  await wait();
}
async function fill() {
  await type('This gateway', 'id', 'edge-01');
  await type('This gateway', 'enterprise', 'example');
  await type('This gateway', 'site', 'demo');
  await type('Broker', 'url', 'mqtt://broker:1883');
}
async function start() {
  button('Start the gateway').click();
  await wait();
}

test('Overview offers an Engineer to set up an empty install', async () => {
  await open('');
  expect($('a[href="#start"]')!.textContent).toBe('Set up this gateway');
});

test('Overview offers nothing when there is a config and the daemon is away', async () => {
  answers['GET /api/config/file'] = () => [200, { ...EMPTY, text: 'a: 1\n', sha256: 'b', reason: null }];
  await open('');
  expect($('a[href="#start"]')).toBeNull();
});

test('Overview tells a Viewer to ask an Engineer, and asks for no file', async () => {
  role = 'viewer';
  await open('');
  expect(main()).toContain('ask an Engineer');
  expect($('a[href="#start"]')).toBeNull();
  expect(requests.filter((r) => r.path === '/api/config/file')).toEqual([]);
});

test('the form sends the presets of the demo with what was typed', async () => {
  await open('#start');
  await fill();
  await start();
  const { node, sink, connection } = sent()[0]!.body;
  expect(node).toEqual({ id: 'edge-01', enterprise: 'example', site: 'demo', hierarchy: ['line', 'asset'] });
  expect(sink).toMatchObject({ id: 'json-uns', type: 'mqtt-json', url: 'mqtt://broker:1883', mqtt_version: '3.1.1' });
  expect(sink.queue).toMatchObject({ overflow: 'drop_oldest', max_bytes: '256MiB', inflight: 32 });
  expect(connection).toMatchObject({ connector: 'sim', asset: 'line1/demo' });
  expect(connection.points.map((p: any) => p.path)).toEqual(['spindle/speed', 'counter/parts', 'door/open']);
});

test('diagnostics stand at their field or in a list, and the input stays', async () => {
  answers['POST /api/first-run'] = () => [
    422,
    {
      code: 'invalid',
      message: 'x',
      diagnostics: [
        { path: 'node.id', line: 2, column: 3, message: 'bad id' },
        { path: 'sinks[0].url', line: 9, column: 3, message: 'bad url' },
        { path: 'connections[0].points[1].address', line: 20, column: 3, message: 'bad address' },
      ],
    },
  ];
  await open('#start');
  await fill();
  await start();
  for (const [section, name, message] of [
    ['This gateway', 'id', 'bad id'],
    ['Broker', 'url', 'bad url'],
  ] as const) {
    const field = control(section, name);
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(field.parentElement!.textContent).toContain(message);
  }
  const listed = [...document.querySelectorAll('form li')].map((li) => li.textContent);
  expect(listed).toEqual(['connections[0].points[1].address: bad address']);
  expect(document.activeElement).toBe($('[role=alert]'));
  expect(control('This gateway', 'id').value).toBe('edge-01');
  await type('This gateway', 'id', 'edge-02');
  expect(control('This gateway', 'id').getAttribute('aria-invalid')).toBeNull();
});

test('leaving asks while something is typed', async () => {
  const confirm = vi.fn(() => false);
  vi.stubGlobal('confirm', confirm);
  await open('#start');
  await type('This gateway', 'site', 'demo');
  location.hash = '#outputs';
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await wait();
  expect(confirm).toHaveBeenCalled();
  expect(control('This gateway', 'site').value).toBe('demo');
});

test('409 says that the gateway is set up and links to Overview', async () => {
  answers['POST /api/first-run'] = () => [409, { code: 'not_empty', message: 'x' }];
  await open('#start');
  await fill();
  await start();
  expect(main()).toContain('already set up');
  expect($('main a[href="#overview"]')).not.toBeNull();
});

test('a gateway with a config shows no form', async () => {
  answers['GET /api/config/file'] = () => [200, { ...EMPTY, text: 'a: 1\n', sha256: 'b', reason: null }];
  await open('#start');
  expect(main()).toContain('already set up');
  expect($('form')).toBeNull();
});

test('a Viewer gets no form', async () => {
  role = 'viewer';
  await open('#start');
  expect(main()).toContain('Ask an Engineer');
  expect($('form')).toBeNull();
});

test('waiting, then late, then the connection once the gateway answers', async () => {
  await open('#start');
  await fill();
  await start();
  expect(main()).toContain('Waiting for the gateway');
  expect(main()).not.toContain('journalctl');
  await wait(30_000);
  expect(main()).toContain('sudo systemctl status heptgond');
  expect(main()).toContain('journalctl -u heptgond');
  expect(location.hash).toBe('#start');
  answers['GET /api/status'] = () => [200, status('allFine')];
  answers['GET /api/events'] = () => [200, { ...events, events: [] }];
  await wait(10_000);
  expect(location.hash).toBe('#connection/sim01');
});

const labels = () =>
  [...$('#start-connection')!.parentElement!.querySelectorAll('label, legend')].map((l) => l.textContent!.trim());
const paths = () =>
  [...document.querySelectorAll<HTMLInputElement>('tbody input.wide[data-cell$=",0"]')].map((i) => i.value);

test('another connector sends its block and none of the simulator points', async () => {
  await open('#start');
  await fill();
  expect(main()).toContain('A simulator');
  await type('First connection', 'connector', 'modbus');
  expect(main()).not.toContain('A simulator');
  expect(main()).toContain('not tried before the gateway runs');
  expect(paths()).toEqual([]);
  await type('First connection', 'host', '10.0.0.5');
  await start();
  const { connection } = sent()[0]!.body;
  expect(connection).toMatchObject({ id: 'sim01', asset: 'line1/demo', connector: 'modbus', modbus: { host: '10.0.0.5' } });
  expect(connection.points).toBeUndefined();
  expect(connection.sim).toBeUndefined();
});

test('what was entered for a connector is there again on return', async () => {
  await open('#start');
  await type('First connection', 'connector', 'modbus');
  await type('First connection', 'host', '10.0.0.5');
  button('Add a point').click();
  await wait();
  await type('First connection', 'connector', 'sim');
  expect(paths()).toEqual(['spindle/speed', 'counter/parts', 'door/open']);
  await type('First connection', 'connector', 'modbus');
  expect(control('First connection', 'host').value).toBe('10.0.0.5');
  expect(paths()).toEqual(['']);
});

test('leaving asks for what was entered for a connector that was left', async () => {
  const confirm = vi.fn(() => false);
  vi.stubGlobal('confirm', confirm);
  await open('#start');
  await type('First connection', 'connector', 'modbus');
  await type('First connection', 'host', '10.0.0.5');
  await type('First connection', 'connector', 'sim');
  location.hash = '#outputs';
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await wait();
  expect(confirm).toHaveBeenCalled();
});

test('no connector offers a secret field, and SNMP is not offered', async () => {
  await open('#start');
  const offered = [...(control('First connection', 'connector') as unknown as HTMLSelectElement).options]
    .map((o) => o.value)
    .filter(Boolean);
  expect(offered).toContain('opcua');
  expect(offered).not.toContain('snmp');
  for (const connector of offered) {
    await type('First connection', 'connector', connector);
    for (const secret of ['password', 'community', 'auth_password', 'priv_password']) {
      expect(labels(), connector).not.toContain(secret);
    }
  }
  await type('First connection', 'connector', 'opcua');
  expect(labels()).toContain('username');
});

test('after a 409 leaving does not ask, and the message has the focus', async () => {
  const confirm = vi.fn(() => false);
  vi.stubGlobal('confirm', confirm);
  answers['POST /api/first-run'] = () => [409, { code: 'not_empty', message: 'x' }];
  await open('#start');
  await fill();
  await start();
  expect(document.activeElement).toBe($('[role=alert]'));
  location.hash = '#outputs';
  window.dispatchEvent(new HashChangeEvent('hashchange'));
  await wait();
  expect(confirm).not.toHaveBeenCalled();
});

test('without TLS Overview asks once and says that the setup needs TLS', async () => {
  answers['GET /api/config/file'] = () => [403, { code: 'tls_required' }];
  await open('');
  await wait(60_000);
  expect(requests.filter((r) => r.path === '/api/config/file')).toHaveLength(1);
  expect(main()).toContain(
    'If this gateway is new, it can be set up here, but only over TLS. Turn on tls for heptgon-ui, then open this page with https.',
  );
  expect($('a[href="#start"]')).toBeNull();
  setLang('id');
  await wait();
  expect(main()).toContain(
    'Jika gateway ini baru, gateway bisa disiapkan di sini, tetapi hanya lewat TLS. Aktifkan tls untuk heptgon-ui, lalu buka halaman ini dengan https.',
  );
});
