/** What a proposal does to the entries of the config, from `POST /api/config/items` of both texts. */

export type Entry = { id: string; value: unknown };
export type Lists = { connections: Entry[]; sinks: Entry[] };
export type Kind = 'connection' | 'sink';

/** What an Engineer has to see before the rest. */
export type First =
  | { what: 'address'; kind: Kind; id: string; key: string; from: string | undefined; to: string | undefined }
  | { what: 'point_addresses'; kind: Kind; id: string; points: { path: string; from: string; to: string }[] }
  | { what: 'removed'; kind: Kind; id: string }
  | { what: 'points_removed'; kind: Kind; id: string; paths: string[] };
export type Changed = { op: 'added' | 'removed' | 'changed'; kind: Kind; id: string; keys: string[] };

/**
 * Settings that only say how often and how much. Every other one stands first, also one that is
 * new in the config and nobody has thought of here.
 */
const HARMLESS =
  /^(id|interval_ms|timeout_ms|start_jitter_ms|max_\w+|batch_max|heartbeat_s|rebirth_min_interval_s|sim\..+|modbus\.max_\w+|opcua\.(sampling_ms|publishing_ms|queue_size)|s7\.pdu_size|queue|queue\.(max_bytes|max_age_s|fsync_interval_ms|inflight|replay_max_msgs_per_s))$/;

/** Every setting but the points, by its dotted name. */
function settings(value: unknown, prefix = '', out = new Map<string, string>()) {
  if (value && typeof value === 'object' && Object.keys(value).length) {
    for (const [key, inner] of Object.entries(value)) {
      if (prefix || key !== 'points') settings(inner, prefix ? `${prefix}.${key}` : key, out);
    }
  } else out.set(prefix, typeof value === 'string' ? value : JSON.stringify(value));
  return out;
}

type Point = { path?: unknown; dataset?: unknown; address?: unknown };

/** The name of a point as the Points screen writes it: two datasets may hold the same path. */
const named = (p: Point | undefined) => (typeof p?.dataset === 'string' ? `${p.dataset}/${String(p.path)}` : p?.path);

const points = (value: unknown): Point[] => {
  const list = (value as { points?: unknown } | null)?.points;
  return Array.isArray(list) ? list : [];
};
/** With the keys sorted: their order in the file means nothing. */
const canonical = (value: unknown) =>
  JSON.stringify(value, (_, v) =>
    v && typeof v === 'object' && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort()) : v,
  );

export function summarise(before: Lists, after: Lists): { first: First[]; entries: Changed[] } {
  const first: First[] = [];
  const entries: Changed[] = [];
  for (const kind of ['connection', 'sink'] as const) {
    const olds = new Map(before[`${kind}s`].map((e) => [e.id, e.value]));
    const news = new Map(after[`${kind}s`].map((e) => [e.id, e.value]));
    for (const id of new Set([...olds.keys(), ...news.keys()])) {
      if (!news.has(id)) {
        first.push({ what: 'removed', kind, id });
        entries.push({ op: 'removed', kind, id, keys: [] });
        continue;
      }
      const had = olds.has(id);
      const from = had ? settings(olds.get(id)) : new Map<string, string>();
      const to = settings(news.get(id));
      const keys = [...new Set([...from.keys(), ...to.keys()])].filter((k) => from.get(k) !== to.get(k));
      for (const key of keys.filter((k) => !HARMLESS.test(k))) {
        first.push({ what: 'address', kind, id, key, from: from.get(key), to: to.get(key) });
      }
      if (!had) {
        entries.push({ op: 'added', kind, id, keys: [] });
        continue;
      }
      const kept = new Set(points(news.get(id)).map((p) => canonical(named(p))));
      const gone = points(olds.get(id)).filter((p) => !kept.has(canonical(named(p))));
      if (gone.length) first.push({ what: 'points_removed', kind, id, paths: gone.map((p) => String(named(p))) });
      const addresses = new Map(points(olds.get(id)).map((p) => [canonical(named(p)), p?.address]));
      const moved = points(news.get(id)).flatMap((p) => {
        const at = canonical(named(p));
        if (!addresses.has(at) || canonical(addresses.get(at)) === canonical(p?.address)) return [];
        return [{ path: String(named(p)), from: String(addresses.get(at)), to: String(p?.address) }];
      });
      if (moved.length) first.push({ what: 'point_addresses', kind, id, points: moved });
      if (canonical(points(olds.get(id))) !== canonical(points(news.get(id)))) keys.push('points');
      if (keys.length) entries.push({ op: 'changed', kind, id, keys });
    }
  }
  return { first, entries };
}
