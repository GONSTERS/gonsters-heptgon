// The unapplied config of each user. It lives as long as the page, so it outlasts the screens and
// the session, and what was sent is remembered until its answer is there.

import { ApiError, post } from './api';
import type { ConfigCheck, ReloadResult } from './types';

/** Longer than the server takes to apply and, if that fails, to put the old file back. */
const APPLY_LIMIT = 300_000;
/** The server waits 60 s for the daemon. */
const CHECK_LIMIT = 90_000;

export type Draft = {
  /** Raw text of the draft, with the line ends of the file. `null` before the file was read. */
  text: string | null;
  /** The file that the draft started from. `null` for a text that was opened as a draft. */
  base: { text: string; sha256: string } | null;
  /** The file is no longer the base. */
  stale: boolean;
  /** An earlier draft that another text replaced. */
  kept: string | null;
  note: string;
  busy: '' | 'check' | 'apply';
  /** The last check, of this text against this file. */
  checked: { text: string; sha256: string; result: ConfigCheck } | null;
  problem: { action: 'check' | 'apply'; error: ApiError } | null;
  done: ReloadResult['result'] | null;
  /** Grows when the file has to be read again. */
  round: number;
};

export const drafts = $state<Record<string, Draft>>({});

export function draftOf(user: string): Draft {
  drafts[user] ??= {
    text: null,
    base: null,
    stale: false,
    kept: null,
    note: '',
    busy: '',
    checked: null,
    problem: null,
    done: null,
    round: 0,
  };
  return drafts[user];
}

/** There is text that is not in the file. */
export function isDirty(draft: Draft | undefined): boolean {
  return !!draft && draft.text !== null && draft.text !== draft.base?.text;
}

/** Closing the page or signing out would lose something. */
export function unsaved(draft: Draft | undefined): boolean {
  return isDirty(draft) || !!draft?.kept;
}

/** Takes up the file as it is now. A changed draft stays, and is stale if the file is another. */
export function follow(draft: Draft, file: { text: string; sha256: string }) {
  if (!isDirty(draft) || draft.text === file.text) {
    if (draft.base?.sha256 !== file.sha256) draft.checked = null;
    draft.text = file.text;
    draft.base = { ...file };
  }
  draft.base ??= { ...file };
  draft.stale = draft.base.sha256 !== file.sha256;
}

/** Leaves the draft and takes the file, keeping the text to copy from. */
export function takeFile(draft: Draft, file: { text: string; sha256: string }) {
  draft.kept = draft.text;
  draft.text = null;
  draft.problem = null;
  follow(draft, file);
}

/**
 * Makes `text`, for example an earlier version, the draft of `user`; an unapplied draft is kept
 * beside it. Nothing is sent. `false` while an apply runs: then nothing changes.
 */
export function useVersion(user: string, text: string): boolean {
  const draft = draftOf(user);
  if (draft.busy === 'apply') return false;
  if (isDirty(draft)) draft.kept = draft.text;
  draft.text = text;
  draft.base = null;
  draft.stale = false;
  draft.checked = draft.problem = draft.done = null;
  return true;
}

export async function checkDraft(draft: Draft) {
  const { text, base } = draft;
  if (draft.busy || text === null || !base) return;
  draft.busy = 'check';
  draft.checked = draft.problem = draft.done = null;
  try {
    const result = await post<ConfigCheck>('/api/config/check', { text }, CHECK_LIMIT);
    draft.checked = { text, sha256: base.sha256, result };
  } catch (e) {
    draft.problem = { action: 'check', error: e as ApiError };
    draft.round++;
  } finally {
    draft.busy = '';
  }
}

export async function applyDraft(draft: Draft) {
  const { text, base, note } = draft;
  if (draft.busy || text === null || !base) return;
  draft.busy = 'apply';
  draft.problem = draft.done = null;
  try {
    const answer = await post<{ version: { sha256: string }; result: ReloadResult }>(
      '/api/config/apply',
      { base_sha256: base.sha256, text, note },
      APPLY_LIMIT,
    );
    draft.base = { text, sha256: answer.version.sha256 };
    draft.done = answer.result.result;
    draft.stale = false;
    draft.note = '';
    draft.checked = null;
  } catch (e) {
    const error = e as ApiError;
    draft.problem = { action: 'apply', error };
    const check = (error.body as { check?: ConfigCheck } | undefined)?.check;
    draft.checked = check ? { text, sha256: base.sha256, result: check } : null;
  } finally {
    draft.busy = '';
    draft.round++;
  }
}
