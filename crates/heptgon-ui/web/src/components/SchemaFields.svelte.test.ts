import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, test } from 'vitest';
import { setLang } from '../lib/prefs.svelte';
import type { Field } from '../lib/schema';
import SchemaFields from './SchemaFields.svelte';

const FIELDS: Field[] = [
  { key: 'id', kind: 'text', required: true, help: '' },
  { key: 'port', kind: 'number', required: false, help: 'Default 502.', integer: true, min: 0, max: 65535 },
  { key: 'retain', kind: 'bool', required: false, help: '' },
  { key: 'mode', kind: 'choice', required: false, help: '', choices: ['a', 'b'] },
  { key: 'hierarchy', kind: 'list', required: false, help: '' },
  { key: 'params', kind: 'object', required: false, help: '' },
  {
    key: 'sim',
    kind: 'object',
    required: false,
    help: '',
    fields: [{ key: 'seed', kind: 'number', required: false, help: '', integer: true, min: 0 }],
  },
  { key: 'points', kind: 'list', required: false, help: '', fields: [] },
];

let app: object | undefined;
afterEach(() => {
  if (app) unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  setLang('en');
});

function show(start: Record<string, unknown>) {
  let value = $state.raw(start);
  app = mount(SchemaFields, {
    target: document.body,
    props: {
      fields: FIELDS,
      get value() {
        return value;
      },
      onchange: (v: Record<string, unknown>) => (value = v),
    },
  });
  flushSync();
  return () => value;
}

function control(name: string, root: ParentNode = document) {
  const label = [...root.querySelectorAll('label')].find((l) => l.textContent!.trim() === name)!;
  return document.getElementById(label.htmlFor) as HTMLInputElement;
}
function type(name: string, text: string) {
  const el = control(name);
  el.value = text;
  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
  flushSync();
}
const described = (el: Element) =>
  (el.getAttribute('aria-describedby') ?? '')
    .split(' ')
    .filter(Boolean)
    .map((id) => document.getElementById(id)!.textContent!.trim());
const click = (text: string) => {
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === text)!.click();
  flushSync();
};

test('a number stays a number, a text stays a text, unknown keys stay', () => {
  const value = show({ extra: { x: 1 }, id: '007', port: 502 });
  expect(control('id').value).toBe('007');
  type('port', ' 1502 ');
  expect(value()).toEqual({ extra: { x: 1 }, id: '007', port: 1502 });
  type('id', '0010');
  expect(value().id).toBe('0010');
  expect(Object.keys(value())).toEqual(['extra', 'id', 'port']);
});

test('an emptied field is left out', () => {
  const value = show({ id: 'a', port: 1, retain: true, mode: 'b', hierarchy: ['x'], sim: { seed: 1 } });
  for (const name of ['port', 'retain', 'mode', 'hierarchy', 'seed']) type(name, '');
  expect(value()).toEqual({ id: 'a' });
});

test('yes or no, a choice and a list keep their types', () => {
  const value = show({ id: 'a', mode: 'other' });
  expect(control('mode').value).toBe('other');
  type('retain', 'false');
  type('mode', 'a');
  type('hierarchy', 'area\n\nline 1\n');
  type('seed', '7');
  expect(value()).toEqual({
    id: 'a',
    retain: false,
    mode: 'a',
    hierarchy: ['area', 'line 1'],
    sim: { seed: 7 },
  });
});

test('a map keeps its keys, takes new ones and drops removed ones', () => {
  const value = show({ id: 'a', params: { n: '1' } });
  type('n', '02');
  type('New name', 'm');
  click('Add');
  expect(value().params).toEqual({ n: '02', m: '' });
  type('New name', 'm');
  click('Add');
  expect(described(control('New name'))).toContain('This name is in the list already.');
  click('Remove n');
  click('Remove m');
  expect(value()).toEqual({ id: 'a' });
});

