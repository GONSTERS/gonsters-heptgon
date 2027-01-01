import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, test } from 'vitest';
import TrendChart from './TrendChart.svelte';

let app: object | undefined;

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
});

const at = (second: number, n: number, gap = false) => ({ t: Date.parse('2026-01-01T10:00:00Z') + second * 1000, n, gap });

test('the chart names the range of what it draws and how long it is', () => {
  const history = {
    seen: '',
    gap: false,
    // The lowest value of all is no longer drawn.
    low: { n: -5, value: '-5' },
    high: { n: 12.5, value: '12.5' },
    points: [at(0, 10), at(60, 12.5), at(90, 11, true)],
  };
  app = mount(TrendChart, { target: document.body, props: { history, lang: 'en' as const } });
  flushSync();
  const text = document.body.textContent!.replace(/\s+/g, ' ');
  expect(text).toContain('12.5');
  expect(text).toContain('10');
  expect(text).not.toContain('-5');
  const time = (second: number) => new Date(at(second, 0).t).toLocaleTimeString('en', { hourCycle: 'h23' });
  expect(text).toContain(time(0));
  expect(text).toContain(time(90));
  // A gap starts a new line.
  expect(document.querySelector('path')!.getAttribute('d')!.match(/M/g)).toHaveLength(2);
  expect(document.querySelector('svg')!.getAttribute('aria-label')).toBeTruthy();
});
