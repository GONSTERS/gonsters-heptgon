import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { events, status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import type { Config, Status } from '../lib/types';
import Overview from './Overview.svelte';

const START = Date.parse('2026-12-24T07:30:00.000Z');
const CONFIG: Config = {
  sinks: [
    { id: 'json-uns', type: 'mqtt-json', url: 'mqtts://uns.plant.example:8883', sparkplug: null },
    {
      id: 'scada-spb',
      type: 'mqtt-sparkplug',
      url: 'mqtt://scada.plant.example:1883',
      sparkplug: { primary_host_id: null },
    },
  ],
  connections: [
    { id: 'filler-01', connector: 'opcua', asset: 'line1/filler01', points: [] },
    { id: 'oven-02', connector: 's7', asset: 'line1/oven02', points: [] },
    { id: 'press-01', connector: 'modbus', asset: 'line1/press01', points: [] },
  ],
};

let app: object | undefined;

beforeEach(() => {
  gateway.config = CONFIG;
  gateway.takeEvents(events);
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  gateway.reset();
  setLang('en');
});

const $ = <T extends Element>(selector: string) => document.querySelector<T>(selector);
const $$ = (selector: string) => [...document.querySelectorAll(selector)];
const words = (e?: Element | null) => e?.textContent?.replace(/\s+/g, ' ').trim();

async function settle() {
  for (let i = 0; i < 20; i++) await Promise.resolve();
  await new Promise((done) => setTimeout(done, 5));
  flushSync();
}

/** A minute of answers, as the frame gets them. */
function watch(name: Parameters<typeof status>[0], change: (s: Status, second: number) => void = () => {}) {
  for (let second = -60; second <= 0; second += 2) {
    const s = status(name);
    s.now = new Date(START + second * 1000).toISOString();
    s.connections.forEach((c, i) => {
      if (c.state === 'online') c.samples.good += second * [15, 12, 20][i % 3]!;
    });
    change(s, second);
    gateway.take(s);
  }
}

async function open() {
  app = mount(Overview, { target: document.body });
  await settle();
}

/** What needs attention after the first finding: what is said, and where it leads. */
const also = () =>
  $$('.also tbody tr')
    .slice(1)
    .map((tr) => [words(tr.lastElementChild), tr.querySelector('a')!.getAttribute('href')]);

/** How the pipes are drawn: from the machines, the one that collects, into the tanks, to the outputs. */
const pipes = () => $$('#path > svg path').map((p) => p.classList[0]).join(' ');
const nodes = (kind: string) => $$(`.${kind}`).map(words);

test('everything works: no button, no mark, the path with its rates', async () => {
  watch('allFine');
  await open();
  expect(words($('.headline'))).toBe('All values are reaching both outputs');
  expect(words($('.now p.soft'))).toBe(
    '3 connections send 47 values per second. Every value leaves within seconds.',
  );
  expect($('.acts')).toBeNull();
  expect($$('main svg.mark, .top svg.mark, #path svg.mark')).toHaveLength(0);
  expect($$('#path h2').map(words)).toEqual(['Machines', 'Waiting on this gateway', 'Outputs']);
  expect(nodes('src')).toEqual([
    'filler-01 15/s OPC UA line1/filler01',
    'oven-02 12/s S7 line1/oven02',
    'press-01 20/s Modbus line1/press01',
  ]);
  expect(nodes('tank')).toEqual(['Nothing waiting For json-uns', 'Nothing waiting For scada-spb']);
  expect(nodes('dst')).toEqual([
    'json-uns Connected JSON uns.plant.example:8883',
    'scada-spb Connected Sparkplug B scada.plant.example:1883',
  ]);
  expect($$('.src a').map((a) => a.getAttribute('href'))).toEqual([
    '#connection/filler-01',
    '#connection/oven-02',
    '#connection/press-01',
  ]);
  expect($('#path > svg')!.getAttribute('aria-hidden')).toBe('true');
  expect(pipes()).toBe('pipe pipe pipe pipe pipe pipe pipe pipe');
  expect($$('#path .dry')).toHaveLength(0);
});

test('a broker that is away: its output is cut, the tank says how much waits and for how long', async () => {
  watch('brokerDown', (s, second) => (s.sinks[0]!.queue.bytes += 9000 * second));
  await open();
  expect(words($('.headline'))).toBe('Output json-uns has not reached its broker for 3 hours 10 minutes');
  expect($('.headline svg.mark')).not.toBeNull();
  const button = $<HTMLAnchorElement>('.acts a')!;
  expect([words(button), button.getAttribute('href')]).toEqual(['Open Outputs', '#outputs']);
  expect(nodes('dst')[0]).toBe(
    'json-uns No connection JSON uns.plant.example:8883 for 3 hours 10 minutes, retrying',
  );
  expect($$('.dst').map((e) => e.classList.contains('cut'))).toEqual([true, false]);
  expect($$('.src').some((e) => e.classList.contains('cut'))).toBe(false);
  expect(pipes()).toBe('pipe pipe pipe pipe pipe pipe dashed mark pipe');
  expect(nodes('tank')[0]).toMatch(
    /^570,000 values For json-uns 98 of 256 MiB reaches its limit in about 5 hours$/,
  );
  expect($<HTMLElement>('.vat i')!.style.height).toBe('38.28125%');
  setLang('id');
  await settle();
  expect(nodes('tank')[0]).toBe(
    '570.000 nilai Untuk json-uns 98 dari 256 MiB mencapai batasnya dalam sekitar 5 jam',
  );
  expect(nodes('dst')[0]).toMatch(/sudah 3 jam 10 menit, terus mencoba$/);
});

test('a machine that does not answer: its page is one step away', async () => {
  watch('deviceDown');
  await open();
  const button = $<HTMLAnchorElement>('.acts a')!;
  expect([words(button), button.getAttribute('href')]).toEqual(['Open press-01', '#connection/press-01']);
  expect(nodes('src')[2]).toBe('press-01 No answer Modbus line1/press01 for 6 minutes, retrying');
  expect($$('.src').map((e) => e.classList.contains('cut'))).toEqual([false, false, true]);
  // The code is missing during a new attempt; the node must not change its words then.
  const s = status('deviceDown');
  s.now = new Date(START + 2000).toISOString();
  s.connections[2]!.error_code = null;
  gateway.take(s);
  await settle();
  expect(nodes('src')[2]).toContain('No answer');
});

test('further faults are listed below the first, each with its own link', async () => {
  watch('bothDown', (s) => (s.connections[1]!.state = 'degraded'));
  await open();
  expect(words($('.headline'))).toMatch(/^Output json-uns/);
  expect(also()).toEqual([
    ['press-01 has not answered for 6 minutes', '#connection/press-01'],
    ['Some reads from oven-02 are failing', '#connection/oven-02'],
  ]);
  expect(nodes('src')[1]).toContain('oven-02 Some reads fail');
});

test('a long list of faults stays short and leads to the connections', async () => {
  watch('deviceDown', (s) => {
    for (let n = 4; n <= 14; n++) {
      s.connections.push({ ...structuredClone(s.connections[2]!), id: `m-${n}` });
    }
  });
  await open();
  expect(also()).toHaveLength(4);
  expect(also().at(-1)).toEqual(['8 more in Connections', '#connections']);
  expect($$('.src')).toHaveLength(8);
  const more = $('.more')!;
  expect([words(more), more.getAttribute('href')]).toEqual(['and 6 more connections', '#connections']);
});

test('warnings are marked but not cut', async () => {
  watch('allFine', (s) => {
    s.connections[1]!.points_now = { good: 10, uncertain: 0, bad: 2, unread: 0 };
    s.connections[2]!.points_now = { good: 0, uncertain: 0, bad: 20, unread: 0 };
  });
  await open();
  expect(nodes('src').slice(1)).toEqual([
    'oven-02 2 of 12 points not valid S7 line1/oven02',
    'press-01 No valid value Modbus line1/press01',
  ]);
  expect($$('.cut')).toHaveLength(0);
  expect($$('.src.warn svg.mark')).toHaveLength(2);
  // Nothing valid comes from the last one.
  expect(pipes()).toBe('pipe pipe dashed pipe pipe pipe pipe pipe');
});

test('an output that waits for its host is connected, but sends nothing', async () => {
  watch('awaitingHost');
  await open();
  expect(nodes('dst')[1]).toBe(
    'scada-spb Nothing is sent Sparkplug B scada.plant.example:1883 Connected, waiting for its primary host',
  );
  expect($$('.dst')[1]!.className).toMatch(/\bheld\b/);
  expect(nodes('tank')[1]).toMatch(/^14,100 values For scada-spb 3 of 256 MiB/);
});

test('without a known limit there are only numbers', async () => {
  watch('brokerDown', (s) => (s.sinks[0]!.queue.max_bytes = 0));
  await open();
  expect(nodes('tank')[0]).toBe('570,000 values For json-uns 98 MiB');
  expect($('.vat i')).toBeNull();
  expect($('.vat')!.classList.contains('unknown')).toBe(true);
});

test('no connections, no outputs: the path says so and names the config file', async () => {
  gateway.config = { sinks: [], connections: [] };
  watch('allFine', (s) => (s.connections = []));
  await open();
  expect(words($('.headline'))).toBe('No connection is set up, so nothing is read');
  expect(words($('#path'))).toContain('No connection in the config file');
  const s = status('deviceDown');
  s.now = new Date(START + 2000).toISOString();
  s.sinks = [];
  gateway.take(s);
  await settle();
  // The title is about the machine, so the sentence has to stand in the path.
  expect(words($('.headline'))).toMatch(/^press-01/);
  expect(words($('#path'))).toContain('No output in the config file');
});

test('a gateway that starts has not registered its connections and outputs yet', async () => {
  watch('allFine', (s) => (s.connections = s.sinks = []));
  await open();
  expect(words($('.headline'))).toBe('No connection is running yet');
  expect(words($('#path'))).not.toMatch(/config file|Nothing waiting/);
  expect(words($('#path'))).toBe(
    'Machines No connection is running yet Waiting on this gateway Not known yet Outputs No output is running yet',
  );
});

test('when the clock of the gateway was set back, no duration is made up', async () => {
  watch('deviceDown', (s) => (s.connections[2]!.down_since = '2026-12-24T08:00:00.000Z'));
  await open();
  expect(words($('.headline'))).toBe('press-01 is not answering');
  expect(words($('.src.fault'))).toBe('press-01 No answer Modbus line1/press01');
});

test('before the first answer there is a heading and one word, then the same heading goes on', async () => {
  await open();
  const heading = $('h1');
  expect(words(heading)).toBe('Overview');
  expect(words(document.body)).toBe('Overview Loading …');
  watch('allFine');
  await settle();
  expect($('h1')).toBe(heading);
  expect(words($('.headline'))).toBe('All values are reaching both outputs');
});

test('no answer: the last picture stays, grey, with its time, and nothing is drawn as working', async () => {
  watch('bothDown');
  await open();
  gateway.fail('daemon_unreachable');
  await settle();
  expect(words($('.headline'))).toBe('The gateway service is not answering');
  expect($('.acts')).toBeNull();
  expect(words($('.seen'))).toMatch(/^Last seen Dec 24, 2026, \d\d:\d0:00$/);
  expect($('#path')!.closest('.old')).not.toBeNull();
  expect($('#log')!.closest('.old')).not.toBeNull();
  expect(nodes('src')[2]).toContain('press-01 No answer');
  expect($$('.src, .dst').every((e) => e.classList.contains('held'))).toBe(true);
  expect($$('#path .cut')).toHaveLength(0);

  watch('allFine', (s, second) => (s.now = new Date(START + 100_000 + second * 1000).toISOString()));
  await settle();
  expect($('.old')).toBeNull();
  expect($('.seen')).toBeNull();
});

test('no answer from the start: title and what to do, no empty picture', async () => {
  gateway.fail('no_connection');
  await open();
  expect(words($('.headline'))).toBe('No connection to the gateway');
  expect(words($('.now p.soft'))).toContain('Check the network of this device.');
  expect($('#path')).toBeNull();
});

test('a fault of an output is never behind the link to the connections', async () => {
  watch('awaitingHost', (s) => {
    for (const c of s.connections) Object.assign(c, { state: 'retrying', down_since: s.now });
    for (let n = 4; n <= 6; n++) s.connections.push({ ...structuredClone(s.connections[2]!), id: `m-${n}` });
  });
  await open();
  expect(also()).toEqual([
    ['oven-02 is not being read', '#connection/oven-02'],
    ['press-01 is not being read', '#connection/press-01'],
    ['Output scada-spb is waiting for its primary host', '#outputs'],
    ['3 more in Connections', '#connections'],
  ]);

  gateway.reset();
  watch('allFine', (s) => {
    s.sinks = [1, 2, 3, 4, 5, 6].map((n) => ({ ...structuredClone(s.sinks[0]!), id: `o-${n}`, connected: false }));
    s.connections[0]!.state = 'degraded';
  });
  await settle();
  expect(also().slice(3)).toEqual([
    ['2 more in Outputs', '#outputs'],
    ['1 more in Connections', '#connections'],
  ]);
});

const ALL_DOWN = (s: Status) => {
  for (const c of s.connections) {
    Object.assign(c, { state: 'retrying', down_since: '2026-12-24T07:20:00.000Z', error_code: 'timeout' });
    c.points_now = { good: 0, uncertain: 0, bad: c.points, unread: 0 };
  }
};

test('machines that are not drawn count too: the pipe that collects all is not dry', async () => {
  watch('allFine', (s) => {
    ALL_DOWN(s);
    const fine = status('allFine').connections[0]!;
    for (let n = 1; n <= 7; n++) s.connections.push({ ...structuredClone(s.connections[0]!), id: `down-${n}` });
    for (let n = 1; n <= 4; n++) s.connections.push({ ...fine, id: `fine-${n}` });
  });
  await open();
  expect($$('.src.cut')).toHaveLength(8);
  expect(pipes()).toBe(`${'dashed mark '.repeat(8)}pipe pipe pipe pipe pipe`);
  expect($$('#path .dry')).toHaveLength(0);
});

test('all machines are down: nothing flows, on the phone neither', async () => {
  watch('allFine', ALL_DOWN);
  await open();
  expect(pipes()).toBe('dashed mark dashed mark dashed mark dashed dashed dashed dashed dashed');
  // The rail beside each of the three parts, and the tanks.
  expect($$('#path h2.dry, #path ul.dry')).toHaveLength(6);
  expect($$('.tank.dry')).toHaveLength(2);
  expect($$('.dst.held')).toHaveLength(2);
  expect(nodes('dst')[0]).toBe('json-uns Connected JSON uns.plant.example:8883');
});

test('no point has a valid value: nothing flows', async () => {
  watch('allFine', (s) => {
    for (const c of s.connections) c.points_now = { good: 0, uncertain: 0, bad: c.points, unread: 0 };
  });
  await open();
  expect(pipes()).toBe('dashed dashed dashed dashed dashed dashed dashed dashed');
  expect($$('.src.warn.held')).toHaveLength(3);
});

test('no connections: nothing comes out of the tanks', async () => {
  watch('allFine', (s) => (s.connections = []));
  await open();
  expect(pipes()).toBe('dashed dashed');
});

test('stored values still flow out when no machine delivers any more', async () => {
  watch('allFine', (s, second) => {
    ALL_DOWN(s);
    const { queue } = s.sinks[0]!;
    Object.assign(queue, { depth: 9000 - 50 * second, bytes: 2_000_000 - 9000 * second, oldest_age_ms: 600_000, replaying: true });
  });
  await open();
  expect(pipes()).toBe('dashed mark dashed mark dashed mark dashed dashed dashed pipe dashed');
  expect($$('.tank').map((e) => e.classList.contains('dry'))).toEqual([false, true]);
  // The rail is dry beside the machines only.
  expect($$('#path h2').map((e) => e.classList.contains('dry'))).toEqual([true, false, false]);
});

const awaiting = (s: Status) => (s.sinks[1]!.sparkplug!.awaiting_host = true);
const away = (s: Status) => s.sinks.forEach((k) => (k.connected = false));
test.each<[string, (s: Status) => void, string]>([
  ['the only output is down', (s) => (away(s), (s.sinks = [s.sinks[0]!])), 'cut'],
  ['the only output waits for its host', (s) => (awaiting(s), (s.sinks = [s.sinks[1]!])), 'held'],
  ['both outputs are down', away, 'cut cut'],
])('machines deliver, but %s: the rail is dry beside the outputs only', async (_, change, looks) => {
  watch('allFine', change);
  await open();
  const look = (e: Element) => [...e.classList].find((c) => ['cut', 'held', 'flow'].includes(c));
  expect($$('.dst').map(look).join(' ')).toBe(looks);
  expect($$('#path h2').map((e) => e.classList.contains('dry'))).toEqual([false, false, true]);
  expect($$('#path ul').map((e) => e.classList.contains('dry'))).toEqual([false, false, true]);
  expect($$('.tank.dry')).toHaveLength(0);
});

test('a connection whose reads fail says so when no point has a valid value', async () => {
  watch('allFine', (s) => {
    s.connections[0]!.state = s.connections[1]!.state = 'degraded';
    s.connections[1]!.points_now = { good: 0, uncertain: 0, bad: 12, unread: 0 };
  });
  await open();
  expect(nodes('src')[0]).toContain('filler-01 Some reads fail');
  expect(nodes('src')[1]).toContain('oven-02 No valid value');
  expect(pipes()).toMatch(/^pipe dashed pipe /);
});

test('an answer from before a pause of the page is shown as old, without a claim that the gateway is lost', async () => {
  watch('deviceDown');
  await open();
  vi.spyOn(performance, 'now').mockReturnValue(performance.now() + 10_001);
  gateway.checkAge();
  await settle();
  expect(words($('.headline'))).toBe('press-01 has not answered for 6 minutes');
  expect($('.headline')!.closest('.old')).not.toBeNull();
  expect($('#path')!.closest('.old')).not.toBeNull();
  expect(words($('.seen'))).toMatch(/^Last seen /);
  expect(pipes()).not.toMatch(/pipe|mark/);
  gateway.take({ ...status('deviceDown'), now: new Date(START + 60_000).toISOString() });
  await settle();
  expect($('.old')).toBeNull();
  vi.restoreAllMocks();
});

test('the last events, the newest first, with a link to the others', async () => {
  watch('deviceDown');
  const first = events.events[0]!;
  const six = [first, first, ...events.events].map((e, i) => ({ ...e, id: i + 1 }));
  gateway.takeEvents({ ...events, epoch: 'next', events: six });
  await open();
  expect($$('#log tbody tr')).toHaveLength(5);
  expect(words($('#log .what'))).toBe(
    'No answer from press-01. The gateway could not connect to the device.',
  );
  const time = $('#log time')!;
  expect(time.getAttribute('datetime')).toBe('2026-12-24T07:24:00.000Z');
  expect(words(time)).toMatch(/\d\d:24$/);
  expect($('#log a')!.getAttribute('href')).toBe('#activity');
});

test('a tank says in words that values are lost or late', async () => {
  watch('allFine', (s, second) => (s.sinks[0]!.rejected = 100 + second));
  await open();
  expect(words($('.headline'))).toBe('Output json-uns is losing values');
  expect(nodes('tank')[0]).toBe('Nothing waiting For json-uns losing values');
  expect(nodes('dst')[0]).toMatch(/^json-uns Connected /);

  gateway.reset();
  watch('allFine', (s) => (s.sinks[0]!.queue.oldest_age_ms = 20_000));
  await settle();
  expect(words($('.headline'))).toBe('Values are waiting in output json-uns');
  expect(nodes('tank')[0]).toBe('3 values For json-uns < 0.1 of 256 MiB waiting longer than normal');
});
