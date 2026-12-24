import { expect, test } from 'vitest';
import troubleshooting from '../../../../../docs/troubleshooting.md?raw';
import { status } from '../fixtures';
import { daemonDown, describe, explain, findings, type Finding } from './health';
import { tables } from './i18n';
import { Rates } from './rates';
import type { Config, Status } from './types';

const START = Date.parse('2026-12-24T07:30:00.000Z');
type Change = (s: Status, second: number) => void;

function at(name: Parameters<typeof status>[0], second: number, change: Change = () => {}) {
  const s = status(name);
  s.now = new Date(START + second * 1000).toISOString();
  change(s, second);
  return s;
}

/** What a screen would show after a minute of answers, or less: the worst finding first. */
function shown(name: Parameters<typeof status>[0], change?: Change, from = -60) {
  const rates = new Rates();
  let now = at(name, from, change);
  let found = findings(now, rates);
  for (let second = from + 2; second <= 0; second += 2) {
    now = at(name, second, change);
    found = findings(now, rates);
  }
  const say = (f: Finding) => [describe(f, now, rates, 'en'), describe(f, now, rates, 'id')] as const;
  return { found, texts: found.map(say), kinds: found.map((f) => f.kind) };
}

const press = (s: Status) => s.connections[2]!;
const json = (s: Status) => s.sinks[0]!;
/** 50 values per second in all. */
const flowing: Change = (s, second) => {
  s.connections.forEach((c, i) => (c.samples.good += second * [15, 15, 20][i]!));
};
const growing: Change = (s, second) => {
  json(s).queue.bytes += 9000 * second;
  json(s).queue.oldest_age_ms! += 1000 * second;
};

test('ok: everything arrives', () => {
  const { found, texts } = shown('allFine', flowing);
  expect(found).toEqual([{ kind: 'ok' }]);
  expect(texts[0]).toEqual([
    {
      title: 'All values are reaching both outputs',
      text: '3 connections send 50 values per second. Every value leaves within seconds.',
    },
    {
      title: 'Semua nilai sampai ke kedua tujuan',
      text: '3 koneksi mengirim 50 nilai per detik. Setiap nilai terkirim dalam hitungan detik.',
    },
  ]);
});

test('ok: counts are right in one and in many, and an unknown rate is left out', () => {
  const one = shown('allFine', (s, second) => {
    s.connections.splice(1);
    s.sinks.splice(1);
    s.connections[0]!.samples.good += second;
  });
  expect(one.texts[0]![0].title).toBe('All values are reaching the output');
  expect(one.texts[0]![0].text).toMatch(/^1 connection sends 1 value per second\. /);
  const three = shown('allFine', (s) => s.sinks.push({ ...json(s), id: 'third' }));
  expect(three.texts[0]![0].title).toBe('All values are reaching all 3 outputs');
  const now = at('allFine', 0);
  expect(describe({ kind: 'ok' }, now, new Rates(), 'en').text).toMatch(/^3 connections are working\. /);
});

/** Three hours of values that the output still has to send. */
const backlog =
  (bytes: number, more: object = {}): Change =>
  (s, second) => {
    Object.assign(json(s).queue, {
      replaying: true,
      depth: 120_000 + (bytes / 230) * second,
      bytes: 28_000_000 + bytes * second,
      oldest_age_ms: 11_400_000,
      ...more,
    });
  };

test('ok: only a backlog that gets shorter is catching up', () => {
  const { found, texts } = shown('allFine', backlog(-230_000));
  expect(found).toEqual([{ kind: 'ok' }]);
  expect(texts[0]).toEqual([
    {
      title: 'Output json-uns is catching up',
      text: 'It is sending 120,000 stored values. The oldest value is from 3 hours 10 minutes ago. The queue is getting shorter, you do not need to do anything. 3 connections are working.',
    },
    {
      title: 'Tujuan json-uns sedang mengejar nilai yang tertunda',
      text: '120.000 nilai tersimpan sedang dikirim. Nilai tertua dari 3 jam 10 menit yang lalu. Antrean makin pendek, Anda tidak perlu melakukan apa-apa. 3 koneksi berfungsi.',
    },
  ]);
});

test('ok: in the first minute nobody knows yet whether a backlog gets shorter', () => {
  for (const bytes of [-230_000, 0, 1000]) {
    const { found, texts } = shown('allFine', backlog(bytes), -58);
    expect(found).toEqual([{ kind: 'ok' }]);
    expect(texts[0]).toEqual([
      {
        title: 'Output json-uns is sending stored values',
        text: 'It is sending 120,000 stored values. The oldest value is from 3 hours 10 minutes ago. 3 connections are working.',
      },
      {
        title: 'Tujuan json-uns sedang mengirim nilai tersimpan',
        text: '120.000 nilai tersimpan sedang dikirim. Nilai tertua dari 3 jam 10 menit yang lalu. 3 koneksi berfungsi.',
      },
    ]);
  }
  // It gets shorter, but its oldest values come closer to the age limit.
  const ageing = shown('allFine', (s, second) =>
    backlog(-230_000, { oldest_age_ms: 11_400_000 + 500 * second })(s, second),
  );
  expect(ageing.texts[0]![0].title).toBe('Output json-uns is sending stored values');
});

test('queue_waiting: a backlog that grows or stays is not catching up', () => {
  // The limit is almost two days away.
  const { found, texts } = shown('allFine', backlog(1000));
  expect(found).toEqual([{ kind: 'queue_waiting', target: 'json-uns' }]);
  expect(texts[0]).toEqual([
    {
      title: 'Output json-uns sends more slowly than values arrive',
      text: '120,000 values are waiting. The oldest value is from 3 hours 10 minutes ago. At this rate the queue reaches its limit in about 2 days; after that, values are lost. The broker is connected. If this goes on, check the network to it and how busy it is.',
    },
    {
      title: 'Tujuan json-uns mengirim lebih lambat dari nilai yang masuk',
      text: '120.000 nilai menunggu. Nilai tertua dari 3 jam 10 menit yang lalu. Dengan laju ini antrean mencapai batasnya dalam sekitar 2 hari; setelah itu ada nilai yang hilang. Broker tersambung. Kalau ini berlanjut, periksa jaringan ke broker dan apakah broker terlalu sibuk.',
    },
  ]);
  const flat = shown('allFine', backlog(0));
  expect(flat.kinds).toEqual(['queue_waiting']);
  expect(flat.texts[0]![0].title).toBe('Values are waiting in output json-uns');
  // One byte per second is no growth that anybody has to plan for.
  const almost = shown('allFine', backlog(1)).texts[0]![0];
  expect(almost.title).toBe('Values are waiting in output json-uns');
  expect(almost.text).not.toContain('limit');
});

