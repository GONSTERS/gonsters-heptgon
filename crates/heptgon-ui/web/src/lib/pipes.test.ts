import { expect, test } from 'vitest';
import { pipes, type Box } from './pipes';

const box = (left: number, top: number, width = 100, height = 60): Box => ({
  left,
  right: left + width,
  top,
  middle: top + height / 2,
});
const source = (top: number, pipe: 'flow' | 'held' | 'cut' = 'flow', rate: number | null = 20) => ({
  ...box(0, top),
  pipe,
  rate,
});
const broker = (top: number, pipe: 'flow' | 'held' | 'cut' = 'flow') => ({ ...box(500, top), pipe });
const tank = (top: number) => box(200, top, 58, 132);

const looks = (lines: ReturnType<typeof pipes>) => lines.map((l) => l.look).join(' ');

test('everything works: whole pipes from each machine to each output, thicker with more values', () => {
  const lines = pipes(
    [source(0, 'flow', 20), source(70, 'flow', 3), source(140, 'flow', null)],
    [tank(0), tank(150)],
    [broker(20), broker(170)],
  );
  expect(looks(lines)).toBe('pipe pipe pipe pipe pipe pipe pipe pipe');
  expect(lines.slice(0, 3).map((l) => l.width)).toEqual([6, 2.6, 2]);
  expect(lines[0]!.d).toBe('M100 30H150');
  // One pipe collects all machines and reaches every tank.
  expect(lines[3]).toEqual({ d: 'M150 25V221', width: 10, look: 'pipe' });
  expect(lines[4]!.d).toBe('M150 66H200');
  expect(lines[6]!.d).toBe('M258 24H460V50H500');
});

test('a pipe is never wider than the one that collects all', () => {
  expect(pipes([source(0, 'flow', 9000)], [tank(0)], [broker(0)])[0]!.width).toBe(10);
});

test('only the machine that is down is cut, and the cut has a mark', () => {
  const lines = pipes([source(0, 'cut'), source(70)], [tank(0)], [broker(20)]);
  expect(looks(lines)).toBe('dashed mark pipe pipe pipe pipe');
  expect(lines[0]!.d).toBe('M116 30H150');
  expect(lines[1]!.d).toBe('M112 17V43');
});

test('only the output that is down is cut', () => {
  const lines = pipes([source(0)], [tank(0), tank(150)], [broker(20), broker(170, 'cut')]);
  expect(looks(lines)).toBe('pipe pipe pipe pipe pipe dashed mark');
  expect(lines[5]!.d).toBe('M258 174H460V200H478');
  expect(lines[6]!.d).toBe('M487 176V224');
});

test('an output that waits for its host is whole, but nothing flows', () => {
  const lines = pipes([source(0)], [tank(0)], [broker(20, 'held')]);
  expect(looks(lines)).toBe('pipe pipe pipe dashed');
  expect(lines[3]!.d).toMatch(/H500$/);
});

test('when no machine delivers, nothing is drawn as flowing into the tanks', () => {
  expect(looks(pipes([source(0, 'cut')], [tank(0)], [broker(20)]))).toBe('dashed mark dashed dashed pipe');
  const old = pipes([source(0, 'held'), source(70, 'held')], [tank(0)], [broker(20, 'held')]);
  expect(new Set(old.map((l) => l.look))).toEqual(new Set(['dashed']));
});

test('without machines only the outputs are joined, without outputs nothing is', () => {
  expect(looks(pipes([], [tank(0)], [broker(20)]))).toBe('pipe');
  expect(pipes([source(0)], [], [])).toEqual([]);
});
