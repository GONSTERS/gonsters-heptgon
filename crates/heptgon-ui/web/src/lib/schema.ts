// Form fields from the generated config schema (FR-U04).

export interface Schema {
  $ref?: string;
  $defs?: Record<string, Schema>;
  type?: string | string[];
  anyOf?: Schema[];
  oneOf?: Schema[];
  enum?: unknown[];
  properties?: Record<string, Schema>;
  additionalProperties?: boolean | Schema;
  items?: Schema;
  required?: string[];
  description?: string;
  minimum?: number;
  maximum?: number;
  /** Set in the config schema: the value is a secret reference. */
  'x-secret'?: boolean;
}

/**
 * `object` without `fields` is a map with free keys, `list` without `fields` a list of texts and
 * `list` with `fields` a list of blocks.
 */
export interface Field {
  key: string;
  /** Shown in place of the key. */
  label?: string;
  kind: 'text' | 'number' | 'bool' | 'choice' | 'list' | 'object';
  required: boolean;
  help: string;
  choices?: string[];
  fields?: Field[];
  /** `text` only: the value is a secret reference. */
  secret?: boolean;
  /** `number` only. */
  integer?: boolean;
  min?: number;
  max?: number;
}

/** What names an entry and where it is. The schema has the keys in the order of the alphabet. */
const FIRST = ['id', 'connector', 'type', 'address', 'host', 'endpoint', 'url', 'port'];
const rank = (key: string) => FIRST.indexOf(key) + 1 || FIRST.length + 1;

/** The fields of one block in `$defs`: those of `FIRST`, then the others in the order of the schema. */
export function fields(schema: Schema, def: string): Field[] {
  const block = schema.$defs?.[def];
  const required = block?.required ?? [];
  return Object.entries(block?.properties ?? {})
    .toSorted(([a], [b]) => rank(a) - rank(b))
    .map(([key, property]) => ({
      key,
      required: required.includes(key),
      help: property.description ?? '',
      ...shape(schema, property, key),
    }));
}

function shape(
  schema: Schema,
  s: Schema,
  key: string,
): Omit<Field, 'key' | 'required' | 'help'> {
  // Optional blocks are `anyOf: [$ref, null]`, optional values `type: [..., "null"]`.
  const real = (s.anyOf ?? s.oneOf)?.find((o) => o.type !== 'null') ?? s;
  if (real.$ref) {
    return { kind: 'object', fields: fields(schema, real.$ref.slice('#/$defs/'.length)) };
  }
  if (real.enum) {
    return { kind: 'choice', choices: real.enum.filter((v) => v !== null).map(String) };
  }
  switch ([real.type].flat().find((t) => t !== 'null')) {
    case 'string':
      return { kind: 'text', secret: real['x-secret'] };
    case 'boolean':
      return { kind: 'bool' };
    case 'integer':
    case 'number':
      return {
        kind: 'number',
        integer: [real.type].flat().includes('integer'),
        min: real.minimum,
        max: real.maximum,
      };
    case 'array':
      return real.items?.$ref
        ? { kind: 'list', fields: shape(schema, real.items, key).fields }
        : { kind: 'list' };
    case 'object':
      // A map of secret references: its entries are masked.
      return { kind: 'object', secret: s['x-secret'] };
    default:
      throw new Error(`no form field for ${key}`);
  }
}

/**
 * The fields of a connection with this connector. Each block of `RawConnection` belongs to the
 * connector of the same name, so the blocks are also the connectors to choose from.
 */
export function connectionFields(schema: Schema, connector: string): Field[] {
  const all = fields(schema, 'RawConnection');
  const blocks = all.filter((f) => f.kind === 'object' && f.fields).map((f) => f.key);
  const own = all
    .filter((f) => !blocks.includes(f.key))
    .map((f): Field => (f.key === 'connector' ? { ...f, kind: 'choice', choices: blocks } : f));
  // The block holds the address of the device, so it follows the choice of the connector.
  const block = all.find((f) => f.key === connector && blocks.includes(f.key));
  if (block) own.splice(own.findIndex((f) => f.key === 'connector') + 1, 0, block);
  return own;
}

/** What was typed for a field that holds one value or a list of texts. `undefined` removes the key. */
export function readValue(f: Field, typed: string): unknown {
  if (typed === '') return undefined;
  if (f.kind === 'bool') return typed === 'true' ? true : typed === 'false' ? false : typed;
  if (f.kind === 'list') {
    const lines = typed.split(/\r?\n/).filter(Boolean);
    return lines.length ? lines : undefined;
  }
  if (f.kind !== 'number') return typed;
  // What cannot be a number without loss is passed on as typed, so that the check refuses it.
  const trimmed = typed.trim();
  const n = Number(trimmed);
  return /^-?(\d+(\.\d+)?|\.\d+)([eE][+-]?\d+)?$/.test(trimmed) && exactly(f, n) ? n : typed;
}

/** Whether the browser holds this number without loss. */
export const exactly = (f: Field, n: number) =>
  Number.isFinite(n) && (!f.integer || !Number.isInteger(n) || Number.isSafeInteger(n));
