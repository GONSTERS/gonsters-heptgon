import { expect, test } from 'vitest';
import troubleshooting from '../../../../../docs/troubleshooting.md?raw';
import { status } from '../fixtures';
import { daemonDown, describe, explain, findings, type Finding } from './health';
import { tables } from './i18n';
import { Rates } from './rates';
import type { Status } from './types';

const START = Date.parse('2026-12-24T07:30:00.000Z');
type Change = (s: Status, second: number) => void;

function at(name: Parameters<typeof status>[0], second: number, change: Change = () => {}) {
  const s = status(name);
  s.now = new Date(START + second * 1000).toISOString();
  change(s, second);
  return s;
}

/** What a screen would show after a minute of answers: the worst finding first. */
function shown(name: Parameters<typeof status>[0], change?: Change) {
  const rates = new Rates();
  for (let second = -60; second <= 0; second += 2) rates.add(at(name, second, change));
  const now = at(name, 0, change);
  const found = findings(now, rates.earlier);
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

test('ok: a backlog that is being sent is catching up, not a fault', () => {
  const { found, texts } = shown('allFine', (s, second) => {
    Object.assign(json(s).queue, {
      replaying: true,
      depth: 120_000 - 1000 * second,
      bytes: 25_000_000 - 200_000 * second,
      oldest_age_ms: 11_400_000,
    });
  });
  expect(found).toEqual([{ kind: 'ok' }]);
  expect(texts[0]![0].title).toBe('Output json-uns is catching up');
  expect(texts[0]![0].text).toBe(
    'It is sending 120,000 stored values; the oldest is from 3 hours 10 minutes ago. You do not need to do anything. 3 connections are working.',
  );
  expect(texts[0]![1].title).toBe('Tujuan json-uns sedang mengirim nilai yang tertunda');
  expect(texts[0]![1].text).toContain('120.000 nilai tersimpan');
});

test('ok: an output that is slower than the values says when values will be lost', () => {
  const { found, texts } = shown('allFine', (s, second) => {
    Object.assign(json(s).queue, {
      replaying: true,
      depth: 400_000 + 40 * second,
      bytes: 98 * 1024 * 1024 + 9000 * second,
      oldest_age_ms: 600_000,
    });
  });
  expect(found).toEqual([{ kind: 'ok' }]);
  expect(texts[0]![0].title).toBe('Output json-uns sends more slowly than values arrive');
  expect(texts[0]![0].text).toContain('reaches its limit in about 5 hours; after that, values are lost.');
  expect(texts[0]![1].title).toBe('Tujuan json-uns mengirim lebih lambat dari nilai yang masuk');
});

test('ok: values that wait longer than some seconds are not called prompt', () => {
  const { texts } = shown('allFine', (s) => (json(s).queue.oldest_age_ms = 125_000));
  expect(texts[0]![0].text).toMatch(/ The oldest waiting value is from 2 minutes ago\.$/);
});

test('ok: without connections or outputs nothing is said to arrive', () => {
  const none = shown('allFine', (s) => (s.connections = []));
  expect(none.texts[0]!.map((t) => t.title)).toEqual([
    'No connection is set up, so nothing is read',
    'Belum ada koneksi, jadi tidak ada yang dibaca',
  ]);
  const mute = shown('allFine', (s) => (s.sinks = []));
  expect(mute.texts[0]!.map((t) => t.title)).toEqual([
    'No output is set up, so nothing is sent',
    'Belum ada tujuan, jadi tidak ada yang dikirim',
  ]);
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
      title: 'Tujuan json-uns tidak tersambung ke broker selama 3 jam 10 menit',
      text:
        'Mesin tetap dibaca. 570.000 nilai tersimpan di gateway ini dan dikirim saat sambungan kembali. ' +
        'Dengan laju ini antrean mencapai batasnya sekitar 5 jam lagi; setelah itu ada nilai yang hilang. ' +
        'Periksa apakah broker berjalan dan jaringan ke sana berfungsi. Lalu periksa alamat, pengguna, kata sandi, dan sertifikat tujuan ini di config.',
    },
  ]);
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
  const s = at('brokerDown', -11_340);
  const text = describe(findings(s)[0]!, s, new Rates(), 'en');
  expect(text.title).toBe('Output json-uns has not reached its broker for 1 minute');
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
      title: 'Tujuan json-uns kehilangan nilai',
      text: 'Antrean penuh, jadi nilai tersimpan yang paling lama dihapus. Pulihkan sambungan ke broker supaya ini berhenti. Untuk gangguan yang lebih lama, naikkan max_bytes tujuan ini di config.',
    },
  ]);
});

test('queue_dropping: only what was lost since the earlier answer counts', () => {
  expect(shown('dropping').kinds).toEqual(['sink_down']);
  const now = at('dropping', 0);
  expect(findings(now).map((f) => f.kind)).toEqual(['sink_down']);
  // A restart, or an output that was set up again: the counters started again.
  const restarted = at('dropping', -2, (s) => {
    s.epoch = 'before';
    json(s).queue.dropped.size = 0;
  });
  expect(findings(now, restarted).map((f) => f.kind)).toEqual(['sink_down']);
  const higher = at('dropping', -2, (s) => (json(s).queue.dropped.size = 9_000));
  expect(findings(now, higher).map((f) => f.kind)).toEqual(['sink_down']);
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
      expect(title).toMatch(/ is losing values$| kehilangan nilai$/);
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
      title: 'press-01 tidak menjawab selama 6 menit',
      text:
        'Gateway tidak bisa tersambung ke perangkat. ' +
        'Periksa listrik dan kabel jaringan perangkat, lalu host dan port-nya di config. Sebagian perangkat hanya menerima sedikit sambungan sekaligus. ' +
        'Gateway terus mencoba sendiri. ' +
        '2 koneksi lain tetap bekerja.',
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
  rates.add(at('deviceDown', 0));
  const now = at('deviceDown', 2, (s) => {
    Object.assign(press(s), { state: 'connecting', error_code: null });
  });
  rates.add(now);
  const text = describe(findings(now)[0]!, now, rates, 'en');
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
  const { found, texts } = shown('degraded');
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
      text: 'Perangkat tidak menjawab tepat waktu. Periksa jaringan ke perangkat dan apakah perangkat terlalu sibuk. Kalau memang lambat, naikkan timeout_ms di config. 2 koneksi lain tetap bekerja.',
    },
  ]);
});

test('awaiting_host: the gateway is fine, but nothing is sent', () => {
  const { found, texts } = shown('awaitingHost');
  expect(found).toEqual([{ kind: 'awaiting_host', target: 'scada-spb' }]);
  expect(texts[0]).toEqual([
    {
      title: 'Output scada-spb is waiting for its primary host',
      text:
        'The broker is connected, but nothing is sent until the primary host is online. The host has reported that it is offline. ' +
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
    new Intl.DateTimeFormat(lang, { dateStyle: 'medium', timeStyle: 'medium' }).format(START);
  expect(en).toEqual({
    title: 'The gateway service is not answering',
    text:
      'The service heptgond on the gateway does not answer. While it is stopped, no machine is read and nothing is sent. ' +
      'Check on the gateway that it is running: systemctl status heptgond. Its log says why it stopped: journalctl -u heptgond. ' +
      `Everything else on this page is old. It is from ${time('en')}.`,
  });
  expect(id!.title).toBe('Layanan gateway tidak menjawab');
  expect(id!.text).toContain(`Semua yang lain di halaman ini sudah lama, dari ${time('id')}.`);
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
    'connection_degraded',
    'awaiting_host',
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
