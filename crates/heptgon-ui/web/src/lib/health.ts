import { age, formatNumber, plain, roughly, span } from './format';
import { tables, text, type Key } from './i18n';
import type { Lang } from './prefs.svelte';
import type { Rates } from './rates';
import type { ConnectionReport, SinkReport, Status } from './types';

/** From the worst to the best. */
const KINDS = [
  'daemon_down',
  'sink_down',
  'queue_dropping',
  'connection_down',
  'connection_degraded',
  'awaiting_host',
  'ok',
] as const;

export type Finding = {
  kind: (typeof KINDS)[number];
  /** Id of the connection or output. */
  target?: string;
  /** By the gateway's clock; missing if not known. `daemon_down`: the time of the last answer. */
  since?: string;
  /** Why: a code of the daemon or of the UI service; for `queue_dropping` the counter that grew. */
  code?: string;
};

export type Words = { title: string; text: string };

const DAY = 86_400;
/** Below this age nobody has to know that values wait. */
const PROMPT_MS = 10_000;

/** Counters of values that will never arrive. Ignored commands and rebirths are no values. */
function losses(sink: SinkReport): Record<string, number> {
  return {
    ...sink.queue.dropped,
    corrupt_records: sink.queue.corrupt_records,
    rejected: sink.rejected,
    unmapped: sink.sparkplug?.unmapped ?? 0,
  };
}

/** Why values were lost since the earlier answer: the counter that grew most. */
function losing(sink: SinkReport, now: Status, earlier: Status | undefined): string | undefined {
  // A new epoch starts all counters again.
  if (earlier?.epoch !== now.epoch) return undefined;
  const before = earlier.sinks.find((s) => s.id === sink.id);
  if (!before) return undefined;
  const old = losses(before);
  let worst: string | undefined;
  let most = 0;
  for (const [reason, count] of Object.entries(losses(sink))) {
    const grown = count - (old[reason] ?? 0);
    // To go on after a failed write, the queue also deletes many old values and counts them as `size`.
    if (reason === 'io_error' && grown > 0) return reason;
    if (grown > most) [worst, most] = [reason, grown];
  }
  return worst;
}

function connectionFinding(c: ConnectionReport): Finding[] {
  if (c.state === 'online') return [];
  // `since` starts again with each attempt to connect, so it is no replacement for `down_since`.
  const since = c.state === 'degraded' || c.state === 'stopped' ? c.since : c.down_since;
  return [
    {
      kind: c.state === 'degraded' ? 'connection_degraded' : 'connection_down',
      target: c.id,
      since: since || undefined,
      code: c.error_code ?? undefined,
    },
  ];
}

/**
 * What is wrong, the worst first, or one `ok`. Values count as being lost when a counter grew since
 * `earlier`; take `rates.earlier`, so that a finding does not come and go with slow points.
 */
export function findings(status: Status, earlier?: Status): Finding[] {
  const found = status.connections.flatMap(connectionFinding);
  for (const sink of status.sinks) {
    const target = sink.id;
    const code = losing(sink, status, earlier);
    if (code) found.push({ kind: 'queue_dropping', target, code });
    if (!sink.connected) {
      found.push({ kind: 'sink_down', target, since: sink.down_since || undefined });
    } else if (sink.sparkplug?.awaiting_host) found.push({ kind: 'awaiting_host', target });
  }
  if (!found.length) return [{ kind: 'ok' }];
  return found.sort((a, b) => KINDS.indexOf(a.kind) - KINDS.indexOf(b.kind));
}

/** For when there is no status: the `code` of the `ApiError`, and the last status if there is one. */
export function daemonDown(code: string, last?: Status): Finding {
  return { kind: 'daemon_down', code, since: last?.now || undefined };
}

const known = (key: string): key is Key => Object.hasOwn(tables.en, key);

/** What an error code means and what to check. An unknown code is shown itself. */
export function explain(code: string, lang: Lang): { what: string; check: string } {
  const [what, check] = [`what_${code}`, `check_${code}`];
  if (known(what) && known(check)) return { what: text(lang, what), check: text(lang, check) };
  return {
    what: text(lang, 'other_what', { code: plain(code) }),
    check: text(lang, 'other_check'),
  };
}

/** Texts that have a form for one, and texts that have a form without a time. */
type Counted = { [K in Key]: `${K}_one` extends Key ? K : never }[Key];
type Timed = { [K in Key]: `${K}_now` extends Key ? K : never }[Key];
type Params = Record<string, string>;

const count = (lang: Lang, key: Counted, n: number, params?: Params) =>
  text(lang, n === 1 ? `${key}_one` : key, { n: formatNumber(n, lang), ...params });

const words = (title: string, ...parts: (string | false | undefined)[]): Words => ({
  title,
  text: parts.filter(Boolean).join(' '),
});

function limit(sink: SinkReport, rates: Rates, lang: Lang): string | false {
  const seconds = rates.fullInSeconds(sink.id);
  return seconds !== null && text(lang, 'limit', { time: roughly(seconds, lang) });
}

function loss(reason: string, lang: Lang): string {
  const key = `loss_${reason}`;
  return known(key) ? text(lang, key) : explain(reason, lang).what;
}

