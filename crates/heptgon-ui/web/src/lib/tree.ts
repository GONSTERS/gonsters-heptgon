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
