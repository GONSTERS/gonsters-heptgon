import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import type { Status } from '../lib/types';
import Outputs from './Outputs.svelte';

let app: object | undefined;

beforeEach(() => {
  const sinks = [{ id: 'json-uns', url: 'mqtts://uns.plant.example:8883' }];
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ sinks, connections: [] })));
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  gateway.reset();
  setLang('en');
  vi.unstubAllGlobals();
});

const $ = <T extends Element>(selector: string) => document.querySelector<T>(selector);
const words = (e?: Element | null) => e?.textContent?.replace(/\s+/g, ' ').trim();

async function open(name?: Parameters<typeof status>[0], change: (s: Status) => void = () => {}) {
  if (name) {
    const s = status(name);
    change(s);
    gateway.take(s);
  }
  app = mount(Outputs, { target: document.body });
  await new Promise((done) => setTimeout(done, 5));
  flushSync();
}

/** The facts of one output: label and value. */
const facts = (n: number) =>
  Object.fromEntries(
    [...document.querySelectorAll('section')[n]!.querySelectorAll('dl div')].map((row) => [
      words(row.querySelector('dt')),
      words(row.querySelector('dd')),
    ]),
  );

test('each output has its own section with what waits, what was lost and why', async () => {
  await open('brokerDown', (s) => {
    s.sinks[0]!.queue.dropped.size = 4200;
    s.sinks[0]!.rejected = 7;
    s.sinks[0]!.last_error = 'refused\u202e\n';
  });
  expect(words($('h1'))).toBe('Outputs');
  expect([...document.querySelectorAll('h2')].map(words)).toEqual(['json-uns', 'scada-spb']);
  expect(facts(0)).toEqual({
    Status: 'No connection for 3 hours 10 minutes, retrying',
    Broker: 'mqtts://uns.plant.example:8883',
    'Last error': 'refused�␊',
    'Connections made': '1',
    'Values confirmed by the broker': '1,170,000',
    Number: '570,000',
    'Space used': '98 of 256 MiB max_bytes',
    'Oldest value': '3 hours 10 minutes old, kept for 1 day max_age_s',
    'Sending stored values': 'No',
    'Queue full, oldest deleted': '4,200',
    'Refused by the broker': '7',
  });
  // What to do stands beside the output that needs it, and only there.
  expect(words($('section .notice'))).toContain('Check that the broker is running');
  expect(document.querySelectorAll('section .notice')).toHaveLength(1);
  expect(words($('.since'))).toMatch(
    /^Counters start at 0 when the gateway service starts \(last: .*\) and when the config of an output changes\.$/,
  );
});

test('an output that lost nothing says so', async () => {
  await open('allFine');
  const [waiting, lost] = [...document.querySelector('section')!.querySelectorAll('dl')].slice(1, 3);
  expect(words(waiting)).toMatch(/^Number 3 Space used < 0\.1 of 256 MiB max_bytes /);
  expect(words(lost)).toBe('Number 0');
  expect(facts(0)['Status']).toBe('Connected');
  expect(facts(0)['Oldest value']).toBeUndefined();
  expect(facts(0)['Primary host']).toBeUndefined();
});

test('a Sparkplug output shows births, rebirths and its host', async () => {
  await open('awaitingHost', (s) => {
    Object.assign(s.sinks[1]!.sparkplug!, {
      births: 3,
      rebirths_accepted: 2,
      rebirths_rate_limited: 14,
      rebirths_not_ready: 1,
    });
  });
  expect(facts(1)).toMatchObject({
    Status: 'Connected, but nothing is sent',
    'Births sent': '3',
    'Rebirths on request': '2',
    'Rebirth requests refused': '14 too soon after the last one, 1 before the first birth',
    'Primary host': 'Offline primary_host_id',
  });
});

test.each<[string, (s: Status['sinks'][0]) => void, string]>([
  ['online', () => {}, 'Online primary_host_id'],
  ['silent', (s) => Object.assign(s.sparkplug!, { host_online: null, awaiting_host: true }), 'Has not reported yet primary_host_id'],
  ['none', (s) => Object.assign(s.sparkplug!, { host_online: null }), 'Not set primary_host_id'],
  ['cut', (s) => Object.assign(s, { connected: false, sparkplug: { ...s.sparkplug!, host_online: null } }), 'Not known without the broker primary_host_id'],
])('the primary host: %s', async (_, change, expected) => {
  await open('allFine', (s) => change(s.sinks[1]!));
  expect(facts(1)['Primary host']).toBe(expected);
});

test('no outputs, no answer yet, and no answer any more', async () => {
  await open();
  expect(words(document.body)).toBe('Outputs Loading …');
  const s = status('allFine');
  s.sinks = [];
  gateway.take(s);
  flushSync();
  expect(words(document.body)).toContain('No output is set up, so nothing is sent');
  expect(words(document.body)).toContain('/etc/heptgon/heptgon.yaml');
  gateway.take({ ...status('brokerDown'), now: '2026-12-24T07:30:02.000Z' });
  gateway.fail('daemon_unreachable');
  flushSync();
  expect(words($('.notice'))).toContain('The gateway service is not answering');
  expect(document.querySelectorAll('.notice')).toHaveLength(1);
  expect(words($('.seen'))).toMatch(/^Last seen /);
  expect($('section')!.closest('.old')).not.toBeNull();
});

test('everything is there in Indonesian too', async () => {
  setLang('id');
  await open('awaitingHost');
  expect(words($('h1'))).toBe('Tujuan');
  expect(facts(1)['Primary host']).toBe('Offline primary_host_id');
  expect(facts(1)['Ruang terpakai']).toBe('3 dari 256 MiB max_bytes');
});
