export const SCREENS = ['overview', 'connections', 'assets', 'outputs', 'activity'] as const;
export type Screen = (typeof SCREENS)[number];
export type Route = { name: Screen } | { name: 'connection'; id: string };

export function connectionHash(id: string): string {
  return `#connection/${encodeURIComponent(id)}`;
}

/** The route of a hash, or `null` if there is none. */
export function parse(hash: string): Route | null {
  const id = /^#connection\/([^/]+)$/.exec(hash)?.[1];
  if (id) {
    try {
      return { name: 'connection', id: decodeURIComponent(id) };
    } catch {
      return null;
    }
  }
  const name = SCREENS.find((screen) => hash === `#${screen}`);
  return name ? { name } : null;
}