test('queue_waiting: a broker that takes no more values is seen at once', () => {
  const change: Change = (s) => Object.assign(json(s).queue, { depth: 32, oldest_age_ms: 7_200_000 });
  for (const from of [0, -60]) {
    const { found, texts } = shown('allFine', change, from);
    expect(found).toEqual([{ kind: 'queue_waiting', target: 'json-uns' }]);
    expect(texts[0]).toEqual([
      {
        title: 'Values are waiting in output json-uns',
        text: '32 values are waiting. The oldest value is from 2 hours ago. The broker is connected. If this goes on, check the network to it and how busy it is.',
      },
      {
        title: 'Nilai menunggu di tujuan json-uns',
        text: '32 nilai menunggu. Nilai tertua dari 2 jam yang lalu. Broker tersambung. Kalau ini berlanjut, periksa jaringan ke broker dan apakah broker terlalu sibuk.',
      },
    ]);
  }
  const short = shown('allFine', (s) => Object.assign(json(s).queue, { depth: 1, oldest_age_ms: 10_000 }));
  expect(short.texts[0]![0].text).toMatch(/^1 value is waiting\. The broker is connected\./);
  const prompt = shown('allFine', (s) => (json(s).queue.oldest_age_ms = 9_999));
  expect(prompt.kinds).toEqual(['ok']);
  // It is listed beside other faults.
  expect(shown('degraded', change).kinds).toEqual(['connection_degraded', 'queue_waiting']);
});

test('queue_waiting: growth counts before values are old, bursts do not', () => {
  const grows = shown('allFine', (s, second) => {
    json(s).queue.bytes = 98 * 1024 * 1024 + 9000 * second;
    json(s).queue.oldest_age_ms = 5000 + 50 * second;
  });
  expect(grows.kinds).toEqual(['queue_waiting']);
  expect(grows.texts[0]![0].text).toContain('reaches its limit in about 5 hours');
  for (const offset of [0, 2, 4]) {
    const healthy = shown('allFine', (s, second) => {
      flowing(s, second);
      if ((second + 60 + offset) % 6 === 0) {
        Object.assign(json(s).queue, { depth: 2000, bytes: 460_000, oldest_age_ms: 80 });
      }
    });
    expect(healthy.texts[0]![0].title).toBe('All values are reaching both outputs');
  }
});

/** For tests with many thousand answers, on a slow machine. */
const SLOW = { timeout: 60_000 };

/** Pseudo-random numbers from 0 to 1, the same in each run (mulberry32). */
function random(seed: number) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4_294_967_296;
  };
}

test('queue_waiting: two hours of read bursts never look like growth', SLOW, () => {
  // Every read is sent before the next one, but the polls drift slowly along the read cycle.
  for (const [values, every, sent, low, high] of [
    [2000, 1, 0.3, 5, 15],
    [5000, 2, 1, 10, 40],
  ] as const) {
    const next = random(values);
    const rates = new Rates();
    const wrong: string[] = [];
    for (let second = 0; second < 7200; second += 2 + (low + (high - low) * next()) / 1000) {
      const now = at('allFine', second, (s) => {
        const phase = second % every;
        const depth = phase < sent ? Math.ceil(values * (1 - phase / sent)) : 0;
        Object.assign(json(s).queue, {
          depth,
          bytes: 230 * depth,
          oldest_age_ms: depth ? Math.floor(phase * 1000) : null,
        });
      });
      const found = findings(now, rates);
      const { title } = describe(found[0]!, now, rates, 'en');
      if (title !== 'All values are reaching both outputs') wrong.push(`${second}: ${title}`);
    }
    expect(wrong).toEqual([]);
  }
});

test('ok: a normal recovery is catching up until its end', () => {
  // 2,000 values at once every 10 or 5 s, 500 per second leave.
  for (const every of [10, 5]) {
    const rates = new Rates();
    const titles = new Set<string>();
    let depth = 1;
    for (let second = 0; depth > 0; second += 2.01) {
      const sent = 500 * second;
      depth = 60_000 + 2000 * Math.floor(second / every) - sent;
      if (depth <= 0) break;
      // The first 60,000 values are from the time before, read at the same pace.
      const read = (Math.floor(sent / 2000) - 30) * every;
      const now = at('allFine', second, (s) => {
        const oldest_age_ms = Math.max(0, second - read) * 1000;
        // The daemon calls only the values from before the connection a replay.
        Object.assign(json(s).queue, { replaying: sent < 60_000, depth, bytes: 230 * depth, oldest_age_ms });
      });
      const [first] = findings(now, rates);
      if (second > 62) expect(first, `${every} ${second}`).toEqual({ kind: 'ok' });
      if (second > 62 && json(now).queue.oldest_age_ms! >= 10_000) {
        titles.add(describe(first!, now, rates, 'en').title);
      }
    }
    expect([...titles], `${every}`).toEqual(['Output json-uns is catching up']);
  }
});

test('ok: a queue that gets shorter after the replay is still catching up', () => {
  const { found, texts } = shown('allFine', (s, second) =>
    Object.assign(json(s).queue, {
      depth: 5000 - 100 * second,
      bytes: 230 * (5000 - 100 * second),
      oldest_age_ms: 180_000 - 1000 * second,
    }),
  );
  expect(found).toEqual([{ kind: 'ok' }]);
  expect(texts[0]![0].title).toBe('Output json-uns is catching up');
  expect(texts[0]![0].text).toMatch(/^It is sending 5,000 stored values\. The oldest value is from 3 minutes ago\./);
});

test('ok: without connections or outputs nothing is said to arrive', () => {
  const titles = (change: Change, config?: Config) =>
    (['en', 'id'] as const).map(
      (lang) => describe({ kind: 'ok' }, at('allFine', 0, change), new Rates(), lang, false, config).title,
    );
  const none: Change = (s) => (s.connections = []);
  const mute: Change = (s) => (s.sinks = []);
  const empty = { sinks: [], connections: [] };
  expect(titles(none, empty)).toEqual([
    'No connection is set up, so nothing is read',
    'Belum ada koneksi, jadi tidak ada yang dibaca',
  ]);
  expect(titles(mute, empty)).toEqual([
    'No output is set up, so nothing is sent',
    'Belum ada tujuan, jadi tidak ada yang dikirim',
  ]);
  // The gateway answers before it has registered them. Without a config nobody knows.
  const full: Config = {
    sinks: [{ id: 'a', type: 'mqtt-json', url: '', sparkplug: null }],
    connections: [{ id: 'b', connector: 'sim', asset: 'c', points: [] }],
  };
  for (const config of [full, undefined]) {
    expect(titles(none, config)).toEqual(['No connection is running yet', 'Belum ada koneksi yang berjalan']);
    expect(titles(mute, config)).toEqual(['No output is running yet', 'Belum ada tujuan yang berjalan']);
  }
});

