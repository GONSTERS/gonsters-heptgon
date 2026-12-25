// A test read or a browse of the connection that a form holds, before it is saved (FR-U04).

import { ApiError, post } from './api';
import { formMessage } from './draft.svelte';
import { plain } from './format';
import { t } from './i18n';

/** The draft with the form applied. Nothing of it is saved. */
export type Drafted = () => Promise<{ text: string; connection: string }>;

/** Why nothing was asked of the gateway. */
export class Refusal {
  constructor(readonly say: () => string) {}
}

/** Longer than the server takes for a browse. */
const LIMIT = 100_000;

function words(error: ApiError): string {
  const body = error.body as
    | { error?: string; diagnostics?: Said[]; check?: { diagnostics: Said[] } }
    | undefined;
  if (error.code === 'new_secret_reference') return t('probe_err_secret');
  if (error.code === 'rate_limited') return t('probe_err_rate');
  if (error.code === 'not_supported') return t('probe_err_unsupported');
  const found = body?.diagnostics ?? body?.check?.diagnostics;
  const why = found?.length
    ? found.slice(0, 5).map((d) => (d.path ? `${d.path}: ${d.message}` : d.message)).join('; ')
    : body?.error;
  // A code alone says nothing to the reader.
  return why === undefined ? formMessage(plain(error.code)) : t('probe_err', { why: plain(why) });
}
type Said = { path: string; message: string };

export class Probe<T> {
  busy = $state(false);
  done = $state.raw<{ at: Date; answer: T }>();
  failed = $state.raw<() => string>();
  /** An answer of an earlier round is of another form. */
  #round = 0;

  drop = () => {
    this.#round++;
    this.busy = false;
    this.done = this.failed = undefined;
  };

  async run(draft: Drafted, path: string) {
    if (this.busy) return;
    this.drop();
    const round = this.#round;
    this.busy = true;
    try {
      const asked = await draft();
      if (round !== this.#round) return;
      const answer = await post<T>(path, asked, LIMIT);
      if (round === this.#round) this.done = { at: new Date(), answer };
    } catch (e) {
      if (round !== this.#round) return;
      this.failed = e instanceof Refusal ? e.say : () => words(e as ApiError);
    } finally {
      if (round === this.#round) this.busy = false;
    }
  }
}
