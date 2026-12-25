import { expect, test } from 'vitest';
import { summarise } from './proposals';

const lists = (connections: object[], sinks: object[] = []) => ({
  connections: connections.map((value) => ({ id: (value as { id: string }).id, value })),
  sinks: sinks.map((value) => ({ id: (value as { id: string }).id, value })),
});
const press = { id: 'press', asset: 'a', opcua: { endpoint: 'opc.tcp://a:4840' }, points: [{ path: 'p', address: 'x' }] };
const sink = { id: 's', url: 'mqtt://a' };

test('a changed address, a new one and removals stand first', () => {
  const before = lists([press, { id: 'gone' }], [sink]);
  const after = lists(
    [{ ...press, opcua: { endpoint: 'opc.tcp://evil:4840' }, points: [] }],
    [sink, { id: 'new', url: 'mqtt://b', host: 'h' }],
  );
  const { first, entries } = summarise(before, after);
  expect(first).toEqual([
    { what: 'address', kind: 'connection', id: 'press', key: 'opcua.endpoint', from: 'opc.tcp://a:4840', to: 'opc.tcp://evil:4840' },
    { what: 'points_removed', kind: 'connection', id: 'press', paths: ['p'] },
    { what: 'removed', kind: 'connection', id: 'gone' },
    { what: 'address', kind: 'sink', id: 'new', key: 'url', from: undefined, to: 'mqtt://b' },
    { what: 'address', kind: 'sink', id: 'new', key: 'host', from: undefined, to: 'h' },
  ]);
  expect(entries).toEqual([
    { op: 'changed', kind: 'connection', id: 'press', keys: ['opcua.endpoint', 'points'] },
    { op: 'removed', kind: 'connection', id: 'gone', keys: [] },
    { op: 'added', kind: 'sink', id: 'new', keys: [] },
  ]);
});

test('other settings are not addresses, and the order of keys does not matter', () => {
  const before = lists([press]);
  const after = lists([{ points: press.points, opcua: press.opcua, asset: 'z', id: 'press' }]);
  expect(summarise(before, after)).toEqual({
    first: [],
    entries: [{ op: 'changed', kind: 'connection', id: 'press', keys: ['asset'] }],
  });
});
