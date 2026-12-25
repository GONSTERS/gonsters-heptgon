/** A point path from the name of a browsed node: one segment of the config, not in `taken`. */
export function nodePath(name: string, taken: Set<string>): string {
  const base =
    name
      .replace(/[^A-Za-z0-9._-]+/g, '_')
      .replace(/^[._-]+|_+$/g, '')
      .slice(0, 64) || 'node';
  let path = base;
  for (let n = 2; taken.has(path); n++) path = `${base.slice(0, 63 - String(n).length)}_${n}`;
  taken.add(path);
  return path;
}
