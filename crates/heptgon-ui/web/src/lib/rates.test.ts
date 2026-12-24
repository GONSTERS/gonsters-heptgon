import { beforeEach, expect, test } from 'vitest';
import { status } from '../fixtures';
import { Rates } from './rates';
import type { Status } from './types';

const MIB = 1024 * 1024;
const START = Date.parse('2026-12-24T07:30:00.000Z');

let rates: Rates;
beforeEach(() => (rates = new Rates()));

/** Adds one answer per `step` seconds, both ends included. */
function run(
  name: Parameters<typeof status>[0],
  from: number,
  to: number,
  change: (s: Status, second: number) => void = () => {},
  step = 2,
) {
  for (let second = from; second <= to; second += step) {
    const s = status(name);
    s.now = new Date(START + second * 1000).toISOString();
    change(s, second);
    rates.add(s);
  }
}

const press = (s: Status) => s.connections[2]!;
const queue = (s: Status) => s.sinks[0]!.queue;

/** The broker is away: 98 of 256 MiB, growing 9,000 bytes per second. */
const growing = (s: Status, second: number) => {
  queue(s).bytes = 98 * MIB + 9000 * second;
  queue(s).oldest_age_ms = 11_400_000 + 1000 * second;
};

test('values per second come from good and uncertain values, once 10 s are known', () => {
  const count = (s: Status, second: number) => {
    press(s).samples = { good: 1000 + 15 * second, uncertain: 5 * second, bad: 7 * second };
  };
  expect(rates.perSecond('press-01')).toBeNull();
  run('allFine', 0, 8, count);
  expect(rates.perSecond('press-01')).toBeNull();
  run('allFine', 10, 10, count);
  expect(rates.perSecond('press-01')).toBeCloseTo(20);
  expect(rates.perSecond('oven-02')).toBe(0);
  expect(rates.perSecond('unknown')).toBeNull();
});

test('the rate follows a change within about a minute', () => {
  run('allFine', 0, 600, (s, second) => (press(s).samples.good = second * 20));
  run('allFine', 602, 664, (s) => (press(s).samples.good = 12_000));
  expect(rates.perSecond('press-01')).toBe(0);
});

test('the rate before an outage is not mixed with the one after it', () => {
  run('allFine', 0, 60, (s, second) => (press(s).samples.good = second * 20));
  run('deviceDown', 62, 64, (s) => (press(s).samples.good = 1200));
  expect(rates.perSecond('press-01')).toBeNull();
});

test('a daemon restart gives no rate instead of a negative one', () => {
  run('allFine', 0, 60, (s, second) => (press(s).samples.good = 1000 + second));
  expect(rates.perSecond('press-01')).toBeCloseTo(1);
  // Found by the epoch, also when a counter is already higher than before.
  run('allFine', 62, 62, (s) => {
    s.epoch = 'other';
    press(s).samples.good = 9000;
  });
  expect(rates.perSecond('press-01')).toBeNull();
  expect(rates.earlier).toBeUndefined();
});

test('a counter that goes backwards starts again, the others go on', () => {
  run('allFine', 0, 60, (s, second) => (press(s).samples.good = 1000 + second));
  run('allFine', 62, 62, (s) => (press(s).samples.good = 5));
  expect(rates.perSecond('press-01')).toBeNull();
  expect(rates.perSecond('oven-02')).toBe(0);
  run('allFine', 64, 72, (s, second) => (press(s).samples.good = 5 + second - 62));
  expect(rates.perSecond('press-01')).toBeCloseTo(1);
});

test('time that goes backwards or jumps starts again, the same answer twice does not', () => {
  run('brokerDown', 0, 60, growing);
  run('brokerDown', 60, 60, growing);
  expect(rates.fullInSeconds('json-uns')).not.toBeNull();
  run('brokerDown', 30, 30, growing);
  expect(rates.fullInSeconds('json-uns')).toBeNull();
  run('brokerDown', 32, 90, growing);
  expect(rates.fullInSeconds('json-uns')).not.toBeNull();
  // The page was in the background for ten minutes.
  run('brokerDown', 690, 690, growing);
  expect(rates.fullInSeconds('json-uns')).toBeNull();
});