test('sink_down: since when, what is stored, how long that works, what to check', () => {
  const { found, texts } = shown('brokerDown', growing);
  expect(found).toEqual([
    { kind: 'sink_down', target: 'json-uns', since: '2026-12-24T04:20:00.000Z' },
  ]);
  expect(texts[0]).toEqual([
    {
      title: 'Output json-uns has not reached its broker for 3 hours 10 minutes',
      text:
        'Machines are still being read. 570,000 values are stored on this gateway and will be sent when the connection is back. ' +
        'At this rate the queue reaches its limit in about 5 hours; after that, values are lost. ' +
        'Check that the broker is running and that the network to it works. Then check the address, user, password and certificate of this output in the config.',
    },
    {
      title: 'Tujuan json-uns sudah 3 jam 10 menit tidak tersambung ke broker',
      text:
        'Mesin tetap dibaca. 570.000 nilai tersimpan di gateway ini dan dikirim saat sambungan kembali. ' +
        'Dengan laju ini antrean mencapai batasnya dalam sekitar 5 jam; setelah itu ada nilai yang hilang. ' +
        'Periksa apakah broker berjalan dan jaringan ke sana berfungsi. Lalu periksa alamat, pengguna, kata sandi, dan sertifikat tujuan ini di config.',
    },
  ]);
});

test('sink_down: old values expire although nothing new arrives', () => {
  const { texts } = shown('bothDown', (s, second) => {
    json(s).queue.oldest_age_ms = 86_300_000 + 1000 * second;
    for (const c of s.connections) c.state = 'retrying';
  });
  expect(texts[0]![0].text).toMatch(
    /^570,000 values .* At this rate the queue reaches its limit in about 1 minute; after that, values are lost\./,
  );
});

test('sink_down: without a start time it is still down, and one value is one value', () => {
  const { found, texts } = shown('brokerDown', (s) => {
    json(s).down_since = null;
    json(s).queue.depth = 1;
  });
  expect(found).toEqual([{ kind: 'sink_down', target: 'json-uns' }]);
  expect(texts[0]!.map((t) => t.title)).toEqual([
    'Output json-uns has no connection to its broker',
    'Tujuan json-uns tidak tersambung ke broker',
  ]);
  expect(texts[0]![0].text).toContain('1 value is stored on this gateway');
});

test('the browser clock plays no part', () => {
  const title = (second: number) => {
    const s = at('brokerDown', second);
    const rates = new Rates();
    const finding = findings(s, rates)[0]!;
    return (['en', 'id'] as const).map((lang) => describe(finding, s, rates, lang).title);
  };
  expect(title(-11_340)).toEqual([
    'Output json-uns has not reached its broker for 1 minute',
    'Tujuan json-uns sudah 1 menit tidak tersambung ke broker',
  ]);
  expect(title(-11_341)).toEqual([
    'Output json-uns has no connection to its broker',
    'Tujuan json-uns tidak tersambung ke broker',
  ]);
});

test('queue_dropping: listed after the outage, which does not promise too much', () => {
  const { found, texts, kinds } = shown('dropping', (s, second) => {
    json(s).queue.dropped.size! += 50 * second;
  });
  expect(kinds).toEqual(['sink_down', 'queue_dropping']);
  expect(found[1]).toEqual({ kind: 'queue_dropping', target: 'json-uns', code: 'size' });
  expect(texts[0]![0].text).toContain('The queue is full, so the oldest stored values are deleted.');
  expect(texts[0]![0].text).not.toContain('At this rate');
  expect(texts[1]).toEqual([
    {
      title: 'Output json-uns is losing values',
      text: 'The queue is full, so the oldest stored values are deleted. Restore the connection to the broker to stop this. To bridge longer outages, raise max_bytes of this output in the config.',
    },
    {
      title: 'Ada nilai yang hilang di tujuan json-uns',
      text: 'Antrean penuh, jadi nilai tersimpan yang paling lama dihapus. Pulihkan sambungan ke broker supaya ini berhenti. Untuk gangguan yang lebih lama, naikkan max_bytes tujuan ini di config.',
    },
  ]);
});

test('queue_dropping: only what was lost since the earlier answer counts', () => {
  expect(shown('dropping').kinds).toEqual(['sink_down']);
  const after = (change: Change) => {
    const rates = new Rates();
    findings(at('dropping', -2, change), rates);
    return findings(at('dropping', 0), rates).map((f) => f.kind);
  };
  expect(after((s) => (json(s).queue.dropped.size = 0))).toEqual(['sink_down', 'queue_dropping']);
  // A restart, or an output that was set up again: the counters started again.
  const restarted: Change = (s) => {
    s.epoch = 'before';
    json(s).queue.dropped.size = 0;
  };
  expect(after(restarted)).toEqual(['sink_down']);
  expect(after((s) => (json(s).queue.dropped.size = 9_000))).toEqual(['sink_down']);
});

