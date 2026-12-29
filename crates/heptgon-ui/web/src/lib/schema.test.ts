import { expect, test } from 'vitest';
import raw from '../../../../../schemas/config/heptgon.schema.json?raw';
import { connectionFields, fields, type Field, type Schema } from './schema';

const schema = JSON.parse(raw) as Schema;
const by = (list: Field[]) => Object.fromEntries(list.map((f) => [f.key, f]));
const KINDS = ['text', 'number', 'bool', 'choice', 'list', 'object'];

function all(list: Field[]): Field[] {
  return list.flatMap((f) => [f, ...all(f.fields ?? [])]);
}

test('every block of the schema yields a field per property, each of a known kind', () => {
  for (const [name, def] of Object.entries(schema.$defs!)) {
    const list = fields(schema, name);
    expect(list.map((f) => f.key).toSorted(), name).toEqual(Object.keys(def.properties!).toSorted());
    for (const f of all(list)) expect(KINDS, `${name}.${f.key}`).toContain(f.kind);
  }
});

test('the kinds, the required marks and the help follow the schema', () => {
  const c = by(fields(schema, 'RawConnection'));
  expect(c.id).toMatchObject({ kind: 'text', required: true });
  expect(c.interval_ms).toMatchObject({ kind: 'number', required: false, integer: true, min: 0 });
  expect(c.params).toMatchObject({ kind: 'object' });
  expect(c.params!.fields).toBeUndefined();
  expect(c.points!.kind).toBe('list');
  expect(c.points!.fields!.map((f) => f.key)).toContain('address');
  expect(c.modbus).toMatchObject({ kind: 'object', help: '`modbus` connections only (ADR-0016).' });
  expect(by(c.modbus!.fields!).unit_id).toMatchObject({ kind: 'number', max: 255 });
  expect(by(fields(schema, 'RawNode')).hierarchy).toMatchObject({ kind: 'list' });
  expect(by(fields(schema, 'RawMqttIngest')).allow_own_namespace!.kind).toBe('bool');
  expect(by(fields(schema, 'RawScale')).factor).toMatchObject({ kind: 'number', integer: false });
});

test('a connection shows the block of its connector only, derived from the schema', () => {
  const keys = (connector: string) => connectionFields(schema, connector).map((f) => f.key);
  const connector = by(connectionFields(schema, 's7')).connector!;
  expect(connector.kind).toBe('choice');
  expect(connector.choices).toContain('modbus');
  expect(connector.choices).not.toContain('params');
  expect(connector.choices).toHaveLength(21);
  expect(keys('s7')).toContain('s7');
  expect(keys('s7')).not.toContain('modbus');
  expect(keys('')).toEqual(expect.arrayContaining(['id', 'params', 'points']));
  expect(keys('')).not.toContain('sim');
});

test('an enum is a choice, and an unknown shape is an error', () => {
  const s: Schema = { $defs: { A: { properties: { m: { enum: ['a', 'b'] } } } } };
  expect(fields(s, 'A')[0]).toMatchObject({ kind: 'choice', choices: ['a', 'b'] });
  const bad: Schema = { $defs: { A: { properties: { m: {} } } } };
  expect(() => fields(bad, 'A')).toThrow('m');
});

test('the schema marks every field that takes a secret reference', () => {
  const marked = Object.keys(schema.$defs!).flatMap((def) =>
    fields(schema, def).filter((f) => f.secret).map((f) => `${def}.${f.key}`),
  );
  expect(marked.sort()).toEqual([
    'RawHttp.bearer_token',
    'RawHttp.password',
    'RawMqttIngest.password',
    'RawOpcUa.password',
    'RawPlugin.secrets',
    'RawSink.password',
    'RawSnmp.auth_password',
    'RawSnmp.community',
    'RawSnmp.priv_password',
    'RawSparkplugIngest.password',
  ]);
});

test('the fields that name an entry come first', () => {
  const schema = JSON.parse(raw);
  const keys = (list: { key: string }[]) => list.map((f) => f.key);
  expect(keys(connectionFields(schema, 'modbus')).slice(0, 3)).toEqual(['id', 'connector', 'modbus']);
  expect(keys(fields(schema, 'RawSink')).slice(0, 3)).toEqual(['id', 'type', 'url']);
  const modbus = connectionFields(schema, 'modbus').find((f) => f.key === 'modbus')!;
  expect(['host', 'url', 'address']).toContain(modbus.fields![0]!.key);
});
