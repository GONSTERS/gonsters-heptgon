import { expect, test } from 'vitest';
import { status } from '../fixtures';
import { describe, findings, type Finding } from './health';
import { parts, stateOf } from './parts';
import { Rates } from './rates';
import type { Status } from './types';

const drawn = (s: Status, old = false) => {
  const rates = new Rates();
  const found = findings(s, rates);
  return { found, ...parts(s, found, rates, old) };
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
    // Only some reads fail, but all its points are bad.
    sources: ['filler-01 ok flow', 'oven-02 warn held', 'press-01 ok flow'],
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

test('values flow only from a connection that has some', () => {
  const press = (change: Partial<Status['connections'][0]>) => {
    const s = status('allFine');
    Object.assign(s.connections[2]!, change);
    return looks(s).sources[2]!.replace('press-01 ', '');
  };
  const now = (good: number, uncertain: number, bad: number, unread: number) => ({
    points_now: { good, uncertain, bad, unread },
  });
  expect(press(now(0, 0, 20, 0))).toBe('warn held');
  expect(press(now(1, 0, 19, 0))).toBe('warn flow');
  expect(press(now(0, 1, 19, 0))).toBe('warn flow');
  expect(press(now(0, 20, 0, 0))).toBe('ok flow');
  expect(press(now(0, 0, 0, 20))).toBe('ok held');
  // Some of its reads fail, the others bring values.
  expect(press({ state: 'degraded', ...now(15, 0, 5, 0) })).toBe('warn flow');
  expect(press({ state: 'degraded', ...now(0, 0, 20, 0) })).toBe('warn held');
  // An older daemon only counts since its start.
  expect(press({ points_now: null, samples: { good: 5, uncertain: 0, bad: 0 } })).toBe('ok flow');
  const once = { points_now: null, samples: { good: 5, uncertain: 0, bad: 1 } };
  expect(press(once)).toBe('ok flow');
  expect(press({ state: 'degraded', ...once })).toBe('warn held');
});

test('an older daemon with a bad value since its start: the rate tells whether values flow', () => {
  const after = (state: string, step: number) => {
    const rates = new Rates();
    const s = status('allFine');
    for (let second = 0; second <= 20; second += 2) {
      s.now = new Date(Date.parse(s.now) + 2000).toISOString();
      const samples = { good: 100 + step * second, uncertain: 0, bad: 1 };
      Object.assign(s.connections[2]!, { state, points_now: null, samples });
      rates.add(structuredClone(s));
    }
    return parts(s, findings(s, rates), rates, false).sources[2]!.pipe;
  };
  expect(after('online', 15)).toBe('flow');
  expect(after('degraded', 15)).toBe('flow');
  expect(after('online', 0)).toBe('held');
});

test('an output sends what the machines deliver, or what is stored', () => {
  const s = status('allFine');
  for (const c of s.connections) c.points_now = { good: 0, uncertain: 0, bad: c.points, unread: 0 };
  const rates = new Rates();
  const sent = (depth: number, replaying: boolean) => {
    Object.assign(s.sinks[0]!.queue, { depth, bytes: depth * 200, oldest_age_ms: 600_000, replaying });
    const { outputs, delivers, moves } = parts(s, findings(structuredClone(s), rates), rates, false);
    expect(delivers).toBe(false);
    expect(moves).toBe(outputs[0]!.pipe === 'flow');
    expect(outputs[1]!.pipe).toBe('held');
    return outputs[0]!.pipe;
  };
  expect(sent(0, false)).toBe('held');
  expect(sent(500, false)).toBe('held');
  // Before the trend is known the daemon's word counts, then the trend.
  expect(sent(500, true)).toBe('flow');
  const trend = (step: number) => {
    for (let second = 0; second <= 60; second += 2) {
      s.now = new Date(Date.parse(s.now) + 2000).toISOString();
      sent(9000 + step * second, true);
    }
    return sent(9000 + step * 60, true);
  };
  expect(trend(0)).toBe('held');
  expect(trend(-50)).toBe('flow');
  s.sinks[0]!.connected = false;
  expect(sent(500, true)).toBe('cut');
});

test('a tank that loses values or is too slow is marked, its output is not', () => {
  const s = status('allFine');
  const say = (kind: Finding['kind']) => parts(s, [{ kind, target: 'json-uns' }], new Rates(), false).outputs[0]!;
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
