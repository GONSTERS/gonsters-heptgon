import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, test } from 'vitest';
import ScriptEditor from './ScriptEditor.svelte';

let app: object | undefined;

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
});

function show(start: Record<string, unknown>) {
  const props = $state({
    point: start,
    name: 'total',
    onchange: (next: Record<string, unknown>) => (props.point = next),
    onclose: () => {},
  });
  app = mount(ScriptEditor, { target: document.body, props });
  flushSync();
  return props;
}

const button = (name: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === name)!;
function type(selector: string, value: string) {
  const control = document.querySelector<HTMLInputElement>(selector)!;
  control.value = value;
  control.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
}
const click = (name: string) => {
  button(name).click();
  flushSync();
};

test('the inputs and the code become the script of the point', () => {
  const props = show({ path: 'total', address: '', type: 'float64' });
  type('[aria-label="Name of input 1"]', 'x');
  type('[aria-label="Point of input 1"]', 'line:load');
  type('textarea', 'x * 2');
  expect(props.point).toEqual({ path: 'total', type: 'float64', script: { inputs: { x: 'line:load' }, code: 'x * 2' } });
  click('Add an input');
  type('[aria-label="Name of input 2"]', 'y');
  type('[aria-label="Point of input 2"]', 'temp');
  expect(props.point.script).toEqual({ inputs: { x: 'line:load', y: 'temp' }, code: 'x * 2' });
});

test('a script is shown as it is and can be removed', () => {
  const props = show({ path: 'total', type: 'float64', script: { inputs: { a: 'load' }, code: 'a' } });
  expect(document.querySelector('textarea')!.value).toBe('a');
  expect(document.querySelector<HTMLInputElement>('[aria-label="Point of input 1"]')!.value).toBe('load');
  click('Remove the script');
  expect(props.point).toEqual({ path: 'total', type: 'float64' });
});
