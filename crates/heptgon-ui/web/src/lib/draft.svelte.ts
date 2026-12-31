// The unapplied config of each user. It lives as long as the page, so it outlasts the screens and
// the session, and what was sent is remembered until its answer is there.

import { ApiError, post } from './api';
import { t, type Key } from './i18n';
import type { ConfigCheck, ReloadResult } from './types';

/** Longer than the server takes to apply and, if that fails, to put the old file back. */
const APPLY_LIMIT = 300_000;
/** The server waits 60 s for the daemon. */
const CHECK_LIMIT = 90_000;

/** Codes of an apply after which it is certain that the file is as before. */
export const UNTOUCHED = new Set([
  'signed_out',
  'forbidden',
  'tls_required',
  'not_active',
  'bad_origin',
  'bad_request',
  'too_large',
  'apply_busy',
  'changed',
  'not_managed',
  'file_unreadable',
  'file_unparsable',
  'new_secret_reference',
  'scripts_admin',
  'invalid',
  'daemon_unreachable',
  'daemon_refused',
  'daemon_invalid',
]);

export type Draft = {
  /** Raw text of the draft, with the line ends of the file. `null` before the file was read. */
  text: string | null;
  /** The file that the draft started from. `null` for a text that was opened as a draft. */
  base: { text: string; sha256: string } | null;
  /** An apply ended without telling what the file holds, so no file can stand in for the text. */
  unsure: boolean;
  /** The file is no longer the base. */
  stale: boolean;
  /** An earlier draft that another text replaced. */
  kept: string | null;
  note: string;
  busy: '' | 'check' | 'apply';
  /** The text of an earlier version that was opened last. */
  version: string | null;
  /** The last check, of this text against this file. */
  checked: { text: string; sha256: string; result: ConfigCheck } | null;
  problem: { action: 'check' | 'apply'; error: ApiError } | null;
  done: ReloadResult['result'] | 'restart' | null;
  /** Grows when the file has to be read again. */
  round: number;
};

/** Why the config or its versions could not be read. */
export function loadMessage(error: ApiError): string {
  if (error.code === 'no_connection') return t('no_connection');
  if (error.code === 'forbidden') return t('yaml_err_forbidden');
  if (error.code === 'tls_required') return t('yaml_err_tls_required');
  if (error.code === 'not_active') return t('yaml_err_not_active');
  return t('yaml_err_other', { code: error.code });
}

/** Why the file has no text. */
export const REASONS = {
  not_managed: 'yaml_not_managed',
  missing: 'yaml_missing',
  not_regular: 'yaml_not_regular',
  not_utf8: 'yaml_not_utf8',
  too_large: 'yaml_big',
  io: 'yaml_io',
  empty: 'yaml_empty',
} as const;

/** The form that is open: whether it holds input that no draft has. */
export const openForm = { changed: () => false };

/** Nothing typed in the open form is lost, or the user lets it go. */
export function mayLeave(): boolean {
  return !openForm.changed() || confirm(t('edit_leave'));
}

/** Why the items or a change of the draft were not answered. */
export function formMessage(code: string, line?: number): string {
  const own = [
    'unparsable',
    'flow_style',
    'would_change_more',
    'duplicate_id',
    'no_item',
    'too_large',
    'busy',
    'not_active',
  ];
  const usual = [
    'signed_out',
    'forbidden',
    'tls_required',
    'bad_origin',
    'bad_request',
    'apply_busy',
    'file_unparsable',
    'daemon_unreachable',
    'daemon_refused',
    'daemon_invalid',
  ];
  const why =
    code === 'no_connection'
      ? t('no_connection')
      : own.includes(code)
        ? t(`edit_err_${code}` as Key)
        : usual.includes(code)
          ? t(`yaml_err_${code}` as Key)
          : t('yaml_err_other', { code });
  return line === undefined ? why : `${why} ${t('yaml_line', { line: String(line) })}`;
}

export const drafts = $state<Record<string, Draft>>({});

export function draftOf(user: string): Draft {
  drafts[user] ??= {
    text: null,
    base: null,
    unsure: false,
    stale: false,
    kept: null,
    note: '',
    busy: '',
    version: null,
    checked: null,
    problem: null,
    done: null,
    round: 0,
  };
  return drafts[user];
}

/** There is text that is not in the file. */
export function isDirty(draft: Draft | undefined): boolean {
  return !!draft && draft.text !== null && (draft.unsure || draft.text !== draft.base?.text);
}

/** Closing the page or signing out would lose something. */
export function unsaved(draft: Draft | undefined): boolean {
  return isDirty(draft) || !!draft?.kept;
}

/** Takes up the file as it is now. A changed draft stays, and is stale if the file is another. */
export function follow(draft: Draft, file: { text: string; sha256: string }) {
  if (!isDirty(draft) || (!draft.unsure && draft.text === file.text)) {
    // What was said about the file before is not about this one.
    if (draft.base?.sha256 !== file.sha256) draft.checked = draft.done = null;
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
  draft.unsure = false;
  draft.checked = draft.problem = draft.done = null;
  follow(draft, file);
}

/**
 * Back to the file that the draft started from. It can be older than the file of now, so that one is
 * read again.
 */
export function discardDraft(draft: Draft) {
  draft.text = draft.base?.text ?? null;
  draft.unsure = draft.stale = false;
  draft.checked = draft.problem = draft.done = null;
  draft.round++;
}

/** `useVersion` would keep the text: it was typed, not just opened from a version. */
export function keeps(draft: Draft): boolean {
  return isDirty(draft) && draft.text !== draft.version;
}

/**
 * Makes `text`, for example an earlier version, the draft of `user`; an unapplied draft is kept
 * beside it. Nothing is sent. `false` while an apply runs: then nothing changes.
 */
export function useVersion(user: string, text: string): boolean {
  const draft = draftOf(user);
  if (draft.busy === 'apply') return false;
  if (keeps(draft)) draft.kept = draft.text;
  draft.text = draft.version = text;
  draft.base = null;
  draft.unsure = draft.stale = false;
  draft.checked = draft.problem = draft.done = null;
  return true;
}

/**
 * Puts the answer of a form into the draft, which was `sent`. `false` if the draft is another by
 * now or an apply runs: then nothing changes.
 */
export function editDraft(draft: Draft, sent: string, text: string): boolean {
  if (draft.busy === 'apply' || draft.text !== sent) return false;
  draft.text = text;
  draft.problem = draft.done = null;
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
    const answer = await post<{ version: { sha256: string }; result: ReloadResult | null; restart_needed?: boolean }>(
      '/api/config/apply',
      { base_sha256: base.sha256, text, note },
      APPLY_LIMIT,
    );
    draft.base = { text, sha256: answer.version.sha256 };
    draft.done = answer.result?.result ?? 'restart';
    draft.unsure = draft.stale = false;
    draft.note = '';
    draft.checked = null;
  } catch (e) {
    const error = e as ApiError;
    draft.problem = { action: 'apply', error };
    if (!UNTOUCHED.has(error.code)) draft.unsure = true;
    const check = (error.body as { check?: ConfigCheck } | undefined)?.check;
    draft.checked = check ? { text, sha256: base.sha256, result: check } : null;
  } finally {
    draft.busy = '';
    draft.round++;
  }
}