/** Without a finding: what flows, or which output lags behind. */
function describeOk({ connections, sinks }: Status, rates: Rates, lang: Lang): Words {
  const say = (key: Key, params?: Params) => text(lang, key, params);
  if (!connections.length) return words(say('title_no_connections'), say('add_to_config'));
  if (!sinks.length) return words(say('title_no_outputs'), say('add_to_config'));

  const rate = connections.reduce((sum, c) => sum + (rates.perSecond(c.id) ?? NaN), 0);
  const rounded = rate >= 10 ? Math.round(rate) : Math.round(rate * 10) / 10;
  const working =
    rounded > 0
      ? count(lang, 'sending', connections.length, { rate: count(lang, 'per_second', rounded) })
      : count(lang, 'working', connections.length);
  const time = (ms: number) => ({ time: span(ms / 1000, lang) });

  // A little up and down is normal; growth that fills the queue within a day is not.
  const slow = sinks.find((s) => (rates.fullInSeconds(s.id) ?? Infinity) < DAY);
  if (slow) {
    const title = say('title_slow', { id: plain(slow.id) });
    return words(title, limit(slow, rates, lang), say('fix_slow'), working);
  }
  const late = sinks.find((s) => s.queue.replaying);
  if (late) {
    const { depth, oldest_age_ms } = late.queue;
    const backlog = count(lang, 'catching_up', depth, time(oldest_age_ms ?? 0));
    return words(say('title_catching_up', { id: plain(late.id) }), backlog, working);
  }
  const oldest = Math.max(...sinks.map((s) => s.queue.oldest_age_ms ?? 0));
  const title = (['title_ok_one', 'title_ok_two'] as const)[sinks.length - 1] ?? 'title_ok';
  return words(
    say(title, { n: formatNumber(sinks.length, lang) }),
    working,
    oldest < PROMPT_MS ? say('prompt') : say('delayed', time(oldest)),
  );
}

/**
 * Title and next step of a finding, both plain text. `status` is the one the finding comes from;
 * for `daemon_down` the last one, if the page still shows it.
 */
export function describe(
  finding: Finding,
  status: Status | undefined,
  rates: Rates,
  lang: Lang,
): Words {
  const { kind, target = '', since, code = rates.lastCode(target) } = finding;
  const id = plain(target);
  const say = (key: Key, params?: Params) => text(lang, key, { id, ...params });

  if (kind === 'daemon_down') {
    const reason = code ?? 'daemon_unreachable';
    const own = `title_${reason}`;
    const { what, check } = explain(reason, lang);
    const format = { dateStyle: 'medium', timeStyle: 'medium' } as const;
    const time = since && new Intl.DateTimeFormat(lang, format).format(new Date(since));
    const old = time ? say('old_since', { time }) : say('old');
    return words(say(known(own) ? own : 'title_no_data'), what, check, status && old);
  }
  if (!status) return words(say('title_no_data'));
  if (kind === 'ok') return describeOk(status, rates, lang);

  const timed = (key: Timed) => {
    const seconds = since ? age(since, status.now) : NaN;
    return Number.isNaN(seconds) ? say(`${key}_now`) : say(key, { time: span(seconds, lang) });
  };
  const sink = status.sinks.find((s) => s.id === target);
  /** What happens to the values while an output cannot send. */
  const waiting = (key: 'stored' | 'stored_host') => {
    if (!sink) return [];
    const reason = losing(sink, status, rates.earlier);
    return [
      sink.queue.depth > 0 && count(lang, key, sink.queue.depth),
      reason ? loss(reason, lang) : limit(sink, rates, lang),
    ];
  };

  if (kind === 'sink_down') {
    const all = status.connections.length;
    const up = status.connections.filter((c) => c.state === 'online').length;
    const read = up > 0 && (up === all ? say('still_read') : count(lang, 'working', up));
    return words(timed('title_sink_down'), read, ...waiting('stored'), say('check_broker'));
  }
  if (kind === 'awaiting_host') {
    return words(
      say('title_awaiting_host'),
      say('host_waits'),
      say(sink?.sparkplug?.host_online === false ? 'host_offline' : 'host_silent'),
      ...waiting('stored_host'),
      say('check_host'),
    );
  }
  if (kind === 'queue_dropping') {
    const reason = code ?? '';
    const title = say('title_dropping');
    if (reason === 'size' || reason === 'age' || reason === 'full') {
      const slow = sink?.sparkplug?.awaiting_host ? 'fix_host' : 'fix_slow';
      const raise = reason === 'age' ? 'raise_age' : 'raise_bytes';
      const fix = say(sink?.connected ? slow : 'fix_down');
      return words(title, loss(reason, lang), fix, say(raise));
    }
    const fix = `fix_${reason}`;
    return words(title, loss(reason, lang), known(fix) ? say(fix) : explain(reason, lang).check);
  }

  const { what, check } = code
    ? explain(code, lang)
    : { what: say('trying'), check: say('check_device') };
  const others = status.connections.filter((c) => c.id !== target);
  const othersWork =
    others.length > 0 &&
    others.every((c) => c.state === 'online') &&
    count(lang, 'others', others.length);
  if (kind === 'connection_degraded') {
    return words(say('title_degraded'), code && what, check, othersWork);
  }
  if (status.connections.find((c) => c.id === target)?.state === 'stopped') {
    const parts = code ? [what, check, say('no_retry')] : [say('stopped')];
    return words(timed('title_stopped'), ...parts, othersWork);
  }
  const silent = code === 'timeout' || code === 'connect_failed';
  const title = timed(silent ? 'title_no_answer' : 'title_not_read');
  return words(title, what, check, code && say('keeps_trying'), othersWork);
}
