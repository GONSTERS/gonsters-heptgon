export type SignedIn = { user: string; role: 'viewer' | 'engineer' };

/** Who is signed in, and what the frame shows of the gateway. */
export const session = $state<{
  user: SignedIn | null;
  /** The server ended the session while the page was in use. */
  ended: boolean;
  /** Node id of the gateway, empty while it is not known. */
  node: string;
}>({ user: null, ended: false, node: '' });

/** Run when the server ends the session, while the pages are still there. */
export const ending = { run: () => {} };
