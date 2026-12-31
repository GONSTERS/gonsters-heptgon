import { plain } from './format';
import { explain, isSilent, type Finding } from './health';
import { text, type Key } from './i18n';
import { stateOf, type State } from './parts';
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
  ['clock stepped', 'event_clock_step'],
  ['clock not_set', 'event_clock_unset'],
  ['clock offset', 'event_clock_offset'],
  ['clock in_sync', 'event_clock_in_sync'],
  ['clock ntp_unreachable', 'event_ntp_unreachable'],
  ['source_clock offset', 'event_source_offset'],
  ['source_clock in_sync', 'event_source_in_sync'],
]);

/** What begins with an event, so that it has the same mark here as there. */
const BEGINS = new Map<string, Finding['kind']>([
  ['connection down', 'connection_down'],
  ['connection degraded', 'connection_degraded'],
  ['connection stopped', 'connection_down'],
  ['sink disconnected', 'sink_down'],
]);

/** By action and result of the web service. */
const AUDIT = new Map<string, Key>([
  ['login ok', 'audit_signed_in'],
  ['login denied', 'audit_denied'],
  ['logout ok', 'audit_signed_out'],
]);

/** Actions on the config: the text when it worked, and when it did not. */
const CONFIG = new Map<string, [Key, Key]>([
  ['first-run', ['audit_first', 'audit_first_not']],
  ['config-file', ['audit_file', 'audit_file_not']],
  ['config-check', ['audit_check', 'audit_check_not']],
  ['config-apply', ['audit_apply', 'audit_apply_not']],
  ['config-restore', ['audit_restore', 'audit_restore_not']],
  ['config-versions', ['audit_versions', 'audit_versions_not']],
  ['config-schema', ['audit_schema', 'audit_schema_not']],
  ['config-items', ['audit_items', 'audit_items_not']],
  ['config-change', ['audit_change', 'audit_change_not']],
  ['config-csv', ['audit_csv', 'audit_csv_not']],
  ['config-tia', ['audit_tia', 'audit_tia_not']],
  ['config-script', ['audit_script', 'audit_script_not']],
  ['config-test-read', ['audit_test_read', 'audit_test_read_not']],
  ['config-browse', ['audit_browse', 'audit_browse_not']],
  ['identity', ['audit_identity', 'audit_identity_not']],
  ['secret-list', ['audit_secrets', 'audit_secrets_not']],
  ['secret-set', ['audit_secret_set', 'audit_secret_set_not']],
  ['user-list', ['audit_users', 'audit_users_not']],
  ['user-add', ['audit_user_add', 'audit_user_add_not']],
  ['user-change', ['audit_user_change', 'audit_user_change_not']],
  ['user-remove', ['audit_user_remove', 'audit_user_remove_not']],
  ['password-change', ['audit_password', 'audit_password_not']],
  ['agent-auth', ['audit_agent_auth', 'audit_agent_auth']],
  ['agent-list', ['audit_agent_list', 'audit_agent_list_not']],
  ['agent-create', ['audit_agent_create', 'audit_agent_create_not']],
  ['agent-revoke', ['audit_agent_revoke', 'audit_agent_revoke_not']],
  ['agent-check', ['audit_agent_check', 'audit_agent_check_not']],
  ['agent-propose', ['audit_propose', 'audit_propose_not']],
  ['agent-test-read', ['audit_test_read', 'audit_test_read_not']],
  ['agent-browse', ['audit_browse', 'audit_browse_not']],
  ['proposal-list', ['audit_proposals', 'audit_proposals_not']],
  ['proposal-show', ['audit_proposals', 'audit_proposals_not']],
  ['proposal-apply', ['audit_proposal_apply', 'audit_proposal_apply_not']],
  ['proposal-reject', ['audit_proposal_reject', 'audit_proposal_reject_not']],
]);

