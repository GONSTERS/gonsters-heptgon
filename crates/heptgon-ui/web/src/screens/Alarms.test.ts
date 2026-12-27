import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { Alarm } from '../lib/types';
import Alarms from './Alarms.svelte';

const alarm: Alarm = {
  connection: 'press', source: 'Plant', condition: 'TempHigh', message: '<b>hot</b>', severity: 600,
  active: true, acked: null, ts: null, ets: '2026-12-27T08:00:00.000Z',
};
let app: object | undefined;
let answer: Alarm[] = [];

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ alarms: answer })));
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function show(alarms: Alarm[]) {
  answer = alarms;
  app = mount(Alarms, { target: document.body });
  await vi.advanceTimersByTimeAsync(10);
  flushSync();
  return document.body.textContent!;
}

test('an alarm is listed with its state, and its text stays text', async () => {
  const text = await show([alarm]);
  expect(text).toContain('Active');
  expect(text).toContain('<b>hot</b>');
  expect(document.querySelectorAll('tbody tr')).toHaveLength(1);
});

test('without an alarm the screen says where alarms come from', async () => {
  expect(await show([])).toContain('No alarm has been reported');
});
