import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, test } from 'vitest';
import { gateway } from '../lib/gateway.svelte';
import Palette from './Palette.svelte';

let app: ReturnType<typeof mount> | undefined;

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  gateway.reset();
  location.hash = '';
});

test('Ctrl+K finds a page, a connection and a point, and Enter goes there', () => {
  gateway.config = {
    sinks: [],
    connections: [{ id: 'press-01', connector: 'sim', asset: 'line1/press01', points: [{ path: 'spindle/speed', topic: null }] }],
  };
  app = mount(Palette, { target: document.body, props: { screens: ['overview', 'assets'] } });
  flushSync();
  const key = (e: EventTarget, init: KeyboardEventInit) => {
    e.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, ...init }));
    flushSync();
  };
  const names = () => [...document.querySelectorAll('[role=option] bdi')].map((b) => b.textContent);
  key(window, { key: 'k', ctrlKey: true });
  // Points only once something is typed.
  expect(names()).toEqual(['Overview', 'Assets', 'press-01']);
  const input = document.querySelector('input')!;
  input.value = 'speed';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
  expect(names()).toEqual(['line1/press01/spindle/speed']);
  key(input, { key: 'Enter' });
  expect(location.hash).toBe('#connection/press-01?q=spindle%2Fspeed');
  expect(names()).toEqual([]);
});
