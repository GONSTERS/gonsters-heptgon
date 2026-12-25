export type SignedIn = { user: string; role: 'viewer' | 'engineer' };

/** Who is signed in, and what the frame shows of the gateway. */
export const session = $state<{
  user: SignedIn | null;
  /** The server ended the session while the page was in use. */
  ended: boolean;
  /** Node id of the gateway, empty while it is not known. */
  node: string;
}>({ user: null, ended: false, node: '' });

/** The input of a form that the end of a session closed. */
export type Held = {
  user: string;
  form: string;
  start: Record<string, unknown>;
  value: Record<string, unknown>;
  pasted: string;
  /** First run only: what was entered for other connectors. */
  others?: unknown;
};

/** `run` when the server ends the session, while the pages are still there. */
export const ending: { run: () => void; held?: Held } = { run: () => {} };
