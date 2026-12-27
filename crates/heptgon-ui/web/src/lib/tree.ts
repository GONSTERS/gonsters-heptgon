import type { Config } from './types';

export type Point = { path: string; topic: string | null; connection: string };
export type Branch = {
  /** The names from the top to this branch, separated by `/`. */
  key: string;
  name: string;
  branches: Branch[];
  points: Point[];
  /** Points in this branch and all below it. */
  total: number;
};

/** The levels of the hierarchy with the points of each asset, in the order of the config. */
export function tree(config: Config): Branch[] {
  const top: Branch[] = [];
  const known = new Map<string, Branch>();
  for (const { id, asset, points } of config.connections) {
    let level = top;
    let key = '';
    let branch: Branch | undefined;
    for (const name of asset.split('/')) {
      key = key ? `${key}/${name}` : name;
      branch = known.get(key);
      if (!branch) {
        branch = { key, name, branches: [], points: [], total: 0 };
        known.set(key, branch);
        level.push(branch);
      }
      branch.total += points.length;
      level = branch.branches;
    }
    for (const { path, topic } of points) branch!.points.push({ path, topic, connection: id });
  }
  return top;
}

/**
 * What of the tree has `needle` in the name of its asset or point: `line1/press01/temp` is matched
 * as one text, so a name of a level keeps all below it.
 */
export function search(branches: Branch[], needle: string): Branch[] {
  const wanted = needle.toLowerCase();
  const has = (text: string) => text.toLowerCase().includes(wanted);
  return branches.flatMap((branch) => {
    const below = search(branch.branches, needle);
    const points = branch.points.filter((p) => has(`${branch.key}/${p.path}`));
    if (!below.length && !points.length && !has(branch.key)) return [];
    const total = below.reduce((sum, b) => sum + b.total, points.length);
    return [{ ...branch, branches: below, points, total }];
  });
}
