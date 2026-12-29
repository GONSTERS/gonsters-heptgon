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

test('what changes a publish topic stands first: the asset of a connection, the type of an output', () => {
  expect(summarise(lists([press], [{ ...sink, type: 'mqtt-json' }]), lists([{ ...press, asset: 'z' }], [{ ...sink, type: 'mqtt-sparkplug' }])).first).toEqual([
    { what: 'address', kind: 'connection', id: 'press', key: 'asset', from: 'a', to: 'z' },
    { what: 'address', kind: 'sink', id: 's', key: 'type', from: 'mqtt-json', to: 'mqtt-sparkplug' },
  ]);
});

test('other settings are not addresses, and the order of keys does not matter', () => {
  const before = lists([press]);
  const after = lists([{ points: press.points, opcua: press.opcua, asset: 'a', interval_ms: 5, id: 'press' }]);
  expect(summarise(before, after)).toEqual({
    first: [],
    entries: [{ op: 'changed', kind: 'connection', id: 'press', keys: ['interval_ms'] }],
  });
});

test('routing settings, the sides of a template and the address of a point stand first', () => {
  const firstOf = (before: object, after: object) =>
    summarise(lists([before]), lists([after])).first.map((f) => (f.what === 'address' ? f.key : f.what));
  for (const [block, keys] of Object.entries({
    fins: ['dest_node', 'dest_network', 'dest_unit', 'source_node'],
    slmp: ['network', 'station', 'module_io'],
    s7: ['rack', 'slot'],
    eip: ['slot'],
    modbus: ['address_base'],
  })) {
    for (const key of keys) {
      expect(firstOf({ id: 'c', [block]: { [key]: 1 } }, { id: 'c', [block]: { [key]: 2 } })).toEqual([`${block}.${key}`]);
    }
  }
  for (const key of ['group_id', 'edge_node_id', 'primary_host_id']) {
    const of = (v: string) => summarise(lists([], [{ id: 's', [key]: v }]), lists([], [{ id: 's', [key]: `${v}2` }]));
    expect(of('a').first).toHaveLength(1);
  }
  const templated = { id: 'c', template: 'pump', params: { unit: '1' } };
  expect(firstOf(templated, { id: 'c' })).toEqual(['template', 'params.unit']);
  expect(firstOf(templated, { ...templated, params: { unit: '2' } })).toEqual(['params.unit']);

  const before = lists([{ id: 'c', points: [{ path: 'p', address: 'a', unit: 'C' }, { path: 'q', address: 'b' }] }]);
  const after = lists([{ id: 'c', points: [{ path: 'p', address: 'z', unit: 'F' }, { path: 'q', address: 'b' }] }]);
  expect(summarise(before, after)).toEqual({
    first: [{ what: 'point_addresses', kind: 'connection', id: 'c', points: [{ path: 'p', from: 'a', to: 'z' }] }],
    entries: [{ op: 'changed', kind: 'connection', id: 'c', keys: ['points'] }],
  });
});

test('a program, a certificate, a topic and a table stand first, and limits do not', () => {
  const keysOf = (kind: 'connection' | 'sink', value: object) => {
    const both = (v: object) => (kind === 'sink' ? lists([], [{ id: 'x', ...v }]) : lists([{ id: 'x', ...v }]));
    return summarise(both({}), both(value)).first.map((f) => (f.what === 'address' ? f.key : f.what));
  };
  expect(keysOf('connection', { plugin: { path: '/p', sha256: 'a', settings: { interval_ms: 1 } } })).toEqual([
    'plugin.path',
    'plugin.sha256',
    'plugin.settings.interval_ms',
  ]);
  expect(keysOf('connection', { processors: [{ path: '/p', interval_ms: 1 }] })).toEqual([
    'processors.0.path',
    'processors.0.interval_ms',
  ]);
  expect(keysOf('connection', { opcua: { trust_store: '/t', security_mode: 'none', username: 'u', sampling_ms: 1 } })).toEqual([
    'opcua.trust_store',
    'opcua.security_mode',
    'opcua.username',
  ]);
  expect(keysOf('sink', { topic: 't', table: 'u', ca_file: '/c', queue: { dir: '/q', max_bytes: 1 }, qos: 1, batch_max: 5 })).toEqual([
    'topic',
    'table',
    'ca_file',
    'queue.dir',
    'qos',
  ]);
});

test('points are told apart by their dataset, and queue limits that lose data stand first', () => {
  const at = (dataset: string, address: string) => ({ path: 'p', dataset, address });
  const before = lists([{ ...press, points: [at('a', '1'), at('b', '2')] }], [sink]);
  const after = lists(
    [{ ...press, points: [at('b', '2'), at('c', '1')] }],
    [{ ...sink, qos: 0, queue: { overflow: 'drop_oldest', max_age_s: 5 } }],
  );
  const { first } = summarise(before, after);
  expect(first).toEqual([
    { what: 'points_removed', kind: 'connection', id: 'press', paths: ['a/p'] },
    { what: 'address', kind: 'sink', id: 's', key: 'qos', from: undefined, to: '0' },
    { what: 'address', kind: 'sink', id: 's', key: 'queue.overflow', from: undefined, to: 'drop_oldest' },
  ]);
});