test('queue_dropping: every counter that means a lost value counts, the main reason is named', () => {
  const lost: [string, Change][] = [
    ...['size', 'age', 'full', 'io_error', 'memory_full', 'something_new'].map(
      (reason): [string, Change] => [
        reason,
        (s, second) => (json(s).queue.dropped[reason] = 100 + second),
      ],
    ),
    ['rejected', (s, second) => (json(s).rejected = 100 + second)],
    ['corrupt_records', (s, second) => (json(s).queue.corrupt_records = 100 + second)],
    ['unmapped', (s, second) => (s.sinks[1]!.sparkplug!.unmapped = 100 + second)],
  ];
  const seen = new Set<string>();
  for (const [reason, change] of lost) {
    const { found, texts } = shown('allFine', change);
    expect(found, reason).toMatchObject([{ kind: 'queue_dropping', code: reason }]);
    for (const { title, text } of texts[0]!) {
      expect(title).toMatch(/ is losing values$|^Ada nilai yang hilang di tujuan /);
      seen.add(text);
    }
  }
  expect(seen.size).toBe(2 * lost.length);
  const two = shown('allFine', (s, second) => {
    json(s).queue.dropped.age = 100 + second;
    json(s).queue.dropped.full = 100 + 0.5 * second;
  });
  expect(two.found[0]!.code).toBe('age');
  // Each failed write empties a part of the queue, which counts as `size`.
  const disk = shown('allFine', (s, second) => {
    json(s).queue.dropped.size = 900_000 + 5000 * second;
    json(s).queue.dropped.io_error = 100 + second;
  });
  expect(disk.found[0]!.code).toBe('io_error');
  // Commands and rebirths that were ignored are no values.
  const harmless = shown('allFine', (s, second) => {
    const sparkplug = s.sinks[1]!.sparkplug!;
    for (const key of ['ignored_commands', 'rebirths_rate_limited', 'rebirths_not_ready'] as const) {
      sparkplug[key] = 100 + second;
    }
  });
  expect(harmless.kinds).toEqual(['ok']);
});

test('connection_down: since when, why, what to check, what still works', () => {
  const { found, texts } = shown('deviceDown');
  expect(found).toEqual([
    {
      kind: 'connection_down',
      target: 'press-01',
      since: '2026-12-24T07:24:00.000Z',
      code: 'connect_failed',
    },
  ]);
  expect(texts[0]).toEqual([
    {
      title: 'press-01 has not answered for 6 minutes',
      text:
        'The gateway could not connect to the device. ' +
        'Check the power and network cable of the device, then its host and port in the config. Some devices accept only a few connections at the same time. ' +
        'The gateway keeps trying by itself. ' +
        'The other 2 connections are working.',
    },
    {
      title: 'press-01 sudah 6 menit tidak menjawab',
      text:
        'Gateway tidak bisa tersambung ke perangkat. ' +
        'Periksa listrik dan kabel jaringan perangkat, lalu host dan port-nya di config. Sebagian perangkat hanya menerima sedikit sambungan sekaligus. ' +
        'Gateway terus mencoba sendiri. ' +
        '2 koneksi lain tetap berfungsi.',
    },
  ]);
});

test('connection_down: the title does not say more than the code does', () => {
  const title = (code: string | null, state = 'retrying') =>
    shown('deviceDown', (s) => Object.assign(press(s), { error_code: code, state })).texts[0]![0];
  expect(title('timeout').title).toBe('press-01 has not answered for 6 minutes');
  for (const code of ['protocol', 'auth', 'something_new', null]) {
    expect(title(code).title).toBe('press-01 has not been read for 6 minutes');
  }
  expect(title(null, 'connecting').text).toMatch(/^The gateway is trying to connect\. Check the power/);
});

test('connection_down: the text stays the same during a new attempt to connect', () => {
  const rates = new Rates();
  findings(at('deviceDown', 0), rates);
  const now = at('deviceDown', 2, (s) => {
    Object.assign(press(s), { state: 'connecting', error_code: null });
  });
  const text = describe(findings(now, rates)[0]!, now, rates, 'en');
  expect(text.title).toBe('press-01 has not answered for 6 minutes');
  expect(text.text).toContain('could not connect');
});

test('connection_down: one that stopped is not tried again by itself', () => {
  const stopped = (code: string | null) =>
    shown('deviceDown', (s) => {
      Object.assign(press(s), {
        state: 'stopped',
        error_code: code,
        down_since: null,
        since: '2026-12-24T05:30:00.000Z',
      });
    });
  const config = stopped('config');
  expect(config.found[0]).toMatchObject({ code: 'config', since: '2026-12-24T05:30:00.000Z' });
  expect(config.texts[0]!.map((t) => t.title)).toEqual([
    'Reading of press-01 stopped 2 hours ago',
    'Pembacaan press-01 berhenti 2 jam yang lalu',
  ]);
  expect(config.texts[0]![0].text).toContain('does not try again by itself');
  expect(config.texts[0]![0].text).toContain('heptgonctl reload');
  expect(stopped(null).texts[0]![0].text).not.toContain('config');
});

test('connection_down: without a start time it is still down', () => {
  const { found, texts } = shown('deviceDown', (s) => (press(s).down_since = null));
  expect(found).toEqual([{ kind: 'connection_down', target: 'press-01', code: 'connect_failed' }]);
  expect(texts[0]!.map((t) => t.title)).toEqual([
    'press-01 is not answering',
    'press-01 tidak menjawab',
  ]);
});

test('connection_down: the others are only called working when all of them are', () => {
  const { texts, kinds } = shown('deviceDown', (s) => (s.connections[0]!.state = 'retrying'));
  expect(kinds).toEqual(['connection_down', 'connection_down']);
  for (const [en] of texts) expect(en.text).not.toContain('other');
  const pair = shown('deviceDown', (s) => s.connections.splice(0, 1));
  expect(pair.texts[0]![0].text).toMatch(/ The other connection is working\.$/);
});

test('connection_degraded: some reads fail', () => {
  const { found, texts } = shown('degraded', (s) => {
    s.connections[1]!.points_now = { good: 3, uncertain: 0, bad: 9, unread: 0 };
  });
  expect(found).toEqual([
    {
      kind: 'connection_degraded',
      target: 'oven-02',
      since: '2026-12-24T07:29:48.000Z',
      code: 'timeout',
    },
  ]);
  expect(texts[0]).toEqual([
    {
      title: 'Some reads from oven-02 are failing',
      text: 'The device did not answer in time. Check the network to the device and how busy it is. If it is slow, raise timeout_ms in the config. The other 2 connections are working.',
    },
    {
      title: 'Sebagian pembacaan oven-02 gagal',
      text: 'Perangkat tidak menjawab tepat waktu. Periksa jaringan ke perangkat dan apakah perangkat terlalu sibuk. Kalau memang lambat, naikkan timeout_ms di config. 2 koneksi lain tetap berfungsi.',
    },
  ]);
});

test('connection_degraded: some reads fail and no point has a valid value', () => {
  const [en, id] = shown('degraded').texts[0]!;
  expect([en.title, id.title]).toEqual([
    'No point of oven-02 has a valid value',
    'Tidak ada point oven-02 yang nilainya valid',
  ]);
  expect(en.text).toContain('did not answer in time');
  const uncertain = shown('degraded', (s) => {
    s.connections[1]!.points_now = { good: 0, uncertain: 1, bad: 11, unread: 0 };
  });
  expect(uncertain.texts[0]![0].title).toBe('Some reads from oven-02 are failing');
  // An older daemon does not tell.
  const older = shown('degraded', (s) => (s.connections[1]!.points_now = null));
  expect(older.texts[0]![0].title).toBe('Some reads from oven-02 are failing');
});