test('labels, help and errors are tied to the inputs', () => {
  const value = show({});
  const id = control('id');
  expect(id.required).toBe(true);
  expect(id.getAttribute('aria-invalid')).toBe('true');
  expect(described(id)).toEqual(['Required.']);
  expect(described(control('port'))).toEqual(['Default 502.']);
  for (const [typed, message] of [
    ['abc', 'Enter a number.'],
    ['1.5', 'Enter a whole number.'],
    ['70000', 'Enter a number from 0 to 65535.'],
  ] as const) {
    type('port', typed);
    expect(control('port').value).toBe(typed);
    expect(control('port').getAttribute('aria-invalid')).toBe('true');
    expect(described(control('port'))).toEqual(['Default 502.', message]);
  }
  // What cannot be a number is passed on as typed, so that the check refuses it.
  type('port', 'abc');
  expect(value().port).toBe('abc');
  type('seed', '99999999999999999999');
  expect(value().sim).toEqual({ seed: '99999999999999999999' });
  expect(described(control('seed'))).toEqual(['This number is too large for the form. Edit it in Config.']);
  setLang('id');
  flushSync();
  expect(described(id)).toEqual(['Wajib diisi.']);
});

test('a nested block is a named group, and points are not shown here', () => {
  show({});
  expect([...document.querySelectorAll('legend')].map((l) => l.textContent!.trim())).toEqual([
    'params',
    'sim',
  ]);
  expect(document.body.textContent).not.toContain('points');
});

test('a yes or no value that is neither is shown and kept as written', () => {
  const value = show({ id: 'a', retain: 'yes' });
  const select = control('retain') as unknown as HTMLSelectElement;
  expect([...select.options].map((o) => o.textContent!.trim())).toEqual(['–', 'Yes', 'No', 'yes']);
  expect(select.value).toBe('yes');
  type('retain', 'true');
  expect(value().retain).toBe(true);
  type('retain', '');
  unmount(app!);
  const other = show({ id: 'a', retain: 'True' });
  type('retain', 'True');
  expect(other().retain).toBe('True');
});

test('a large number is fine in a field that is not for whole numbers', () => {
  let got: unknown;
  app = mount(SchemaFields, {
    target: document.body,
    props: {
      fields: [{ key: 'abs', kind: 'number', required: false, help: '', integer: false }],
      value: {},
      onchange: (v: Record<string, unknown>) => (got = v),
    },
  });
  flushSync();
  type('abs', '1e20');
  expect(got).toEqual({ abs: 1e20 });
});

test('the focus moves to the new name of the map after an entry is removed', () => {
  show({ id: 'a', params: { n: '1' } });
  click('Remove n');
  expect(document.activeElement).toBe(control('New name'));
});

test('numeric text as the file has it is shown without an error', () => {
  for (const [port, seed] of [['5.0', '18446744073709551615'], ['1_000', '007'], ['0x10', '+1']]) {
    const value = show({ id: 'a', port, sim: { seed } });
    expect(control('port').getAttribute('aria-invalid'), port).toBeNull();
    expect(control('seed').getAttribute('aria-invalid'), seed).toBeNull();
    expect(value()).toEqual({ id: 'a', port, sim: { seed } });
    unmount(app!);
    document.body.innerHTML = '';
  }
  show({ id: 'a', port: '70_000' });
  expect(described(control('port'))).toContain('Enter a number from 0 to 65535.');
});

test('a literal password in a secret field is masked, a reference is not', () => {
  app = mount(SchemaFields, {
    target: document.body,
    props: {
      fields: [{ key: 'password', kind: 'text', required: false, help: '', secret: true }],
      value: { password: 'hunter2' },
      onchange: () => {},
    },
  });
  flushSync();
  const input = control('password');
  expect(input.type).toBe('password');
  expect(input.getAttribute('autocomplete')).toBe('new-password');
  const typed = (text: string, event = 'input') => {
    input.value = text;
    input.dispatchEvent(new Event(event, { bubbles: true }));
    flushSync();
    return input.type;
  };
  expect(typed('')).toBe('text');
  expect(typed('${env:PW}')).toBe('text');
  expect(typed('${env:PW}', 'change')).toBe('text');
  expect(typed('pa${x}')).toBe('password');
  expect(typed('${half', 'change')).toBe('password');
});

test('a text with line breaks gets a text area, also in a map', () => {
  const value = show({ id: 'a\nb', params: { n: '1\n2' } });
  for (const name of ['id', 'n']) expect(control(name).tagName, name).toBe('TEXTAREA');
  type('id', 'a\nc');
  type('n', '1\n3');
  expect(value()).toEqual({ id: 'a\nc', params: { n: '1\n3' } });
});

test('an error that appears is announced', () => {
  show({ id: 'a' });
  const region = control('port').parentElement!.querySelector('[aria-live="polite"]')!;
  expect(region.textContent).toBe('');
  type('port', 'abc');
  expect(region.textContent).toBe('Enter a number.');
});
