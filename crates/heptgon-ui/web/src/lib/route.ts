export const SCREENS = ['overview', 'connections', 'assets', 'outputs', 'activity', 'yaml', 'changes'] as const;
export type Screen = (typeof SCREENS)[number];
export type Route = { name: Screen } | { name: 'connection'; id: string; search?: string };

/** The page of a connection, with a search for its points if one is given. */
export function connectionHash(id: string, search = ''): string {
  return `#connection/${encodeURIComponent(id)}${search && `?q=${encodeURIComponent(search)}`}`;
}

/** The route of a hash, or `null` if there is none. */
export function parse(hash: string): Route | null {
  const [, id, search] = /^#connection\/([^/?]+)(?:\?q=([^/?&]*))?$/.exec(hash) ?? [];
  if (id) {
    try {
      const route = { name: 'connection', id: decodeURIComponent(id) } as const;
      return search ? { ...route, search: decodeURIComponent(search) } : route;
    } catch {
      return null;
    }
  }
  const name = SCREENS.find((screen) => hash === `#${screen}`);
  return name ? { name } : null;
}
