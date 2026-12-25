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
