import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { events, status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import type { Config, EventPage, Status } from '../lib/types';
import Overview from './Overview.svelte';

const START = Date.parse('2026-12-24T07:30:00.000Z');
const CONFIG: Config = {
  sinks: [
    { id: 'json-uns', url: 'mqtts://uns.plant.example:8883' },
    { id: 'scada-spb', url: 'mqtt://scada.plant.example:1883' },
  ],
  connections: [
    { id: 'filler-01', connector: 'opcua', asset: 'line1/filler01' },
    { id: 'oven-02', connector: 's7', asset: 'line1/oven02' },
    { id: 'press-01', connector: 'modbus', asset: 'line1/press01' },
  ],
};

let app: object | undefined;
let page: EventPage;
let asked: string[];

beforeEach(() => {
  page = structuredClone(events);
  asked = [];
  vi.stubGlobal('fetch', async (path: string) => {
    asked.push(path);
    const after = Number(new URL(path, location.href).searchParams.get('after'));
    const body = path.startsWith('/api/events')
      ? { ...page, events: page.events.filter((e) => e.id > after) }
      : CONFIG;
    return new Response(JSON.stringify(body));
  });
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

const nodes = (kind: string) => $$(`.${kind}`).map(words);

test('everything works: no button, no mark, the path with its rates', async () => {
  watch('allFine');
  await open();
  expect(words($('h1'))).toBe('All values are reaching both outputs');
  expect(words($('.top p'))).toBe(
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
});

test('a broker that is away: its output is cut, the tank says how much waits and for how long', async () => {
  watch('brokerDown', (s, second) => (s.sinks[0]!.queue.bytes += 9000 * second));
  await open();
  expect(words($('h1'))).toBe('Output json-uns has not reached its broker for 3 hours 10 minutes');
  expect($('h1 svg.mark')).not.toBeNull();
  const button = $<HTMLAnchorElement>('.acts a')!;
  expect([words(button), button.getAttribute('href')]).toEqual(['Open Outputs', '#outputs']);
  expect(nodes('dst')[0]).toBe(
    'json-uns No connection JSON uns.plant.example:8883 for 3 hours 10 minutes, retrying',
  );
  expect($$('.dst').map((e) => e.classList.contains('cut'))).toEqual([true, false]);
  expect($$('.src').some((e) => e.classList.contains('cut'))).toBe(false);
  expect(nodes('tank')[0]).toMatch(
    /^570,000 values For json-uns 98 of 256 MiB reaches its limit in about 5 hours$/,
  );
  expect($<HTMLElement>('.vat i')!.style.height).toBe('38.28125%');
  setLang('id');
  await settle();
  expect(nodes('tank')[0]).toBe(
    '570.000 nilai Untuk json-uns 98 dari 256 MiB mencapai batasnya dalam sekitar 5 jam',
  );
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
  expect(words($('h1'))).toMatch(/^Output json-uns/);
  expect($$('.also a').map((a) => [words(a), a.getAttribute('href')])).toEqual([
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
  expect($$('.also li')).toHaveLength(6);
  const last = $$('.also a').at(-1)!;
  expect([words(last), last.getAttribute('href')]).toEqual(['and 6 more', '#connections']);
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
    'oven-02 2 of 12 not valid S7 line1/oven02',
    'press-01 No valid value Modbus line1/press01',
  ]);
  expect($$('.cut')).toHaveLength(0);
  expect($$('.src.warn svg.mark')).toHaveLength(2);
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
  watch('allFine', (s) => (s.connections = []));
  await open();
  expect(words($('h1'))).toBe('No connection is set up, so nothing is read');
  expect(words($('#path'))).toContain('No connection in /etc/heptgon/heptgon.yaml');
  const s = status('deviceDown');
  s.now = new Date(START + 2000).toISOString();
  s.sinks = [];
  gateway.take(s);
  await settle();
  // The title is about the machine, so the sentence has to stand in the path.
  expect(words($('h1'))).toMatch(/^press-01/);
  expect(words($('#path'))).toContain('No output in /etc/heptgon/heptgon.yaml');
});

test('before the first answer there is a heading and one word, then the same heading goes on', async () => {
  await open();
  const heading = $('h1');
  expect(words(heading)).toBe('Overview');
  expect(words(document.body)).toBe('Overview Loading …');
  watch('allFine');
  await settle();
  expect($('h1')).toBe(heading);
  expect(words(heading)).toBe('All values are reaching both outputs');
});

test('no answer: the last picture stays, grey, with its time, and nothing is drawn as working', async () => {
  watch('bothDown');
  await open();
  gateway.fail('daemon_unreachable');
  await settle();
  expect(words($('h1'))).toBe('The gateway service is not answering');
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
  expect(words($('h1'))).toBe('No connection to the gateway');
  expect(words($('.top p'))).toContain('Check the network of this device.');
  expect($('#path')).toBeNull();
});

test('the last events, the newest first, with a link to the others', async () => {
  watch('deviceDown');
  page.events = [page.events[0]!, page.events[0]!, ...page.events].map((e, i) => ({ ...e, id: i + 1 }));
  await open();
  expect($$('#log li')).toHaveLength(5);
  expect(words($('#log li span'))).toBe(
    'No answer from press-01. The gateway could not connect to the device.',
  );
  const time = $('#log time')!;
  expect(time.getAttribute('datetime')).toBe('2026-12-24T07:24:00.000Z');
  expect(words(time)).toMatch(/\d\d:24$/);
  expect($('#log a')!.getAttribute('href')).toBe('#activity');
});

test('new events are asked for by number, and a restart begins again', async () => {
  vi.useFakeTimers();
  try {
    const later = async (ms: number) => {
      await vi.advanceTimersByTimeAsync(ms);
      flushSync();
    };
    watch('allFine');
    app = mount(Overview, { target: document.body });
    await later(10);
    page.events.push({ id: 5, ts: page.now, kind: 'sink', target: 'json-uns', state: 'connected', code: null });
    await later(6000);
    expect(asked).toContain('/api/events?after=4');
    expect(words($('#log li span'))).toBe('Output json-uns is connected to its broker again');
    page = { ...page, epoch: 'next', events: [{ ...page.events[0]!, id: 1 }] };
    await later(12_000);
    expect($$('#log li span').map(words)).toEqual(['Gateway started']);
  } finally {
    vi.useRealTimers();
  }
});

test('a tank says in words that values are lost or late', async () => {
  watch('allFine', (s, second) => (s.sinks[0]!.rejected = 100 + second));
  await open();
  expect(words($('h1'))).toBe('Output json-uns is losing values');
  expect(nodes('tank')[0]).toBe('Nothing waiting For json-uns losing values');
  expect(nodes('dst')[0]).toMatch(/^json-uns Connected /);

  gateway.reset();
  watch('allFine', (s) => (s.sinks[0]!.queue.oldest_age_ms = 20_000));
  await settle();
  expect(words($('h1'))).toBe('Values are waiting in output json-uns');
  expect(nodes('tank')[0]).toBe('3 values For json-uns < 0.1 of 256 MiB waiting longer than normal');
});
