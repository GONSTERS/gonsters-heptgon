import { tree, type Branch, type Point } from './tree';
import type { Config } from './types';

export type AssetPoint = Point & {
  asset: string;
  /** Of this point among those of its connection, as the gateway lists them. */
  index: number;
};

/** Rows of one page. */
const ROWS = 200;
/** Connections of one page: each is asked for its values. */
const CONNECTIONS = 10;
/** Most values of one answer. */
const VALUES = 500;

/** All points, those of one asset together, in the order of the hierarchy. */
export function assetPoints(config: Config): AssetPoint[] {
  const seen = new Map<string, number>();
  const out: AssetPoint[] = [];
  const walk = (branch: Branch) => {
    for (const point of branch.points) {
      const index = seen.get(point.connection) ?? 0;
      seen.set(point.connection, index + 1);
      out.push({ ...point, asset: branch.key, index });
    }
    branch.branches.forEach(walk);
  };
  tree(config).forEach(walk);
  return out;
}

export function pages(points: AssetPoint[]): AssetPoint[][] {
  const out: AssetPoint[][] = [];
  let connections = new Set<string>();
  for (const point of points) {
    let page = out.at(-1);
    const full =
      !page || page.length === ROWS || (!connections.has(point.connection) && connections.size === CONNECTIONS);
    if (full) {
      out.push((page = []));
      connections = new Set();
    }
    connections.add(point.connection);
    page!.push(point);
  }
  return out;
}

/** The requests that give the values of `rows`. */
export function windows(rows: AssetPoint[]): { connection: string; offset: number; limit: number }[] {
  const by = new Map<string, AssetPoint[]>();
  for (const row of rows) by.set(row.connection, [...(by.get(row.connection) ?? []), row]);
  return [...by].flatMap(([connection, points]) => {
    const out: { connection: string; offset: number; limit: number }[] = [];
    for (const { index } of points.toSorted((a, b) => a.index - b.index)) {
      const last = out.at(-1);
      if (last && index < last.offset + VALUES) last.limit = index - last.offset + 1;
      else out.push({ connection, offset: index, limit: 1 });
    }
    return out;
  });
}
