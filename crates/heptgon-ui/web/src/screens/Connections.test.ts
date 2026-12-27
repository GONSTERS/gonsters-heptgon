import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test } from 'vitest';
import { status } from '../fixtures';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import type { Config, Status } from '../lib/types';
import Connections from './Connections.svelte';

const START = Date.parse('2026-12-24T07:30:00.000Z');
const connection = (id: string, connector: string, asset: string) => ({ id, connector, asset, points: [] });
// The daemon reports in the order of the alphabet, the config has its own.
const CONFIG: Config = {
  sinks: [],
  connections: [
    connection('press-01', 'modbus', 'line1/press01'),
    connection('filler-01', 'opcua', 'line1/filler01'),
    connection('oven-02', 'new\u202ekind', 'line1/oven02'),
  ],
};

let app: object | undefined;

beforeEach(() => {
  gateway.config = CONFIG;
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
const cells = () =>
  [...document.querySelectorAll('tbody tr')].map((tr) => [...tr.querySelectorAll('td')].map(words));
const names = () => cells().map((row) => row[0]);

async function settle() {
  await new Promise((done) => setTimeout(done, 5));
  flushSync();
}

async function open(name?: Parameters<typeof status>[0], change: (s: Status) => void = () => {}) {
  if (name) {
    for (let second = -20; second <= 0; second += 2) {
      const s = status(name);
      s.now = new Date(START + second * 1000).toISOString();
      s.connections.forEach((c) => c.state === 'online' && (c.samples.good += second * 20));
      change(s);
      gateway.take(s);
    }
  }
  app = mount(Connections, { target: document.body });
  await settle();
}

async function type(selector: string, value: string) {
  const field = $<HTMLInputElement>(selector)!;
  field.value = value;
  field.dispatchEvent(new Event('input', { bubbles: true }));
  await settle();
}

test('one row for each connection, in the order of the config', async () => {
  await open('deviceDown', (s) => {
    s.connections[1]!.points_now = { good: 6, uncertain: 1, bad: 3, unread: 2 };
  });
  expect(words($('h1'))).toBe('Connections');
  expect(cells()).toEqual([
    ['press-01', 'No answer', 'Modbus', 'line1/press01', 'Points 20 20 not valid', '0/s', expect.stringMatching(/ago$/)],
    ['filler-01', 'Connected', 'OPC UA', 'line1/filler01', 'Points 15', '20/s', 'just now'],
    ['oven-02', '3 of 12 points not valid', 'new�kind', 'line1/oven02', 'Points 12 3 not valid, 1 uncertain, 2 not read yet', '20/s', 'just now'],
  ]);
  expect([...document.querySelectorAll('tbody a')].map((a) => a.getAttribute('href'))).toEqual([
    '#connection/press-01',
    '#connection/filler-01',
    '#connection/oven-02',
  ]);
  // A sign beside the words, only where something is wrong.
  expect([...document.querySelectorAll('tbody tr')].map((tr) => tr.querySelectorAll('svg.mark').length)).toEqual([1, 0, 1]);
  setLang('id');
  await settle();
  expect(cells()[0]!.slice(1, 6)).toEqual(['Tidak menjawab', 'Modbus', 'line1/press01', 'Point 20 20 tidak valid', '0/dtk']);
});

test('only with problems: also uncertain points are one', async () => {
  await open('deviceDown', (s) => {
    s.connections[1]!.points_now = { good: 11, uncertain: 1, bad: 0, unread: 0 };
  });
  const box = $<HTMLInputElement>('[role=switch]')!;
  expect(words(box.closest('label'))).toBe('Only with problems');
  box.click();
  await settle();
  expect(names()).toEqual(['press-01', 'oven-02']);
  gateway.take(status('allFine'));
  await settle();
  expect(cells()).toEqual([]);
  expect(words($('main, body'))).toContain('No connection has a problem.');
  box.click();
  await settle();
  expect(names()).toEqual(['press-01', 'filler-01', 'oven-02']);
});

test('no problem among the connections found is not said of all', async () => {
  const many = status('deviceDown');
  for (let n = 1; n <= 20; n++) many.connections.push({ ...many.connections[0]!, id: `meter-${n}` });
  gateway.take(many);
  await open();
  $<HTMLInputElement>('[role=switch]')!.click();
  await type('input[type=search]', 'meter');
  expect(cells()).toEqual([]);
  expect(words(document.body)).not.toContain('No connection has a problem.');
  expect(words(document.body)).toContain('None of the connections found has a problem.');
  setLang('id');
  await settle();
  expect(words(document.body)).toContain('Tidak ada masalah pada koneksi yang ditemukan.');
  setLang('en');
  await type('input[type=search]', ' ');
  expect(names()).toEqual(['press-01']);
});

test('a search by name, protocol or asset', async () => {
  await open('allFine');
  await type('input[type=search]', 'opc ua');
  expect(names()).toEqual(['filler-01']);
  await type('input[type=search]', 'line1/oven');
  expect(names()).toEqual(['oven-02']);
  await type('input[type=search]', '');
  const many = status('allFine');
  for (let n = 1; n <= 20; n++) many.connections.push({ ...many.connections[0]!, id: `meter-${n}` });
  gateway.take(many);
  await settle();
  expect(names()).toHaveLength(23);
  // Those that are not in the config yet come last.
  expect(names().slice(0, 4)).toEqual(['press-01', 'filler-01', 'oven-02', 'meter-1']);
  await type('input[type=search]', ' METER-1');
  expect(names()).toHaveLength(11);
  await type('input[type=search]', 'nothing');
  expect(words(document.body)).toContain('No connection has this in its name.');
});

test('no connection, no answer yet, and no answer any more', async () => {
  await open();
  expect(words(document.body)).toBe('Connections Loading …');
  const none = status('allFine');
  none.connections = [];
  gateway.take(none);
  await settle();
  // The gateway starts: the config has connections that the status does not have yet.
  expect(words(document.body)).not.toContain('No connection is set up');
  expect(words(document.body)).toContain('No connection is running yet. ');
  gateway.config = { sinks: [], connections: [] };
  await settle();
  expect(words(document.body)).toContain('No connection is set up, so nothing is read. Add one to the config file');
  expect($('table')).toBeNull();
  gateway.take(status('allFine'));
  gateway.fail('daemon_unreachable');
  await settle();
  expect(words($('.notice strong'))).toBe('The gateway service is not answering');
  expect($('table')!.closest('.old')).not.toBeNull();
  expect(words($('.seen'))).toMatch(/^Last seen /);
});

test('names from the config are shown as text', async () => {
  const id = `<img src=x onerror=alert(1)>${'x'.repeat(256)}\u202e`;
  await open('allFine', (s) => (s.connections[0]!.id = id));
  expect($('img')).toBeNull();
  expect(names()[2]).toBe(id.replace('\u202e', '�'));
  expect($('tbody tr:last-child td bdi')).not.toBeNull();
});
