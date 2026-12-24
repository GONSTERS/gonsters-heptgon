import { expect, test } from 'vitest';
import css from './tokens.css?raw';

type Pair = [light: string, dark: string];
const tokens: Record<string, Pair> = {};
for (const [, name, light, dark] of css.matchAll(/--(\w+):\s*light-dark\((#\w{6}),\s*(#\w{6})\)/g)) {
  tokens[name!] = [light!, dark!];
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5]
    .map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
    .map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4)) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [low, high] = [luminance(a), luminance(b)].sort((x, y) => x - y) as [number, number];
  return (high + 0.05) / (low + 0.05);
}

const pairs = (fronts: string, backs: string, least: number) =>
  fronts.split(' ').flatMap((f) => backs.split(' ').map((b) => [f, b, least] as const));

test.each([
  ...pairs('ink soft act fault warn', 'field plate', 4.5),
  ...pairs('ink act', 'well add del', 4.5),
  ...pairs('onact', 'act', 4.5),
  // Pipes, and the borders of input fields.
  ...pairs('pipe', 'field plate well', 3),
])('%s on %s reaches %d:1 in both themes', (front, back, least) => {
  for (const theme of [0, 1] as const) {
    expect(contrast(tokens[front]![theme], tokens[back]![theme])).toBeGreaterThanOrEqual(least);
  }
});