test('the page of a connection does not send the reader to itself', () => {
  for (const now of [
    { good: 18, uncertain: 0, bad: 2, unread: 0 },
    { good: 17, uncertain: 1, bad: 2, unread: 0 },
    { good: 0, uncertain: 1, bad: 19, unread: 0 },
    { good: 0, uncertain: 0, bad: 20, unread: 0 },
    { good: 0, uncertain: 0, bad: 19, unread: 1 },
  ]) {
    const s = at('allFine', 0, (s) => (press(s).points_now = now));
    const rates = new Rates();
    const [finding] = findings(s, rates);
    expect(describe(finding!, s, rates, 'en').text).toContain('The page of this connection');
    for (const lang of ['en', 'id'] as const) {
      const { text } = describe(finding!, s, rates, lang, true);
      expect(text).not.toMatch(/The page of this connection|Halaman koneksi ini/);
      expect(text).not.toBe('');
    }
  }
});

/** The last reading of `bad` of the 20 points of `press-01` was bad, `unread` had none. */
const points =
  (bad: number, unread = 0, uncertain = 0): Change =>
  (s) => {
    press(s).points_now = { good: 20 - bad - unread - uncertain, uncertain, bad, unread };
  };

test('connection_degraded: points without a valid value are counted at the first answer', () => {
  const { found, texts } = shown('allFine', points(2), 0);
  expect(found).toEqual([{ kind: 'connection_degraded', target: 'press-01' }]);
  expect(texts[0]).toEqual([
    {
      title: '2 of 20 points of press-01 have no valid value',
      text: 'The connection works, but the gateway has no valid value for these points now. After an outage this can last until the next reading arrives. The page of this connection shows which points and why. The other 2 connections are working.',
    },
    {
      title: '2 dari 20 point press-01 tidak punya nilai yang valid',
      text: 'Koneksi ini berfungsi, tetapi gateway sekarang tidak punya nilai yang valid untuk point tersebut. Setelah gangguan, ini bisa berlangsung sampai hasil baca berikutnya masuk. Halaman koneksi ini menunjukkan point mana dan sebabnya. 2 koneksi lain tetap berfungsi.',
    },
  ]);
  const one = shown('allFine', points(1), 0).texts[0]!;
  expect(one.map((t) => t.title)).toEqual([
    '1 of 20 points of press-01 has no valid value',
    '1 dari 20 point press-01 tidak punya nilai yang valid',
  ]);
  expect(one[0].text).toContain('the gateway has no valid value for this point now.');
  expect(one[0].text).toContain('shows which point and why');
  // Uncertain points are not counted as bad ones, but they are named.
  const stale = shown('allFine', points(2, 0, 3)).texts[0]!;
  expect(stale[0].title).toBe('2 of 20 points of press-01 have no valid value');
  expect(stale[0].text).toContain(
    'arrives. 3 points of press-01 have an uncertain, old or missing value. The page of this connection shows which points are not valid or uncertain, and why. The other',
  );
  expect(stale[1].text).toContain(' 3 point press-01 nilainya tidak pasti, sudah lama, atau kosong. ');
});

test('connection_degraded: no point has a valid value although the connection is online', () => {
  for (const unread of [0, 5]) {
    const { found, texts } = shown('allFine', points(20 - unread, unread), 0);
    expect(found).toEqual([{ kind: 'connection_degraded', target: 'press-01' }]);
    // A point that was never read has no reason.
    const page = unread
      ? ['which points are bad and why', 'point mana yang nilainya tidak valid dan sebabnya']
      : ['the reason for each point', 'sebabnya untuk setiap point'];
    expect(texts[0]).toEqual([
      {
        title: 'No point of press-01 has a valid value',
        text: `The gateway is connected to press-01, but it has no valid value for any point now. After an outage this can last until the next reading arrives. Otherwise check the point addresses and data types in the config. The page of this connection shows ${page[0]}. The other 2 connections are working.`,
      },
      {
        title: 'Tidak ada point press-01 yang nilainya valid',
        text: `Gateway tersambung ke press-01, tetapi sekarang tidak punya nilai yang valid untuk satu point pun. Setelah gangguan, ini bisa berlangsung sampai hasil baca berikutnya masuk. Kalau tidak ada gangguan, periksa alamat dan tipe data point di config. Halaman koneksi ini menunjukkan ${page[1]}. 2 koneksi lain tetap berfungsi.`,
      },
    ]);
  }
});

test('connection_degraded: bad and uncertain points without a good one', () => {
  const { found, texts } = shown('allFine', points(2, 0, 18), 0);
  expect(found).toEqual([{ kind: 'connection_degraded', target: 'press-01' }]);
  expect(texts[0]).toEqual([
    {
      title: 'No point of press-01 has a reliable value now',
      text: 'The gateway has no valid value for 2 points now. After an outage this can last until the next reading arrives. 18 points of press-01 have an uncertain, old or missing value. The page of this connection shows which points are not valid or uncertain, and why. The other 2 connections are working.',
    },
    {
      title: 'Tidak ada point press-01 yang nilainya pasti saat ini',
      text: 'Gateway sekarang tidak punya nilai yang valid untuk 2 point. Setelah gangguan, ini bisa berlangsung sampai hasil baca berikutnya masuk. 18 point press-01 nilainya tidak pasti, sudah lama, atau kosong. Halaman koneksi ini menunjukkan point mana yang tidak valid atau tidak pasti, dan sebabnya. 2 koneksi lain tetap berfungsi.',
    },
  ]);
  const one = shown('allFine', points(1, 18, 1)).texts[0]![0];
  expect(one.text).toMatch(/^The gateway has no valid value for 1 point now\. .* arrives\. 1 point of press-01 has an /);
  expect(one.text.match(/The page of this connection/g)).toHaveLength(1);
});

