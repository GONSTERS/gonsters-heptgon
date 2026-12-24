import { plain } from './format';
import { explain } from './health';
import { text, type Key } from './i18n';
import type { Lang } from './prefs.svelte';
import type { EventRecord } from './types';

/** By kind and state of the daemon. `connection down` depends on the code. */
const TEXTS = new Map<string, Key>([
  ['started', 'event_started'],
  ['connection online', 'event_online'],
  ['connection degraded', 'event_degraded'],
  ['connection stopped', 'event_stopped'],
  ['connection removed', 'event_removed'],
  ['sink connected', 'event_connected'],
  ['sink disconnected', 'title_sink_down_now'],
  ['sink removed', 'event_sink_removed'],
  ['reload applied', 'event_reloaded'],
  ['reload failed', 'event_not_reloaded'],
]);

/** What happened, in words. An unknown event is shown itself. */
export function eventText({ kind, state, code, target }: EventRecord, lang: Lang): string {
  const name = [kind, state].filter(Boolean).join(' ');
  let key = TEXTS.get(name);
  if (name === 'connection down') {
    const silent = code === 'timeout' || code === 'connect_failed';
    key = silent ? 'event_no_answer' : 'event_not_read';
  }
  if (!key) return plain([kind, target, state].filter(Boolean).join(' '));
  const what = text(lang, key, { id: plain(target) });
  if (!code) return what;
  // In `explain` this code is about the web service.
  const own = kind === 'reload' && code === 'internal';
  return `${what}. ${own ? text(lang, 'event_see_log') : explain(code, lang).what}`;
}
