import { expect, test } from 'vitest';
import server from '../../../src/server.rs?raw';
import users from '../../../src/users.rs?raw';
import { events } from '../fixtures';
import { auditParts, eventParts, eventState, eventText } from './events';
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
  expect(says('clock', 'stepped')).toBe(
    'The clock of the gateway jumped. Sample times around this moment can be wrong',
  );
  expect(says('clock', 'not_set')).toBe('The clock of the gateway is not set. Sample times are wrong');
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

test('the name stands apart from the text, so that it can be a link', () => {
  expect(eventParts(event('sink', 'connected'), 'en')).toEqual({
    before: 'Output ',
    name: 'press-01',
    after: ' is connected to its broker again',
  });
  expect(eventParts(event('connection', 'down', 'timeout', 'a\u202e'), 'id')).toEqual({
    before: '',
    name: 'a\ufffd',
    after: ' tidak menjawab. Perangkat tidak menjawab tepat waktu.',
  });
  expect(eventParts(event('started', null), 'en')).toEqual({ before: 'Gateway started', name: '', after: '' });
  expect(eventParts(event('disk', 'full'), 'en')).toEqual({ before: 'disk ', name: 'press-01', after: ' full' });
});

test('an event has the mark of the fault that begins with it', () => {
  const state = (...args: Parameters<typeof event>) => eventState(event(...args));
  expect(state('connection', 'down', 'timeout')).toBe('fault');
  expect(state('connection', 'degraded', 'timeout')).toBe('warn');
  expect(state('connection', 'stopped', 'auth')).toBe('fault');
  // As before a restart: nothing went wrong.
  expect(state('connection', 'stopped')).toBe('ok');
  expect(state('sink', 'disconnected')).toBe('fault');
  expect(state('reload', 'failed', 'reload_invalid')).toBe('warn');
  expect(state('clock', 'stepped')).toBe('warn');
  expect(state('login', 'denied', '10.0.0.7')).toBe('warn');
  for (const [kind, name] of [['connection', 'online'], ['connection', 'removed'], ['sink', 'connected'], ['started', null], ['reload', 'applied'], ['login', 'ok'], ['disk', 'full']] as const) {
    expect(state(kind, name), `${kind} ${name}`).toBe('ok');
  }
});

const audit = (action: string, result: string | null, actor = 'ana', address: string | null = '10.0.0.7') => {
  const say = (lang: 'en' | 'id') => {
    const { before, name, after } = auditParts(event(action, result, address, actor), lang);
    return before + name + after;
  };
  return [say('en'), say('id')];
};

test('the entries of the web service say who did what from where', () => {
  expect(audit('login', 'ok')).toEqual(['ana signed in. Address: 10.0.0.7', 'ana masuk. Alamat: 10.0.0.7']);
  expect(audit('logout', 'ok')).toEqual(['ana signed out. Address: 10.0.0.7', 'ana keluar. Alamat: 10.0.0.7']);
  expect(audit('login', 'denied')).toEqual([
    'Sign-in as ana failed: the password was wrong. Address: 10.0.0.7',
    'Gagal masuk sebagai ana: kata sandinya salah. Alamat: 10.0.0.7',
  ]);
  expect(audit('login', 'denied', 'unknown')).toEqual([
    'Sign-in failed: no user has the name that was typed. Address: 10.0.0.7',
    'Gagal masuk: tidak ada pengguna dengan nama yang diketik. Alamat: 10.0.0.7',
  ]);
  expect(audit('login', 'ok', 'ana', null)[0]).toBe('ana signed in');
  // The address is no error code.
  expect(auditParts(event('login', 'ok', '::1', 'ana'), 'en')).toEqual({ before: '', name: 'ana', after: ' signed in. Address: ::1' });
});

