import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test } from 'vitest';
import { status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import type { Status } from '../lib/types';
import Outputs from './Outputs.svelte';

let app: object | undefined;

const configure = (primary_host_id: string | null) =>
  (gateway.config = {
    sinks: [
      { id: 'json-uns', type: 'mqtt-json', url: 'mqtts://uns.plant.example:8883', sparkplug: null },
      { id: 'scada-spb', type: 'mqtt-sparkplug', url: 'mqtts://scada.plant.example:8883', sparkplug: { primary_host_id } },
    ],
    connections: [],
  });

beforeEach(() => {
  configure('scada');
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  gateway.reset();
  setLang('en');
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

test('an output that is not MQTT is named by its type and has no broker', async () => {
  const sinks = gateway.config!.sinks;
  gateway.config = {
    ...gateway.config!,
    sinks: [{ ...sinks[0]!, type: 'opcua-server', url: 'opc.tcp://192.0.2.10:4840' }, ...sinks.slice(1)],
  };
  await open('brokerDown', (s) => (s.sinks[0]!.rejected = 7));
  expect(words($('section .soft'))).toBe('OPC UA server');
  expect(facts(0)).toMatchObject({ Address: 'opc.tcp://192.0.2.10:4840', 'Values confirmed': '1,170,000', Refused: '7' });
  expect(Object.keys(facts(0)).join()).not.toContain('broker');
});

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
    'Times connected': '1',
    'Values confirmed by the broker': '1,170,000',
    Number: '570,000',
    'Space used max_bytes': '98 of 256 MiB',
    'Oldest value max_age_s': '3 hours 10 minutes old, deleted after 1 day',
    'Sending stored values': 'No',
    'Queue full, oldest deleted': '4,200',
    'Refused by the broker': '7',
  });
  // What to do stands beside the output that needs it, and only there.
  expect(words($('section .notice'))).toContain('Check that the broker is running');
  expect(document.querySelectorAll('section .notice')).toHaveLength(1);
  expect(words($('.since'))).toMatch(
    /^Counted since the gateway service started \(.*\) or the config of the output last changed\.$/,
  );
});

test('an output that lost nothing says so', async () => {
  await open('allFine');
  const [waiting, lost] = [...document.querySelector('section')!.querySelectorAll('dl')].slice(1, 3);
  expect(words(waiting)).toMatch(/^Number 3 Space used max_bytes < 0\.1 of 256 MiB /);
  expect(words(lost)).toBe('Number 0');
  expect(facts(0)['Status']).toBe('Connected');
  expect(facts(0)['Oldest value max_age_s']).toBeUndefined();
  expect(facts(0)['Primary host primary_host_id']).toBeUndefined();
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
    'Primary host primary_host_id': 'Offline',
  });
});

type Sink = Status['sinks'][0];
const silent = (s: Sink) => (s.sparkplug!.host_online = null);
test.each<[string, string | null | undefined, (s: Sink) => void, string | undefined]>([
  ['online', 'scada', () => {}, 'Online'],
  ['silent', 'scada', (s) => (silent(s), (s.sparkplug!.awaiting_host = true)), 'Has not reported yet'],
  ['none', null, silent, 'Not set'],
  ['none, without a broker', null, (s) => (silent(s), (s.connected = false)), 'Not set'],
  ['without a broker', 'scada', (s) => (silent(s), (s.connected = false)), 'Unknown while the broker is away'],
  ['nobody knows whether one is set', undefined, (s) => (silent(s), (s.connected = false)), undefined],
])('the primary host: %s', async (_, id, change, expected) => {
  if (id === undefined) gateway.config = undefined;
  else configure(id);
  await open('allFine', (s) => change(s.sinks[1]!));
  expect(facts(1)['Primary host primary_host_id']).toBe(expected);
});

test('when the clock of the gateway was set back, no duration is made up', async () => {
  await open('brokerDown', (s) => (s.sinks[0]!.down_since = '2026-12-24T08:00:00.000Z'));
  expect(facts(0).Status).toBe('No connection');
});

test('no outputs, no answer yet, and no answer any more', async () => {
  await open();
  expect(words(document.body)).toBe('Outputs Loading …');
  const s = status('allFine');
  s.sinks = [];
  gateway.take(s);
  flushSync();
  // The gateway starts: the config has outputs that the status does not have yet.
  expect(words(document.body)).not.toContain('No output is set up');
  expect(words(document.body)).toContain('No output is running yet. ');
  gateway.config = { sinks: [], connections: [] };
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
  expect(facts(1)['Primary host primary_host_id']).toBe('Offline');
  expect(facts(1)['Ruang terpakai max_bytes']).toBe('3 dari 256 MiB');
});
