import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { poll } from './poll';

let hidden = false;
let handle: { stop(): void } | undefined;

function setHidden(value: boolean) {
  hidden = value;
  document.dispatchEvent(new Event('visibilitychange'));
}

beforeEach(() => {
  hidden = false;
  vi.useFakeTimers();
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
});

afterEach(() => {
  handle?.stop();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

/** A call that ends when the test says so. */
function held() {
  const ends: { ok(): void; fail(): void }[] = [];
  const fn = vi.fn(
    () => new Promise<void>((ok, reject) => ends.push({ ok, fail: () => reject(new Error('x')) })),
  );
  return { fn, ends };
}

test('it calls at once, then again after the pause', async () => {
  const fn = vi.fn(async () => {});
  handle = poll(fn, 1000);
  await vi.advanceTimersByTimeAsync(0);
  expect(fn).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(3000);
  expect(fn).toHaveBeenCalledTimes(4);
});

test('calls never overlap, also when the tab becomes visible during one', async () => {
  const { fn, ends } = held();
  handle = poll(fn, 1000);
  await vi.advanceTimersByTimeAsync(60_000);
  setHidden(true);
  setHidden(false);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(fn).toHaveBeenCalledTimes(1);
  ends[0]!.ok();
  await vi.advanceTimersByTimeAsync(999);
  expect(fn).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(fn).toHaveBeenCalledTimes(2);
});

test('it rests in a hidden tab and calls at once when the tab is visible again', async () => {
  const fn = vi.fn(async () => {});
  handle = poll(fn, 1000);
  await vi.advanceTimersByTimeAsync(0);
  setHidden(true);
  await vi.advanceTimersByTimeAsync(600_000);
  expect(fn).toHaveBeenCalledTimes(1);
  setHidden(false);
  expect(fn).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(1000);
  expect(fn).toHaveBeenCalledTimes(3);
});

test('a tab that is hidden from the start waits, and one hidden during a call stops after it', async () => {
  hidden = true;
  const { fn, ends } = held();
  handle = poll(fn, 1000);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(fn).not.toHaveBeenCalled();
  setHidden(false);
  expect(fn).toHaveBeenCalledTimes(1);
  setHidden(true);
  ends[0]!.ok();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(fn).toHaveBeenCalledTimes(1);
  setHidden(false);
  expect(fn).toHaveBeenCalledTimes(2);
});

test('errors double the pause up to 10 s, a success ends that', async () => {
  let fail = true;
  const times: number[] = [];
  handle = poll(async () => {
    times.push(Date.now());
    if (fail) throw new Error('x');
  }, 2000);
  await vi.advanceTimersByTimeAsync(0);
  await vi.advanceTimersByTimeAsync(4000 + 8000 + 10_000 + 10_000);
  const pauses = () => times.slice(1).map((time, i) => time - times[i]!);
  expect(pauses()).toEqual([4000, 8000, 10_000, 10_000]);
  fail = false;
  await vi.advanceTimersByTimeAsync(10_000 + 2000);
  expect(pauses().slice(4)).toEqual([10_000, 2000]);
});

test('a pause longer than 10 s does not become shorter after an error', async () => {
  const fn = vi.fn(async () => {
    throw new Error('x');
  });
  handle = poll(fn, 30_000);
  await vi.advanceTimersByTimeAsync(29_999);
  expect(fn).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(fn).toHaveBeenCalledTimes(2);
});

test('stop is final: during a call, during a pause, and for a tab that becomes visible', async () => {
  for (const end of ['ok', 'fail'] as const) {
    const { fn, ends } = held();
    const running = poll(fn, 1000);
    await vi.advanceTimersByTimeAsync(0);
    running.stop();
    ends[0]![end]();
    await vi.advanceTimersByTimeAsync(60_000);
    setHidden(true);
    setHidden(false);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(fn, end).toHaveBeenCalledTimes(1);
  }
  const fn = vi.fn(async () => {});
  poll(fn, 1000).stop();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(fn).not.toHaveBeenCalled();
});