test('98 of 256 MiB with 9,000 bytes per second are full in 18,400 s, known after 60 s', () => {
  run('brokerDown', -60, -2, growing);
  expect(rates.fullInSeconds('json-uns')).toBeNull();
  run('brokerDown', 0, 0, growing);
  const seconds = rates.fullInSeconds('json-uns')!;
  expect(Math.abs(seconds - 18_400) / 18_400).toBeLessThan(0.01);
  expect(rates.fullInSeconds('unknown')).toBeNull();
});

test('the age limit counts when it comes first', () => {
  run('brokerDown', -60, 0, (s, second) => {
    growing(s, second);
    queue(s).max_age_s = 14_400;
  });
  expect(rates.fullInSeconds('json-uns')).toBeCloseTo(3000);
});

test('a limit that is 0 or missing does not count', () => {
  run('brokerDown', -60, 0, (s, second) => {
    growing(s, second);
    queue(s).max_bytes = 0;
  });
  expect(rates.fullInSeconds('json-uns')).toBeCloseTo(75_000);
  rates = new Rates();
  run('brokerDown', -60, 0, (s, second) => {
    growing(s, second);
    const old: Partial<Status['sinks'][0]['queue']> = queue(s);
    delete old.max_bytes;
    delete old.max_age_s;
  });
  expect(rates.fullInSeconds('json-uns')).toBeNull();
});

test('a queue that shrinks or stays the same is never full', () => {
  run('brokerDown', 0, 60, (s, second) => (queue(s).bytes = 98 * MIB - 9000 * second));
  expect(rates.fullInSeconds('json-uns')).toBeNull();
  rates = new Rates();
  run('brokerDown', 0, 60);
  expect(rates.fullInSeconds('json-uns')).toBeNull();
});

test('bursts that come and go are no growth, wherever the newest answer falls', () => {
  // A healthy output: every 6 s one read brings 2,000 values, which are gone in the next answer.
  for (const offset of [0, 2, 4]) {
    rates = new Rates();
    run('allFine', -120, 0, (s, second) => {
      const burst = (second + 120 + offset) % 6 === 0;
      Object.assign(queue(s), {
        depth: burst ? 2000 : 0,
        bytes: burst ? 460_000 : 0,
        oldest_age_ms: burst ? 80 : null,
      });
    });
    expect(rates.queue('json-uns')).toMatchObject({ grows: false, falls: false });
    expect(rates.fullInSeconds('json-uns')).toBeNull();
  }
});

test('growth and shrinking are seen through bursts', () => {
  const burst = (second: number) => (second % 6 === 0 ? 100_000 : 0);
  run('brokerDown', -60, 0, (s, second) => {
    growing(s, second);
    queue(s).bytes += burst(second);
  });
  expect(rates.queue('json-uns')).toMatchObject({ grows: true, falls: false });
  expect(rates.fullInSeconds('json-uns')).toBeGreaterThan(17_000);
  expect(rates.fullInSeconds('json-uns')).toBeLessThan(19_000);
  rates = new Rates();
  run('brokerDown', -60, 0, (s, second) => {
    queue(s).bytes -= 9000 * second;
    queue(s).depth = 1000;
  });
  expect(rates.queue('json-uns')).toMatchObject({ grows: false, falls: true });
  // Up and down around one level is neither.
  rates = new Rates();
  run('brokerDown', -60, 0, (s, second) => (queue(s).bytes += burst(second)));
  expect(rates.queue('json-uns')).toMatchObject({ grows: false, falls: false });
});

test('the age limit also comes closer when nothing new arrives', () => {
  const still = (s: Status, second: number) => {
    queue(s).oldest_age_ms = 86_300_000 + 1000 * second;
  };
  run('bothDown', -60, 0, still);
  expect(rates.fullInSeconds('json-uns')).toBeCloseTo(100);
  // Not while the queue shrinks: then the old values are leaving.
  rates = new Rates();
  run('bothDown', -60, 0, (s, second) => {
    still(s, second);
    queue(s).bytes -= 9000 * second;
  });
  expect(rates.fullInSeconds('json-uns')).toBeNull();
});

