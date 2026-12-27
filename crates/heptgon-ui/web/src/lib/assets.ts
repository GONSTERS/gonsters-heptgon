import type { Config } from './types';

export type Kind = 'enterprise' | 'site' | 'area' | 'line' | 'asset' | 'dataset';

export type AssetPoint = {
  connection: string;
  asset: string;
  path: string;
  /** The last level of the path, without its datasets. */
  name: string;
  topic: string | null;
  /** Of this point among those of its connection, as the gateway lists them. */
  index: number;
};

export type Node = {
  /** Unique: the kinds and names from the top. */
  key: string;
  name: string;
  kind: Kind;
  nodes: Node[];
  points: AssetPoint[];
  /** Points in this node and all below it. */
  total: number;
};

export type Row = { depth: number } & ({ node: Node; point?: undefined } | { point: AssetPoint; node?: undefined });

/** Rows of one page that are points. */
const ROWS = 200;
/** Connections of one page: each is asked for its values. */
const CONNECTIONS = 10;
/** Most values of one answer. */
const VALUES = 500;

/**
 * Enterprise, site, the levels of the asset, the datasets of the point paths, and the points. In the
 * order of the config.
 */
export function hierarchy(config: Config): Node[] {
  const top: Node[] = [];
  const known = new Map<string, Node>();
  for (const { id, asset, points } of config.connections) {
    const levels = asset.split('/');
    // The default hierarchy ends in a line and an asset; levels above them are areas.
    const above: [Kind, string][] = levels.map((name, i) => [
      i === levels.length - 1 ? 'asset' : i === levels.length - 2 ? 'line' : 'area',
      name,
    ]);
    if (config.node) above.unshift(['enterprise', config.node.enterprise], ['site', config.node.site]);
    points.forEach(({ path, topic }, index) => {
      const folders = path.split('/');
      const name = folders.pop()!;
      let level = top;
      let key = '';
      let node: Node | undefined;
      for (const [kind, part] of [...above, ...folders.map((f): [Kind, string] => ['dataset', f])]) {
        key += `/${kind}:${part}`;
        node = known.get(key);
        if (!node) {
          node = { key, name: part, kind, nodes: [], points: [], total: 0 };
          known.set(key, node);
          level.push(node);
        }
        node.total++;
        level = node.nodes;
      }
      node!.points.push({ connection: id, asset, path, name, topic, index });
    });
  }
  return top;
}

/** The nodes that hold one of these points. */
export function filter(nodes: Node[], needle: string): Node[] {
  return nodes.flatMap((node) => {
    const points = node.points.filter((p) => `${p.asset}/${p.path}`.toLowerCase().includes(needle));
    const below = filter(node.nodes, needle);
    const total = below.reduce((sum, n) => sum + n.total, points.length);
    return total ? [{ ...node, nodes: below, points, total }] : [];
  });
}

/** The keys of all nodes, or of those above `depth`. */
export function keys(nodes: Node[], depth = Infinity): string[] {
  return depth ? nodes.flatMap((n) => [n.key, ...keys(n.nodes, depth - 1)]) : [];
}

/** The rows of the tree as it is shown: a closed node hides what is below it. */
export function rows(nodes: Node[], open: ReadonlySet<string>, depth = 0): Row[] {
  return nodes.flatMap((node): Row[] => [
    { depth, node },
    ...(open.has(node.key)
      ? [...rows(node.nodes, open, depth + 1), ...node.points.map((point) => ({ depth: depth + 1, point }))]
      : []),
  ]);
}

/** Pages with a limit of points and connections. Each begins with the nodes above its first row. */
export function pages(all: Row[]): Row[][] {
  const out: Row[][] = [];
  const above: Row[] = [];
  let connections = new Set<string>();
  let points = 0;
  let page: Row[] | undefined;
  for (const row of all) {
    above.length = row.depth;
    const connection = row.point?.connection;
    const full =
      !!connection && (points === ROWS || (!connections.has(connection) && connections.size === CONNECTIONS));
    if (!page || full) {
      out.push((page = [...above]));
      connections = new Set();
      points = 0;
    }
    page.push(row);
    if (connection) {
      connections.add(connection);
      points++;
    } else above[row.depth] = row;
  }
  return out;
}

/** The requests that give the values of `points`. */
export function windows(points: AssetPoint[]): { connection: string; offset: number; limit: number }[] {
  const by = new Map<string, AssetPoint[]>();
  for (const point of points) by.set(point.connection, [...(by.get(point.connection) ?? []), point]);
  return [...by].flatMap(([connection, of]) => {
    const out: { connection: string; offset: number; limit: number }[] = [];
    for (const { index } of of.toSorted((a, b) => a.index - b.index)) {
      const last = out.at(-1);
      if (last && index < last.offset + VALUES) last.limit = index - last.offset + 1;
      else out.push({ connection, offset: index, limit: 1 });
    }
    return out;
  });
}