test('ok: uncertain points are no fault, but they are named and not all values arrive', () => {
  const { found, texts } = shown('allFine', points(0, 0, 20), 0);
  expect(found).toEqual([{ kind: 'ok' }]);
  expect(texts[0]).toEqual([
    {
      title: 'All connections and outputs are connected',
      text: '20 points of press-01 have an uncertain, old or missing value. The page of this connection shows which ones.',
    },
    {
      title: 'Semua koneksi dan tujuan tersambung',
      text: '20 point press-01 nilainya tidak pasti, sudah lama, atau kosong. Halaman koneksi ini menunjukkan point mana.',
    },
  ]);
  // With good points beside them the connection works. Bad values in the past do not matter.
  const some = shown('allFine', (s, second) => {
    points(0, 5, 1)(s, second);
    press(s).samples.bad = 5000;
    s.connections[0]!.points_now = { good: 12, uncertain: 3, bad: 0, unread: 0 };
  });
  expect(some.texts[0]![0].text).toBe(
    '3 connections are working. ' +
      '3 points of filler-01 have an uncertain, old or missing value. The page of this connection shows which ones. ' +
      '1 point of press-01 has an uncertain, old or missing value. The page of this connection shows which one. ' +
      '5 points have not been read yet. That is normal after a start or a change of the connection in the config, and for points that are read rarely or send only changes.',
  );
  expect(some.texts[0]![1].text).toContain(' 1 point press-01 nilainya tidak pasti, sudah lama, atau kosong. ');
  // An output that sends a backlog has its own title, the points are named there too.
  const late = shown('allFine', (s, second) => {
    points(0, 0, 20)(s, second);
    backlog(-230_000)(s, second);
  });
  expect(late.texts[0]![0].title).toBe('Output json-uns is catching up');
  expect(late.texts[0]![0].text).toMatch(/ 20 points of press-01 have an uncertain, old or missing value\. /);
});

test('a connection counts as working in other texts when it has a good point, and only then', () => {
  for (const change of [points(0, 0, 20), points(0, 20), points(2, 0, 18)]) {
    const broker = shown('brokerDown', change);
    expect(broker.kinds[0]).toBe('sink_down');
    expect(broker.texts[0]![0].text).toMatch(/^2 connections are working\. 570,000 values/);
  }
  const some = shown('brokerDown', points(2, 5, 12));
  expect(some.texts[0]![0].text).toMatch(/^Machines are still being read\. 570,000 values/);
  const device = shown('degraded', points(0, 5, 15));
  expect(device.kinds).toEqual(['connection_degraded']);
  expect(device.texts[0]![0].text).not.toContain('working');
});

test('ok: with points that were never read the title does not speak of all values', () => {
  const { found, texts } = shown('allFine', points(0, 5));
  expect(found).toEqual([{ kind: 'ok' }]);
  expect(texts[0]).toEqual([
    {
      title: 'All connections and outputs are connected',
      text: '3 connections are working. 5 points have not been read yet. That is normal after a start or a change of the connection in the config, and for points that are read rarely or send only changes.',
    },
    {
      title: 'Semua koneksi dan tujuan tersambung',
      text: '3 koneksi berfungsi. 5 point belum dibaca. Ini wajar setelah gateway dimulai atau koneksinya diubah di config, dan untuk point yang jarang dibaca atau hanya mengirim perubahan.',
    },
  ]);
  const one = shown('allFine', points(0, 1)).texts[0]![0];
  const none = shown('allFine', points(0, 20)).texts[0]![0];
  expect(none.title).toBe('All connections and outputs are connected');
  expect(none.text).toMatch(/^20 points have not been read yet\. /);
  expect(one.text).toMatch(
    / 1 point has not been read yet\. That is normal after a start or a change of the connection in the config, or if the point is read rarely or sends only changes\.$/,
  );
});

/** Said when nothing proves that all values arrive. */
const unsure = [
  {
    title: 'All connections and outputs are connected',
    text: 'Some values were invalid or lost earlier. This page cannot tell whether all values arrive now.',
  },
  {
    title: 'Semua koneksi dan tujuan tersambung',
    text: 'Sebelumnya ada nilai yang tidak valid atau hilang. Halaman ini tidak bisa memastikan apakah sekarang semua nilai sampai.',
  },
];

test('ok: an older daemon does not tell whether earlier bad values are over', () => {
  const old: Change = (s) => {
    for (const c of s.connections) c.points_now = null;
  };
  expect(shown('allFine', old).texts[0]![0].title).toBe('All values are reaching both outputs');
  // It leaves the field out, which is not the same as null.
  for (const lacks of [old, (s: Status) => s.connections.forEach((c) => Reflect.deleteProperty(c, 'points_now'))]) {
    const { found, texts } = shown('allFine', (s, second) => {
      lacks(s, second);
      press(s).samples.bad = 5000 + 2 * second;
    });
    expect(found).toEqual([{ kind: 'ok' }]);
    expect(texts[0]![0]).toEqual(unsure[0]);
  }
});

test('a connection without valid values does not count as working in other texts', () => {
  const down = shown('brokerDown', (s) => {
    for (const c of s.connections) c.points_now = { good: 0, uncertain: 0, bad: c.points, unread: 0 };
  });
  expect(down.kinds).toEqual(['sink_down', ...Array(3).fill('connection_degraded')]);
  expect(down.texts[0]![0].text).toMatch(/^570,000 values/);
  for (const [en] of down.texts) expect(en.text).not.toMatch(/are working|still being read/);
  const one = shown('brokerDown', points(20));
  expect(one.texts[0]![0].text).toMatch(/^2 connections are working\. 570,000 values/);
  // An older daemon does not tell whether earlier bad values are over.
  const old = shown('brokerDown', (s) => {
    press(s).points_now = null;
    press(s).samples.bad = 5000;
  });
  expect(old.texts[0]![0].text).toMatch(/^570,000 values/);
});

test('ok: after lost values only a later accepted one shows that all arrive', () => {
  const lost: Change = (s) => (json(s).queue.dropped.size = 4200);
  for (const from of [0, -58, -300]) {
    const { texts } = shown('allFine', lost, from);
    expect(texts[0]!.map((t) => t.title)).toEqual(unsure.map((t) => t.title));
    expect(texts[0]![0].text).toBe(`3 connections are working. ${unsure[0]!.text}`);
    expect(texts[0]![1].text).toBe(`3 koneksi berfungsi. ${unsure[1]!.text}`);
  }
  const goes = shown('allFine', (s, second) => {
    json(s).acked += 50 * second;
    lost(s, second);
  });
  expect(goes.texts[0]![0].title).toBe('All values are reaching both outputs');
});