test('growth of a queue whose values leave within a second does not count', () => {
  const fresh = (ms: number) => (s: Status, second: number) => {
    growing(s, second);
    queue(s).oldest_age_ms = ms;
  };
  run('allFine', -60, 0, fresh(999));
  expect(rates.queue('json-uns')).toMatchObject({ grows: false });
  expect(rates.fullInSeconds('json-uns')).toBeNull();
  rates = new Rates();
  run('allFine', -60, 0, fresh(1000));
  expect(rates.queue('json-uns')).toMatchObject({ grows: true });
  expect(rates.fullInSeconds('json-uns')).not.toBeNull();
});

test('a backlog that becomes shorter is seen through the bursts of the reads', () => {
  // 2,000 values at once every 10 or 5 s, 500 per second leave.
  for (const every of [10, 5]) {
    rates = new Rates();
    for (let second = 0; second <= 300; second += 2.01) {
      run('allFine', second, second, (s) => {
        queue(s).depth = 200_000 + 2000 * Math.floor(second / every) - 500 * second;
        queue(s).bytes = 230 * queue(s).depth;
        queue(s).oldest_age_ms = 900_000 - 100 * second;
      });
      if (second > 62) expect(rates.queue('json-uns'), `${every} ${second}`).toMatchObject({ falls: true });
    }
  }
});

test('what is remembered of a connection is bounded and ends with it', () => {
  const bad = (s: Status, second: number) => (press(s).samples.bad = 60 + second);
  type Change = (s: Status, second: number) => unknown;
  const verdict = (name: Parameters<typeof status>[0], second: number, change?: Change) => {
    run(name, second, second, change);
    const s = status(name);
    change?.(s, second);
    return rates.delivers(press(s));
  };
  expect(verdict('allFine', 0, bad)).toBe('unknown');
  expect(verdict('allFine', 2, bad)).toBe('some');
  // Kept while nothing new is read, also over a time in which the page did not ask.
  expect(verdict('allFine', 4, (s) => (press(s).samples.bad = 62))).toBe('some');
  expect(verdict('allFine', 900, (s) => (press(s).samples.bad = 62))).toBe('some');
  // Gone with a new state, with the connection, and with the epoch.
  const online = (s: Status) => {
    press(s).samples.bad = 82;
    press(s).since = '2026-12-24T07:45:01.000Z';
  };
  expect(verdict('allFine', 902, online)).toBe('unknown');
  expect(verdict('allFine', 904, (s) => (online(s), (press(s).samples.bad = 84)))).toBe('some');
  run('allFine', 906, 906, (s) => s.connections.pop());
  expect(verdict('allFine', 908, (s) => (online(s), (press(s).samples.bad = 84)))).toBe('unknown');
  expect(verdict('allFine', 910, (s) => (online(s), (press(s).samples.bad = 86)))).toBe('some');
  const restarted = (s: Status) => {
    online(s);
    s.epoch = 'other';
    press(s).samples.bad = 88;
  };
  expect(verdict('allFine', 912, restarted)).toBe('unknown');
});

test('growth is not diluted by the time before the broker went away', () => {
  run('allFine', 0, 60);
  run('brokerDown', 62, 120, growing);
  expect(rates.fullInSeconds('json-uns')).toBeNull();
  run('brokerDown', 122, 122, growing);
  expect(rates.fullInSeconds('json-uns')).toBeLessThan(18_500);
});

test('the last error code of an outage is known while a new attempt runs', () => {
  const attempt = (s: Status) => {
    press(s).state = 'connecting';
    press(s).error_code = null;
  };
  run('deviceDown', 0, 2);
  run('deviceDown', 4, 6, attempt);
  expect(rates.lastCode('press-01')).toBe('connect_failed');
  // Another outage.
  run('deviceDown', 8, 8, (s) => {
    attempt(s);
    press(s).down_since = '2026-12-24T07:30:07.000Z';
  });
  expect(rates.lastCode('press-01')).toBeUndefined();
  expect(rates.lastCode('unknown')).toBeUndefined();
});

test('an earlier answer is at most about a minute old and the memory is bounded', () => {
  run('allFine', 0, 6000);
  expect(rates.earlier!.now).toBe(new Date(START + 5_940_000).toISOString());
  // Far more answers than a poll can bring: only the newest 120 stay.
  run('allFine', 6001, 6010, undefined, 0.01);
  expect(Date.parse(rates.earlier!.now)).toBeGreaterThan(START + 6_008_000);
});
