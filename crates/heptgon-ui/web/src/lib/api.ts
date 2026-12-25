import { untrack } from 'svelte';
import { ending, session, type SignedIn } from './session.svelte';
import type { EventPage } from './types';

/** Longer than the server waits for anything. */
const REQUEST_LIMIT = 30_000;
const ACTIVE_FOR = 60_000;

let lastInput = -Infinity;
for (const kind of ['keydown', 'click', 'touchstart']) {
  const options = { capture: true, passive: true };
  addEventListener(kind, () => (lastInput = performance.now()), options);
}

export class ApiError extends Error {
  /**
   * @param status HTTP status, 0 when there was no answer
   * @param code `code` of the server, or `no_connection`, or the status when the answer has no code
   * @param retryAfter seconds to wait, 0 if the server did not say
   */
  constructor(
    readonly status: number,
    readonly code: string,
    readonly retryAfter = 0,
    /** The answer of the server, for what it says besides the code. */
    readonly body?: unknown,
  ) {
    super(code);
  }
}

async function request(
  method: string,
  path: string,
  body?: unknown,
  limit = REQUEST_LIMIT,
  signal?: AbortSignal,
): Promise<unknown> {
  const user = untrack(() => session.user);
  const headers: Record<string, string> = {};
  if (performance.now() - lastInput < ACTIVE_FOR) headers['X-Heptgon-Active'] = '1';
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  let response: Response;
  let text: string;
  try {
    response = await fetch(path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.any([AbortSignal.timeout(limit), ...(signal ? [signal] : [])]),
    });
    text = await response.text();
  } catch {
    throw new ApiError(0, 'no_connection');
  }
  let json: unknown;
  try {
    json = text ? JSON.parse(text) : undefined;
  } catch {
    throw new ApiError(response.status, String(response.status));
  }
  if (response.ok) return json;
  const code = (json as { code?: unknown } | null | undefined)?.code;
  const error = new ApiError(
    response.status,
    typeof code === 'string' ? code : String(response.status),
    Number(response.headers.get('Retry-After')) || 0,
    json,
  );
  // Only for the session the request was sent in: a late answer does not end the next one.
  if (error.status === 401 && code === 'signed_out' && user && session.user === user) {
    ending.run();
    session.ended = true;
    session.user = null;
  }
  throw error;
}

/**
 * Reads from the server. Throws only `ApiError`, also when `signal` ends the request. The end of the
 * session leads to sign-in by itself.
 */
export function get<T>(path: string, limit?: number, signal?: AbortSignal): Promise<T> {
  return request('GET', path, undefined, limit, signal) as Promise<T>;
}

/** Sends JSON. Throws only `ApiError`, like `get`. */
export function post<T>(path: string, body: unknown, limit?: number): Promise<T> {
  return request('POST', path, body, limit) as Promise<T>;
}

export function put(path: string, body: unknown): Promise<unknown> {
  return request('PUT', path, body);
}

export function remove(path: string): Promise<unknown> {
  return request('DELETE', path);
}

/**
 * What a log has after its entry `last`, or all of it when its service has started again: then the
 * numbers begin again.
 */
export async function getNews(path: string, last?: { epoch: string; id: number }): Promise<EventPage> {
  const page = await get<EventPage>(`${path}?after=${last?.id ?? 0}`);
  return last && page.epoch !== last.epoch ? get<EventPage>(`${path}?after=0`) : page;
}

/** Takes up the session of the cookie. */
export async function resume() {
  session.user = await get<SignedIn>('/api/session');
  session.ended = false;
}

/** Asks who is signed in now: another tab can have changed it, because all tabs share the cookie. */
export async function checkUser() {
  const before = session.user;
  if (!before) return;
  const { user, role } = await get<SignedIn>('/api/session');
  if (typeof user !== 'string' || session.user !== before) return;
  if (user !== before.user || role !== before.role) session.user = { user, role };
}

export async function signIn(user: string, password: string) {
  await request('POST', '/api/login', { user, password });
  await resume();
}

export async function signOut() {
  await request('POST', '/api/logout');
  delete ending.held;
  session.user = null;
  session.ended = false;
}
