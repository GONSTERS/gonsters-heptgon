import { expect, test } from 'vitest';
import { events } from '../fixtures';
import { eventText } from './events';
import type { EventRecord } from './types';

const event = (kind: string, state: string | null, code: string | null = null, target = 'press-01') =>
  ({ id: 1, ts: events.now, kind, target, state, code }) satisfies EventRecord;

test('every event of the daemon has a text in both languages', () => {
  const texts = (['en', 'id'] as const).map((lang) => events.events.map((e) => eventText(e, lang)));
  expect(texts).toEqual([
    [
      'Gateway started',
      'The new config was not loaded. The config file has a mistake.',
      'Output json-uns has no connection to its broker',
      'No answer from press-01. The gateway could not connect to the device.',
    ],
    [
      'Gateway mulai berjalan',
      'Config baru tidak dimuat. Ada kesalahan di file config.',
      'Tujuan json-uns tidak tersambung ke broker',
      'press-01 tidak menjawab. Gateway tidak bisa tersambung ke perangkat.',
    ],
  ]);
});

test('each state says what happened', () => {
  const says = (...args: Parameters<typeof event>) => eventText(event(...args), 'en');
  expect(says('connection', 'down', 'auth')).toBe(
    'press-01 could not be read. The device refused the user, password or certificate.',
  );
  expect(says('connection', 'degraded', 'timeout')).toBe(
    'Some reads from press-01 failed. The device did not answer in time.',
  );
  expect(says('connection', 'online')).toBe('press-01 can be read again');
  expect(says('connection', 'stopped')).toBe('Reading of press-01 stopped');
  expect(says('connection', 'removed')).toBe('press-01 was removed from the config');
  expect(says('sink', 'connected')).toBe('Output press-01 is connected to its broker again');
  expect(says('sink', 'removed')).toBe('Output press-01 was removed from the config');
  expect(says('reload', 'applied')).toBe('New config loaded');
  expect(says('reload', 'failed', 'reload_refused')).toBe(
    'The new config was not loaded. It changes a setting that needs a restart of the gateway service.',
  );
  // `internal` of the daemon is not that of the web service.
  expect(says('reload', 'failed', 'internal')).toBe(
    'The new config was not loaded. The log of the gateway service says why.',
  );
});

test('an unknown event and an unknown code are shown themselves, as harmless text', () => {
  expect(eventText(event('disk', 'full\n', null, 'a\u202eb'), 'en')).toBe('disk a�b full␊');
  expect(eventText(event('disk', null), 'id')).toBe('disk press-01');
  expect(eventText(event('constructor', 'toString'), 'en')).toBe('constructor press-01 toString');
  expect(eventText(event('connection', 'down', 'new_code'), 'en')).toBe(
    'press-01 could not be read. The gateway reports the code new_code.',
  );
});
