import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, test } from 'vitest';
import type { Field } from '../lib/schema';
import Points from './Points.svelte';

const text = (key: string): Field => ({ key, kind: 'text', required: key !== 'dataset', help: '', secret: false });
const FIELDS = ['path', 'address', 'type', 'dataset'].map(text);

let app: object | undefined;

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
});

function show(start: unknown[] | undefined) {
  const props = $state({
    fields: FIELDS,
    points: start as unknown,
    onchange: (next: unknown[] | undefined) => (props.points = next),
  });
  app = mount(Points, { target: document.body, props });
  flushSync();
  return props;
}

const button = (name: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === name)!;
const headings = () => [...document.querySelectorAll('tr.group th')].map((h) => h.textContent!.trim().replace(/\s+/g, ' '));

function dataset(name: string) {
  const input = document.querySelector<HTMLInputElement>('#points-dataset')!;
  input.value = name;
  input.dispatchEvent(new Event('input', { bubbles: true }));
  button('Add a dataset').click();
  flushSync();
}

test('a dataset is made first, then a point goes into it', () => {
  const props = show(undefined);
  dataset('motor');
  expect(props.points).toBeUndefined();
  expect(headings()[0]).toContain('not saved');
  button('Add a point to motor').click();
  flushSync();
  expect(props.points).toEqual([{ dataset: 'motor', path: '', address: '', type: '' }]);
  expect(headings()).toEqual(['motor Add a point to motor']);
});

test('points are shown by dataset and a new one joins its block', () => {
  const at = (path: string, set?: string) => ({ ...(set ? { dataset: set } : {}), path, address: 'a', type: 'bool' });
  const props = show([at('x', 'tank'), at('free'), at('y', 'motor'), at('z', 'tank')]);
  const paths = () => [...document.querySelectorAll<HTMLInputElement>('tbody input[aria-label^="path"]')].map((i) => i.value);
  expect(paths()).toEqual(['free', 'x', 'z', 'y']);
  expect(headings()).toEqual(['No dataset', 'tank Add a point to tank', 'motor Add a point to motor']);
  button('Add a point to tank').click();
  flushSync();
  expect((props.points as { dataset?: string }[]).map((p) => p.dataset)).toEqual(['tank', undefined, 'motor', 'tank', 'tank']);
  expect(paths()).toEqual(['free', 'x', 'z', '', 'y']);
});

test('a name that cannot be a dataset is refused', () => {
  show(undefined);
  for (const bad of ['', 'a/b', 'a+', '#']) {
    dataset(bad);
    expect(document.querySelector('[role=alert]')!.textContent).toContain('without /');
  }
  dataset('motor');
  dataset('motor');
  expect(document.querySelector('[role=alert]')!.textContent).toContain('already');
  expect(headings()).toHaveLength(1);
});

test('a column is shown when a point has it, and when it is chosen', () => {
  const app_ = () => [...document.querySelectorAll('thead th')].map((th) => th.textContent!.trim());
  const fields = ['path', 'address', 'type', 'unit', 'bit'].map(text);
  const props = $state({
    fields,
    points: [{ path: 'a', address: 'x', type: 'bool', unit: 'C' }] as unknown,
    onchange: () => {},
  });
  app = mount(Points, { target: document.body, props });
  flushSync();
  expect(app_()).toContain('unit');
  expect(app_()).not.toContain('bit');
  button('bit').click();
  button('unit').click();
  flushSync();
  expect(app_()).toContain('bit');
  expect(app_()).not.toContain('unit');
  expect(JSON.parse(localStorage.getItem('heptgon.point-columns')!)).toEqual({ bit: true, unit: false });
  localStorage.clear();
});

test('filter is offered with the other preprocessing, one column for each of its fields', () => {
  const sub = ['of', 'function', 'samples', 'tau_s'].map(text);
  const fields = [...['path', 'address', 'type', 'unit'].map(text), { ...text('filter'), kind: 'object' as const, fields: sub }];
  const props = $state({ fields, points: [{ path: 'a', type: 'float64' }] as unknown, onchange: () => {} });
  app = mount(Points, { target: document.body, props });
  flushSync();
  const first = document.querySelector('.choose fieldset')!;
  expect([...first.querySelectorAll('button')].map((b) => b.textContent!.trim())).toEqual(['filter']);
  button('filter').click();
  flushSync();
  const heads = [...document.querySelectorAll('thead th')].map((th) => th.textContent!.trim());
  expect(heads).toEqual(expect.arrayContaining(['filter.of', 'filter.function', 'filter.samples', 'filter.tau_s']));
  localStorage.clear();
});

test('a script is edited for one point and is not a column', () => {
  const props = show([{ path: 'total', address: '', type: 'float64' }]);
  expect(document.querySelector('thead')!.textContent).not.toContain('script');
  button('Script row 1').click();
  flushSync();
  const code = document.querySelector<HTMLTextAreaElement>('#script-code')!;
  code.value = '1';
  code.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
  expect(props.points).toEqual([{ path: 'total', type: 'float64', script: { inputs: {}, code: '1' } }]);
});
