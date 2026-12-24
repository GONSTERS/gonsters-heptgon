import { expect, test } from 'vitest';
import { status } from '../fixtures';
import { describe, findings, type Finding } from './health';
import { parts, stateOf } from './parts';
import { Rates } from './rates';
import type { Status } from './types';

const drawn = (s: Status, old = false) => {
  const found = findings(s, new Rates());
  return { found, ...parts(s, found, old) };
};
const looks = (s: Status, old = false) => {
  const { sources, outputs } = drawn(s, old);
  return {
    sources: sources.map((p) => `${p.connection.id} ${p.state} ${p.pipe}`),
    tanks: outputs.map((p) => p.tank.state),
    outputs: outputs.map((p) => `${p.sink.id} ${p.state} ${p.pipe}`),
  };
};
const FINE = {
  sources: ['filler-01 ok flow', 'oven-02 ok flow', 'press-01 ok flow'],
  tanks: ['ok', 'ok'],
  outputs: ['json-uns ok flow', 'scada-spb ok flow'],
};

test('each fault marks its own part and no other', () => {
  expect(looks(status('allFine'))).toEqual(FINE);
  expect(looks(status('deviceDown'))).toEqual({
    ...FINE,
    sources: ['filler-01 ok flow', 'oven-02 ok flow', 'press-01 fault cut'],
  });
  expect(looks(status('degraded'))).toEqual({
    ...FINE,
    sources: ['filler-01 ok flow', 'oven-02 warn flow', 'press-01 ok flow'],
  });
  expect(looks(status('brokerDown'))).toEqual({
    ...FINE,
    tanks: ['fault', 'ok'],
    outputs: ['json-uns fault cut', 'scada-spb ok flow'],
  });
  expect(looks(status('awaitingHost'))).toEqual({
    ...FINE,
    tanks: ['ok', 'warn'],
    outputs: ['json-uns ok flow', 'scada-spb warn held'],
  });
});

test('only bad points are a warning, not a cut', () => {
  const s = status('allFine');
  s.connections[2]!.points_now = { good: 0, uncertain: 0, bad: 20, unread: 0 };
  expect(looks(s).sources[2]).toBe('press-01 warn flow');
});

test('a tank that loses values or is too slow is marked, its output is not', () => {
  const s = status('allFine');
  const say = (kind: Finding['kind']) => parts(s, [{ kind, target: 'json-uns' }], false).outputs[0]!;
  expect(say('queue_dropping')).toMatchObject({ state: 'ok', pipe: 'flow', tank: { state: 'fault' } });
  expect(say('queue_waiting')).toMatchObject({ state: 'ok', pipe: 'flow', tank: { state: 'warn' } });
});

test('a connection and an output with the same id do not share their faults', () => {
  const s = status('brokerDown');
  s.connections[0]!.id = 'json-uns';
  expect(looks(s).sources[0]).toBe('json-uns ok flow');
  expect(looks(s).outputs[0]).toBe('json-uns fault cut');
});

test('the picture and the title agree: a mark is drawn exactly when there is a finding', () => {
  for (const name of ['allFine', 'awaitingHost', 'bothDown', 'brokerDown', 'degraded', 'deviceDown'] as const) {
    const s = status(name);
    const { found, sources, outputs } = drawn(s);
    const marked = [...sources.map((p) => p.state), ...outputs.flatMap((p) => [p.state, p.tank.state])];
    const worst = stateOf(found[0]!.kind);
    expect(marked.includes('fault'), name).toBe(worst === 'fault');
    expect(marked.some((m) => m !== 'ok'), name).toBe(worst !== 'ok');
    expect(describe(found[0]!, s, new Rates(), 'en').title).toBeTruthy();
  }
});

test('without an answer of the daemon no pipe is drawn as working', () => {
  for (const name of ['allFine', 'bothDown', 'awaitingHost'] as const) {
    const { sources, outputs } = drawn(status(name), true);
    expect([...sources, ...outputs].map((p) => p.pipe)).toEqual(Array(5).fill('held'));
  }
});

test('a tank shows its level by the byte limit', () => {
  const tank = (change: (q: Status['sinks'][0]['queue']) => void) => {
    const s = status('brokerDown');
    change(s.sinks[0]!.queue);
    return drawn(s).outputs[0]!.tank;
  };
  expect(tank(() => {}).level).toBeCloseTo((98 / 256) * 100);
  // A little is still visible, and too much does not leave the tank.
  expect(tank((q) => (q.bytes = 690)).level).toBe(4);
  expect(tank((q) => (q.bytes = 3e9)).level).toBe(100);
  expect(tank((q) => (q.depth = q.bytes = 0))).toEqual({ state: 'ok', waiting: false, level: 0 });
  // An older daemon does not send the limit.
  expect(tank((q) => (q.max_bytes = 0))).toEqual({ state: 'fault', waiting: true, level: null });
});

test('values that leave at once do not wait', () => {
  const waiting = (change: (s: Status['sinks'][0]) => void) => {
    const s = status('allFine');
    change(s.sinks[1]!);
    return drawn(s).outputs[1]!.tank.waiting;
  };
  expect(waiting(() => {})).toBe(false);
  expect(waiting((s) => (s.queue.oldest_age_ms = 1000))).toBe(true);
  expect(waiting((s) => (s.queue.replaying = true))).toBe(true);
  expect(waiting((s) => (s.connected = false))).toBe(true);
  expect(waiting((s) => (s.sparkplug!.awaiting_host = true))).toBe(true);
});

test('more than 8 connections: failed ones first, the others in their order', () => {
  const s = status('allFine');
  const add = (n: number) => {
    const id = `m-${n}`;
    s.connections.push({ ...structuredClone(s.connections[0]!), id });
  };
  for (let n = 4; n <= 8; n++) add(n);
  const down = s.connections[7]!;
  Object.assign(down, { state: 'retrying', down_since: s.now });
  expect(drawn(s).sources.map((p) => p.connection.id)).toEqual(s.connections.map((c) => c.id));
  expect(drawn(s).more).toBe(0);

  for (let n = 9; n <= 12; n++) add(n);
  s.connections[11]!.state = 'degraded';
  s.connections[10]!.state = 'stopped';
  const { sources, more } = drawn(s);
  expect(sources.map((p) => p.connection.id)).toEqual([
    'm-8',
    'm-11',
    'm-12',
    'filler-01',
    'oven-02',
    'press-01',
    'm-4',
    'm-5',
  ]);
  expect(more).toBe(4);
});