test('a test or browse names its connection, and a refused secret without a name reads right', () => {
  expect(audit('config-test-read:plc-1', 'ok', 'ana', null)).toEqual([
    'ana tested reading values of the connection plc-1',
    'ana menguji baca nilai koneksi plc-1',
  ]);
  expect(audit('config-test-read:plc-1', 'busy', 'ana', null)[0]).toBe(
    'ana could not test reading values of the connection plc-1 (busy)',
  );
  expect(audit('config-browse:ua', 'ok', 'ana', null)[0]).toContain('ua');
  expect(audit('config-browse:ua', 'forbidden', 'ana', null)[0]).toContain('ua (forbidden)');
  expect(audit('config-test-read', 'ok', 'ana', null)[0]).toBe('ana tested reading values of a connection');
  expect(audit('secret-set', 'forbidden', 'ana', null)).toEqual([
    'ana could not set a secret (forbidden)',
    'ana tidak bisa mengisi rahasia (forbidden)',
  ]);
});

test('every action and result in the source of the web service has a text in both languages', () => {
  const code = server.split('#[cfg(test)]')[0]!;
  const calls = [...code.matchAll(/\.audit\(([^;]*?)"(\w+)",\s*"(\w+)",\s*peer,?\s*\)/g)];
  // 19 more calls get the action or the result from a variable, or end in `writer.peer`.
  expect(calls).toHaveLength(code.match(/\.audit\(/g)!.length - 19);
  const actions = new Set([...code.matchAll(/"(config-[a-z-]+)"/g)].map(([, action]) => action!));
  expect(actions.size).toBe(13);
  expect(code).toContain('"secret-list"');
  expect(code).toContain('"secret-set:{name}"');
  expect(code).toContain('"first-run"');
  expect(code).toContain('"identity"');
  for (const action of [...actions, 'first-run', 'secret-list', 'secret-set:plc', 'identity:plc']) {
    for (const result of ['ok', 'forbidden']) {
      const [en, id] = audit(action, result);
      expect(en, action).not.toBe(id);
      expect(en, action).not.toContain(action);
    }
  }
  for (const action of ['user-list', 'user-add', 'user-change', 'user-remove', 'password-change']) {
    expect(code).toContain(`"${action}"`);
    for (const result of ['ok', 'forbidden']) {
      const [en, id] = audit(action === 'password-change' || action === 'user-list' ? action : `${action}:ana`, result);
      expect(en, action).not.toBe(id);
      // Who did it is said, and nothing is left to fill in.
      expect(en, action).toContain('ana');
      expect(`${en} ${id}`, action).not.toContain('{');
      expect(en, action).not.toContain(action);
    }
  }
  const found = calls.map(([, , action, result]) => `${action} ${result}`);
  // The directory sign-in records the same two.
  expect([...new Set(found)].sort()).toEqual(['login denied', 'login ok', 'logout ok']);
  for (const name of found) {
    const [action, result] = name.split(' ');
    const [en, id] = audit(action!, result!);
    expect(en, name).not.toBe(id);
    expect(en, name).not.toBe(`${action} ana ${result}. Address: 10.0.0.7`);
  }
  // The word for a name that is not kept.
  expect(calls.filter(([, actor]) => actor!.includes('else { UNKNOWN }'))).toHaveLength(1);
  expect(users).toContain('const UNKNOWN: &str = "unknown";');
});

test('an unknown action or result is shown itself', () => {
  expect(audit('export', 'ok')[0]).toBe('export ana ok. Address: 10.0.0.7');
  expect(audit('login', 'locked', 'a\nb', null)[0]).toBe('login a\u240ab locked');
  expect(audit('constructor', null, 'ana', null)[1]).toBe('constructor ana');
});

test('what agents do and what is done with them is said in words', () => {
  expect(audit('agent-create:bot', 'ok', 'ana', null)[0]).toBe('ana made a token for the agent bot');
  expect(audit('agent-propose', 'ok', 'agent:bot', null)[1]).toBe('agent:bot mengusulkan perubahan');
  expect(audit('agent-check', 'ok', 'agent:bot', null)).toEqual([
    'agent:bot checked a change',
    'agent:bot memeriksa perubahan',
  ]);
  expect(audit('agent-test-read:plc-1', 'ok', 'agent:bot', null)[0]).toBe(
    'agent:bot tested reading values of the connection plc-1',
  );
  expect(audit('proposal-apply', 'changed', 'ana', null)[0]).toBe('ana could not apply a proposal (changed)');
});