/** What says that connections work, with their number or about the one that is changed. */
const WORKS =
  /(?<!other )(\d) (?:connections|koneksi) (?:are working|send|berfungsi|mengirim)|The connection works|Koneksi ini berfungsi|Machines are still being read|Mesin tetap dibaca/g;
/** The two connections beside it, which always work, and a network to check. */
const NOT_IT = /other 2 connections are working|2 koneksi lain tetap berfungsi|to it works|ke sana berfungsi/g;

test('no combination says that all values arrive when they do not', SLOW, () => {
  const choose = <T>(...of: T[]) => of;
  let combinations = 0;
  for (const state of choose('online', 'degraded', 'connecting', 'retrying', 'stopped'))
    for (const [bad, unread, uncertain] of choose(
      // Every mix with good points, then every mix without.
      ...[[0, 0, 0], [0, 5, 0], [2, 0, 0], [2, 5, 0], [0, 0, 3], [0, 5, 3], [2, 0, 3], [2, 5, 3]],
      ...[[2, 0, 18], [2, 5, 13], [20, 0, 0], [15, 5, 0], [0, 0, 20], [0, 5, 15], [0, 20, 0]],
    ))
      for (const link of choose('connected', 'waits for host', 'down'))
        for (const queued of choose('nothing', 'shrinking', 'flat', 'growing'))
          for (const replaying of choose(false, true))
            for (const lost of choose(0, 50))
              for (const from of choose(0, -2, -30, -60)) {
                const { texts, kinds } = shown(
                  'allFine',
                  (s, second) => {
                    flowing(s, second);
                    points(bad!, unread, uncertain)(s, second);
                    press(s).state = state;
                    const sink = s.sinks[1]!;
                    sink.connected = link !== 'down';
                    sink.sparkplug!.awaiting_host = link === 'waits for host';
                    sink.queue.dropped.size = 4200 + lost * second;
                    sink.acked += 50 * second;
                    if (queued === 'nothing') return;
                    const step = queued === 'flat' ? 0 : queued === 'growing' ? 50 : -50;
                    Object.assign(sink.queue, {
                      replaying,
                      depth: 90_000 + step * second,
                      bytes: 20_000_000 + step * 230 * second,
                      oldest_age_ms: 600_000,
                    });
                  },
                  from,
                );
                const fine =
                  state === 'online' &&
                  !bad &&
                  !unread &&
                  !uncertain &&
                  link === 'connected' &&
                  queued === 'nothing' &&
                  !lost;
                const name = JSON.stringify({ state, bad, unread, uncertain, link, queued, replaying, lost, from });
                const said = texts.flat().map((t) => `${t.title} ${t.text}`);
                const all = said.filter((t) => /All values are reaching|Semua nilai sampai ke/.test(t));
                expect(all.length, name).toBe(fine && from === -60 ? 2 : 0);
                const calm = said.filter((t) => /do not need to do anything|tidak perlu melakukan/.test(t));
                if (queued !== 'shrinking' || from > -60) expect(calm, name).toEqual([]);
                if (link === 'connected' && ['flat', 'growing'].includes(queued) && from === -60) {
                  expect(kinds, name).toContain('queue_waiting');
                }
                expect(kinds.includes('connection_degraded'), name).toBe(
                  state === 'degraded' || (state === 'online' && bad! > 0),
                );
                const good = 20 - bad! - unread! - uncertain!;
                const online = state === 'online';
                const none = said.some((t) => /No point of press-01 has a valid value/.test(t));
                const failing = (online && bad! > 0) || state === 'degraded';
                expect(none, name).toBe(failing && !good && !uncertain);
                const unreliable = said.some((t) => /No point of press-01 has a reliable value/.test(t));
                expect(unreliable, name).toBe(online && !good && bad! > 0 && uncertain! > 0);
                const named = said.filter((t) => /uncertain, old or missing|tidak pasti, sudah lama/.test(t));
                expect(named.length, name).toBe(
                  uncertain && (kinds[0] === 'ok' || (online && bad)) ? 2 : 0,
                );
                if (online && bad && unread) {
                  // Unread points have no valid value either, so the number of bad ones is not all.
                  const all = said.filter((t) => /have not been read yet|belum dibaca/.test(t));
                  expect(all.length, name).toBe(good || uncertain ? 2 : 0);
                }
                for (const t of said) {
                  for (const [, working = '3'] of t.matchAll(WORKS)) {
                    expect(working, `${name} ${t}`).toBe(online && good > 0 ? '3' : '2');
                  }
                  expect(t.replace(WORKS, '').replace(NOT_IT, ''), name).not.toMatch(/\bwork|berfungsi/);
                }
                if (said.some((t) => /not answered|not been read for|not being read/.test(t))) {
                  expect(state, name).not.toBe('online');
                }
                combinations++;
              }
  expect(combinations).toBe(5 * 15 * 3 * 4 * 2 * 2 * 4);
});

test('no answer in seven minutes is false, with slow reads, deadbands and bursts', SLOW, () => {
  const choose = <T>(...of: T[]) => of;
  for (const every of choose(1, 20, 300))
    for (const bad of choose(0, 2, 20))
      for (const deadband of choose(false, true))
        for (const before of choose('good', 'bad', 'nothing'))
          for (const burst of choose(0, 2000)) {
            const name = JSON.stringify({ every, bad, deadband, before, burst });
            const next = random(every + bad + burst);
            const rates = new Rates();
            for (let second = 0; second < 420; second += 2 + 0.01 * next()) {
              const reads = Math.floor(second / every);
              // What the points were before the first read counts until then.
              const badNow = reads ? bad : before === 'bad' ? 20 : 0;
              const unread = !reads && before === 'nothing' ? 20 : 0;
              const now = at('allFine', second, (s) => {
                points(badNow, unread)(s, second);
                press(s).samples = {
                  good: before === 'good' ? 5000 : 0,
                  uncertain: 0,
                  bad: (before === 'bad' ? 40 : 0) + bad * reads,
                };
                if (!deadband) press(s).samples.good += (20 - bad) * reads;
                const phase = second % 1;
                if (!burst || phase >= 0.3) return;
                const depth = Math.ceil(burst * (1 - phase / 0.3));
                Object.assign(json(s).queue, { depth, bytes: 230 * depth, oldest_age_ms: phase * 1000 });
              });
              const { title } = describe(findings(now, rates)[0]!, now, rates, 'en');
              let expected = 'All values are reaching both outputs';
              if (unread) expected = 'All connections and outputs are connected';
              if (badNow === 2) expected = '2 of 20 points of press-01 have no valid value';
              if (badNow === 20) expected = 'No point of press-01 has a valid value';
              if (title !== expected) expect(title, `${name} ${second}`).toBe(expected);
            }
          }
});

