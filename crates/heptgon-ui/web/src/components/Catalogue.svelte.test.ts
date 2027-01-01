import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, test, vi } from 'vitest';
import Catalogue from './Catalogue.svelte';

let app: object | undefined;

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  vi.restoreAllMocks();
});

test('a button downloads the catalogue as the file the server names', async () => {
  const asked: string[] = [];
  vi.stubGlobal('fetch', async (path: string) => {
    asked.push(path);
    return new Response(JSON.stringify({ name: 'uns-catalogue.csv', text: 'data_topic\n' }));
  });
  const saved: string[] = [];
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
    saved.push(this.download);
  });
  app = mount(Catalogue, { target: document.body });
  flushSync();
  [...document.querySelectorAll('button')][0]!.click();
  await vi.waitFor(() => expect(saved).toEqual(['uns-catalogue.csv']));
  expect(asked).toEqual(['/api/catalogue?format=csv']);
});
