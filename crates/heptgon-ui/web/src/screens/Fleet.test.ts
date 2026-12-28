import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, test, vi } from 'vitest';
import { setLang } from '../lib/prefs.svelte';
import Fleet from './Fleet.svelte';

let app: object | undefined;

afterEach(() => {
  if (app) unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
});

const gateway = (node: string, more: object = {}) => ({
  root: 'e/s',
  node,
  state: 'online',
  reason: null,
  version: '1.3.0',
  ts: null,
  connections: [],
  standby_of: null,
  config_differs: [],
  ...more,
});

test('a standby whose config differs is warned about', async () => {
  setLang('en');
  const answer = {
    enabled: true,
    connected: true,
    gateways: [
      gateway('edge-01'),
      gateway('edge-02', { standby_of: 'edge-01', config_differs: ['sinks', 'connections'] }),
    ],
  };
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify(answer)));
  app = mount(Fleet, { target: document.body });
  await vi.waitFor(() => {
    flushSync();
    expect(document.querySelectorAll('tbody tr')).toHaveLength(2);
  });
  const [active, standby] = [...document.querySelectorAll('tbody tr')].map((r) => r.textContent);
  expect(active).not.toContain('Standby');
  expect(standby).toContain('Standby of edge-01');
  expect(standby).toContain('Config differs from the active gateway: sinks, connections');
});