test('awaiting_host: the gateway is fine, but nothing is sent', () => {
  const { found, texts } = shown('awaitingHost');
  expect(found).toEqual([{ kind: 'awaiting_host', target: 'scada-spb' }]);
  expect(texts[0]).toEqual([
    {
      title: 'Output scada-spb is waiting for its primary host',
      text:
        'The broker is connected, but nothing is sent until the primary host is online. The host is reported as offline. ' +
        '14,100 values are stored on this gateway and will be sent then. ' +
        'Check that the host system, usually the SCADA, is running and that its host ID is the primary_host_id in the config.',
    },
    {
      title: 'Tujuan scada-spb menunggu primary host',
      text:
        'Broker tersambung, tetapi tidak ada yang dikirim sampai primary host online. Host melaporkan bahwa statusnya offline. ' +
        '14.100 nilai tersimpan di gateway ini dan dikirim setelah itu. ' +
        'Periksa apakah sistem host, biasanya SCADA, berjalan dan host ID-nya sama dengan primary_host_id di config.',
    },
  ]);
  const silent = shown('awaitingHost', (s) => (s.sinks[1]!.sparkplug!.host_online = null));
  expect(silent.texts[0]![0].text).toContain('The host has not reported yet.');
  // Without a broker that is the fault to look at.
  const down = shown('awaitingHost', (s) => (s.sinks[1]!.connected = false));
  expect(down.kinds).toEqual(['sink_down']);
});

test('daemon_down: the last status is called old, with the gateway time', () => {
  const last = at('allFine', 0);
  const finding = daemonDown('daemon_unreachable', last);
  expect(finding).toEqual({ kind: 'daemon_down', code: 'daemon_unreachable', since: last.now });
  const [en, id] = (['en', 'id'] as const).map((lang) => describe(finding, last, new Rates(), lang));
  const time = (lang: string) =>
    new Intl.DateTimeFormat(lang, { dateStyle: 'medium', timeStyle: 'medium', hourCycle: 'h23' }).format(START);
  expect(en).toEqual({
    title: 'The gateway service is not answering',
    text:
      'The service heptgond on the gateway does not answer. While it is stopped, no machine is read and nothing is sent. ' +
      'Check on the gateway that it is running: systemctl status heptgond. Its log says why it stopped: journalctl -u heptgond. ' +
      `Everything else on this page is old. It is from ${time('en')}.`,
  });
  expect(id!.title).toBe('Layanan gateway tidak menjawab');
  expect(id!.text).toContain(`Data lain di halaman ini bukan data terbaru. Data itu dari ${time('id')}.`);
});

test('daemon_down: other causes have their own title, and without a last status no time is given', () => {
  const say = (code: string) => describe(daemonDown(code), undefined, new Rates(), 'en');
  expect(daemonDown('busy')).toEqual({ kind: 'daemon_down', code: 'busy' });
  expect(say('no_connection').title).toBe('No connection to the gateway');
  expect(say('daemon_refused').title).toBe('This page gets no data from the gateway');
  for (const code of ['no_connection', 'daemon_unreachable', 'daemon_refused', 'busy', '504']) {
    expect(say(code).text).not.toMatch(/old|undefined|Invalid/);
  }
  expect(say('504').text).toContain('504');
});

test('an output that sends nothing is worse than one bad point', () => {
  const { kinds } = shown('awaitingHost', points(1));
  expect(kinds).toEqual(['awaiting_host', 'connection_degraded']);
});

test('two faults: the worse one is the title, the other is listed after it', () => {
  expect(shown('bothDown', growing).kinds).toEqual(['sink_down', 'connection_down']);
  const all = shown('bothDown', (s, second) => {
    s.connections[1]!.state = 'degraded';
    s.sinks[1]!.sparkplug!.awaiting_host = true;
    s.sinks[1]!.rejected = 100 + second;
  });
  expect(all.kinds).toEqual([
    'sink_down',
    'queue_dropping',
    'connection_down',
    'awaiting_host',
    'connection_degraded',
  ]);
  // One of the machines is down too, so "machines are still being read" would say too much.
  const both = shown('bothDown').texts[0]!.map((t) => t.text);
  expect(both[0]).toMatch(/^2 connections are working\. 570,000 values/);
  const nothing = shown('bothDown', (s) => {
    for (const c of s.connections) c.state = 'retrying';
  });
  expect(nothing.texts[0]![0].text).toMatch(/^570,000 values/);
});

/** The rows below `error_code` and the line under it, up to the end of the table. */
const rows = troubleshooting.split(/^\| `error_code` .*\n.*\n/m)[1]!.split('\n\n')[0]!.split('\n');
const documented = rows.map((row) => /^\| `([^`]+)` \|/.exec(row)?.[1] ?? `no code in: ${row}`);

test('every code in the documentation and of this service is explained in both languages', () => {
  expect(documented).toEqual(expect.arrayContaining(['connect_failed', 'timeout', 'protocol', 'auth', 'config']));
  const own = 'daemon_unreachable daemon_refused daemon_invalid busy forbidden not_found internal';
  for (const code of [...documented, ...own.split(' '), 'no_connection']) {
    const [en, id] = [explain(code, 'en'), explain(code, 'id')];
    for (const { what, check } of [en, id]) {
      expect(what, code).toMatch(/\w+ .*\.$/);
      expect(check, code).toMatch(/\w+ .*\.$/);
      expect(what, code).not.toContain(code);
    }
    expect(en.what, code).not.toBe(id.what);
    expect(en.check, code).not.toBe(id.check);
  }
});

test('an unknown code is shown itself, as harmless text', () => {
  expect(explain('new_code', 'en').what).toBe('The gateway reports the code new_code.');
  expect(explain('new_code', 'id').what).toBe('Gateway melaporkan kode new_code.');
  for (const code of ['constructor', 'unknown', 'other']) {
    expect(explain(code, 'en').what).toContain(`code ${code}.`);
  }
  expect(explain('a\u202eb\n', 'en').what).toBe('The gateway reports the code a�b␊.');
});

test('no text uses a word from the inside of the program', () => {
  for (const text of [...Object.values(tables.en), ...Object.values(tables.id)]) {
    expect(text).not.toMatch(/!|\bsinks?\b|epoch|queue depth|\bdaemon\b/i);
  }
});