/** In place of `CONFIG` when the action names a connection. */
const ON_CONNECTION = new Map<string, [Key, Key]>([
  ['config-test-read', ['audit_test_read_of', 'audit_test_read_not_of']],
  ['config-browse', ['audit_browse_of', 'audit_browse_not_of']],
  ['identity', ['audit_identity_of', 'audit_identity_not_of']],
  ['user-add', ['audit_user_add_of', 'audit_user_add_not_of']],
  ['user-change', ['audit_user_change_of', 'audit_user_change_not_of']],
  ['user-remove', ['audit_user_remove_of', 'audit_user_remove_not_of']],
  ['agent-test-read', ['audit_test_read_of', 'audit_test_read_not_of']],
  ['agent-browse', ['audit_browse_of', 'audit_browse_not_of']],
  ['agent-create', ['audit_agent_create_of', 'audit_agent_create_not_of']],
  ['agent-revoke', ['audit_agent_revoke_of', 'audit_agent_revoke_not_of']],
]);

/** In place of `CONFIG` when the action lacks its name: a refusal before the name was read. */
const UNNAMED = new Map<string, [Key, Key]>([['secret-set', ['audit_secret_set', 'audit_secret_set_unnamed']]]);

/** A text with the name in it apart, both harmless. `name` is empty if the text has none. */
export type Parts = { before: string; name: string; after: string };

const nameOf = ({ kind, state }: EventRecord) => [kind, state].filter(Boolean).join(' ');

function around(whole: string, target: string): Parts {
  const [before = '', after] = whole.split('{id}');
  return { before, name: after === undefined ? '' : plain(target), after: after ?? '' };
}

const unknown = ({ kind, target, state }: EventRecord): Parts => ({
  before: `${plain(kind)} `,
  name: plain(target),
  after: state ? ` ${plain(state)}` : '',
});

/** What happened, in words. An unknown event is shown itself. */
export function eventParts(event: EventRecord, lang: Lang): Parts {
  const { kind, code, target } = event;
  const name = nameOf(event);
  let key = TEXTS.get(name);
  if (name === 'connection down') key = isSilent(code) ? 'event_no_answer' : 'event_not_read';
  if (!key) return unknown(event);
  const what = around(text(lang, key), target);
  if (!code) return what;
  // In `explain` this code is about the web service.
  const own = kind === 'reload' && code === 'internal';
  const why = own ? text(lang, 'event_see_log') : explain(code, lang).what;
  return what.name ? { ...what, after: `${what.after}. ${why}` } : { ...what, before: `${what.before}. ${why}` };
}

export function eventText(event: EventRecord, lang: Lang): string {
  const { before, name, after } = eventParts(event, lang);
  return before + name + after;
}

/** Who signed in or out, from an entry of `/api/audit`. There `target` is the user and `code` the address. */
export function auditParts(entry: EventRecord, lang: Lang): Parts {
  let key = AUDIT.get(nameOf(entry));
  // The service does not keep a name that no user has: it may be a password in the wrong field.
  if (key === 'audit_denied' && entry.target === 'unknown') key = 'audit_no_user';
  // `secret-set:<name>` names the secret after the action.
  // `config-test-read:<id>` and `config-browse:<id>` name the connection the same way.
  const [action = '', ...rest] = entry.kind.split(':');
  const named = rest.join(':');
  const config = CONFIG.get(action);
  if (config && entry.state) {
    const set = (named ? ON_CONNECTION.get(action) : UNNAMED.get(action)) ?? config;
    key = set[entry.state === 'ok' ? 0 : 1];
  }
  const params = { result: plain(entry.state ?? ''), secret: plain(named), connection: plain(named), agent: plain(named) };
  const what = key
    ? around(text(lang, key, params), entry.target)
    : unknown(entry);
  if (!entry.code) return what;
  const from = `. ${text(lang, 'audit_address', { address: plain(entry.code) })}`;
  return what.name ? { ...what, after: what.after + from } : { ...what, before: what.before + from };
}

/** Events without a fault of their own that still ask for a look. */
const WARNED = new Set(['reload failed', 'login denied', 'clock stepped', 'clock not_set', 'clock offset', 'clock ntp_unreachable', 'source_clock offset']);

/** How bad an event was, for its mark. */
export function eventState(event: EventRecord): State {
  const name = nameOf(event);
  // Without an error it is only the pause before a start or a new config.
  if (name === 'connection stopped' && !event.code) return 'ok';
  const kind = BEGINS.get(name);
  if (kind) return stateOf(kind);
  return WARNED.has(name) ? 'warn' : 'ok';
}
