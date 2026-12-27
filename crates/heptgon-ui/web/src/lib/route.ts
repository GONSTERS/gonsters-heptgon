export const SCREENS = ['overview', 'connections', 'assets', 'outputs', 'alarms', 'activity', 'fleet', 'yaml', 'changes', 'agents', 'proposals', 'users'] as const;
/** Below the screens in the navigation. */
export const HELP = ['manual', 'about'] as const;
/** The navigation, in groups. */
export const GROUPS = [
  ['monitor', ['overview', 'connections', 'assets', 'outputs', 'alarms', 'activity', 'fleet']],
  ['configure', ['yaml', 'changes', 'agents', 'proposals', 'users']],
  ['help', HELP],
] as const;
/** What only an Engineer has in the navigation: the config file and what agents may do with it. */
export const FOR_ENGINEERS: readonly Screen[] = ['yaml', 'changes', 'agents', 'proposals', 'users'];
export type Screen = (typeof SCREENS)[number] | (typeof HELP)[number];
export type Route =
  | { name: Screen }
  /** The first config of an install. Not in the navigation. */
  | { name: 'start' }
  /** The own password. In the menu of the user. */
  | { name: 'account' }
  | { name: 'connection'; id: string; search?: string }
  /** A form: without `id` for a new entry. */
  | { name: 'edit'; kind: 'connection' | 'sink'; id?: string };

/** The page of a connection, with a search for its points if one is given. */
export function connectionHash(id: string, search = ''): string {
  return `#connection/${encodeURIComponent(id)}${search && `?q=${encodeURIComponent(search)}`}`;
}

export function editHash(kind: 'connection' | 'sink', id?: string): string {
  return `#edit/${kind}${id === undefined ? '' : `/${encodeURIComponent(id)}`}`;
}

/** The route of a hash, or `null` if there is none. */
export function parse(hash: string): Route | null {
  if (hash === '#start') return { name: 'start' };
  if (hash === '#account') return { name: 'account' };
  const [, id, search] = /^#connection\/([^/?]+)(?:\?q=([^/?&]*))?$/.exec(hash) ?? [];
  if (id) {
    try {
      const route = { name: 'connection', id: decodeURIComponent(id) } as const;
      return search ? { ...route, search: decodeURIComponent(search) } : route;
    } catch {
      return null;
    }
  }
  const [, kind, entry] = /^#edit\/(connection|sink)(?:\/([^/?]+))?$/.exec(hash) ?? [];
  if (kind === 'connection' || kind === 'sink') {
    try {
      const route = { name: 'edit', kind } as const;
      return entry ? { ...route, id: decodeURIComponent(entry) } : route;
    } catch {
      return null;
    }
  }
  const name = [...SCREENS, ...HELP].find((screen) => hash === `#${screen}`);
  return name ? { name } : null;
}
