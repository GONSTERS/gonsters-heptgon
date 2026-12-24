import { age, formatNumber, plain, roughly, span } from './format';
import { tables, text, type Key } from './i18n';
import type { Lang } from './prefs.svelte';
import { WINDOW, type Rates } from './rates';
import type { ConnectionReport, SinkReport, Status } from './types';

/** From the worst to the best. */
const KINDS = [
  'daemon_down',
  'sink_down',
  'queue_dropping',
  'connection_down',
  'connection_degraded',
  'queue_waiting',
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
/** From this age on, values of a connected output wait longer than they should. */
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
function losing(sink: SinkReport, rates: Rates): string | undefined {
  const before = rates.earlier?.sinks.find((s) => s.id === sink.id);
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

/**
 * What an online connection delivers. The daemon calls it online also when it answers for single
 * points with an error. `unknown`: there were bad values, and nobody knows yet if there still are.
 */
function delivers(c: ConnectionReport, rates: Rates): 'valid' | 'some' | 'none' | 'unknown' {
  const { valid = 0, bad = 0, seconds = 0 } = rates.samples(c.id) ?? {};
  if (bad > 0) {
    const never = c.samples.good + c.samples.uncertain === 0;
    return never || (valid === 0 && seconds >= WINDOW) ? 'none' : 'some';
  }
  return c.samples.bad === 0 || seconds >= WINDOW ? 'valid' : 'unknown';
}

const works = (c: ConnectionReport, rates: Rates) =>
  c.state === 'online' && delivers(c, rates) === 'valid';

function connectionFinding(c: ConnectionReport, rates: Rates): Finding[] {
  const target = c.id;
  if (c.state === 'online') {
    const bad = ['some', 'none'].includes(delivers(c, rates));
    return bad ? [{ kind: 'connection_degraded', target }] : [];
  }
  // `since` starts again with each attempt to connect, so it is no replacement for `down_since`.
  const since = c.state === 'degraded' || c.state === 'stopped' ? c.since : c.down_since;
  return [
    {
      kind: c.state === 'degraded' ? 'connection_degraded' : 'connection_down',
      target,
      since: since || undefined,
      code: c.error_code ?? undefined,
    },
  ];
}

/** Whether values stay longer in a connected output than they should. */
function isWaiting(sink: SinkReport, rates: Rates): boolean {
  const trend = rates.queue(sink.id);
  // The backlog of an outage may be old, but it has to become shorter.
  if (sink.queue.replaying) return trend !== null && !trend.falls;
  if ((sink.queue.oldest_age_ms ?? 0) >= PROMPT_MS) return true;
  // Growth that fills the queue only after days is the normal up and down.
  return (rates.fullInSeconds(sink.id) ?? Infinity) < DAY;
}

/**
 * What is wrong, the worst first, or one `ok`. Call it once for each new answer of the daemon, with
 * the same `rates` each time: it adds the answer to them.
 */
export function findings(status: Status, rates: Rates): Finding[] {
  rates.add(status);
  const found = status.connections.flatMap((c) => connectionFinding(c, rates));
  for (const sink of status.sinks) {
    const target = sink.id;
    const code = losing(sink, rates);
    if (code) found.push({ kind: 'queue_dropping', target, code });
    if (!sink.connected) {
      found.push({ kind: 'sink_down', target, since: sink.down_since || undefined });
    } else if (sink.sparkplug?.awaiting_host) found.push({ kind: 'awaiting_host', target });
    else if (isWaiting(sink, rates)) found.push({ kind: 'queue_waiting', target });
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

/** When the queue reaches its limit, if that is within a month. */
function limit(sink: SinkReport, rates: Rates, lang: Lang): string | false {
  const seconds = rates.fullInSeconds(sink.id) ?? Infinity;
  return seconds < 30 * DAY && text(lang, 'limit', { time: roughly(seconds, lang) });
}

function loss(reason: string, lang: Lang): string {
  const key = `loss_${reason}`;
  return known(key) ? text(lang, key) : explain(reason, lang).what;
}

/** How old the oldest value of a queue is, from one minute on. */
function oldest(sink: SinkReport, lang: Lang): string | false {
  const seconds = (sink.queue.oldest_age_ms ?? 0) / 1000;
  return seconds >= 60 && text(lang, 'oldest', { time: span(seconds, lang) });
}

/** Without a finding: what flows, or which output still sends the values of an outage. */
function describeOk({ connections, sinks }: Status, rates: Rates, lang: Lang): Words {
  const say = (key: Key, params?: Params) => text(lang, key, params);
  if (!connections.length) return words(say('title_no_connections'), say('add_to_config'));
  if (!sinks.length) return words(say('title_no_outputs'), say('add_to_config'));

  const rate = connections.reduce((sum, c) => sum + (rates.perSecond(c.id) ?? NaN), 0);
  const rounded = rate >= 10 ? Math.round(rate) : Math.round(rate * 10) / 10;
  const allWork = connections.every((c) => works(c, rates));
  const working =
    allWork &&
    (rounded > 0
      ? count(lang, 'sending', connections.length, { rate: count(lang, 'per_second', rounded) })
      : count(lang, 'working', connections.length));

  const late = sinks.find((s) => s.queue.replaying);
  if (late) {
    // Values that become older although the queue becomes shorter may still reach the age limit.
    const trend = rates.queue(late.id);
    const soon = trend?.falls && !trend.ages;
    return words(
      say(soon ? 'title_catching_up' : 'title_sending', { id: plain(late.id) }),
      count(lang, 'backlog', late.queue.depth),
      oldest(late, lang),
      soon && say('gets_shorter'),
      working,
    );
  }
  // Values were lost at some time: only a minute without a new loss shows that this is over.
  const lost = sinks.some((s) => Object.values(losses(s)).some((n) => n > 0));
  if (!allWork || (lost && rates.seconds < WINDOW)) {
    return words(say('title_connected'), say('needs_time'));
  }
  const title = (['title_ok_one', 'title_ok_two'] as const)[sinks.length - 1] ?? 'title_ok';
  return words(say(title, { n: formatNumber(sinks.length, lang) }), working, say('prompt'));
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
    return seconds >= 60 ? say(key, { time: span(seconds, lang) }) : say(`${key}_now`);
  };
  const sink = status.sinks.find((s) => s.id === target);
  /** What happens to the values while an output cannot send. */
  const waiting = (key: 'stored' | 'stored_host') => {
    if (!sink) return [];
    const reason = losing(sink, rates);
    return [
      sink.queue.depth > 0 && count(lang, key, sink.queue.depth),
      reason ? loss(reason, lang) : limit(sink, rates, lang),
    ];
  };

  if (kind === 'sink_down') {
    const online = status.connections.filter((c) => c.state === 'online');
    const working = online.filter((c) => works(c, rates)).length;
    const unclear = online.some((c) => delivers(c, rates) === 'unknown');
    const all = working === status.connections.length;
    const read = working > 0 && !unclear && (all ? say('still_read') : count(lang, 'working', working));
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
  if (kind === 'queue_waiting') {
    if (!sink) return words(say('title_waiting'));
    const full = limit(sink, rates, lang);
    return words(
      say(full && rates.queue(target)?.grows ? 'title_slow' : 'title_waiting'),
      sink.queue.depth > 0 && count(lang, 'waits', sink.queue.depth),
      oldest(sink, lang),
      full,
      say('fix_slow'),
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
    others.every((c) => works(c, rates)) &&
    count(lang, 'others', others.length);
  const connection = status.connections.find((c) => c.id === target);
  if (kind === 'connection_degraded' && connection?.state === 'online') {
    const all = delivers(connection, rates) === 'none';
    if (all) return words(say('title_all_bad'), say('all_bad'), othersWork);
    return words(say('title_some_bad'), say('some_bad'), othersWork);
  }
  if (kind === 'connection_degraded') {
    return words(say('title_degraded'), code && what, check, othersWork);
  }
  if (connection?.state === 'stopped') {
    const parts = code ? [what, check, say('no_retry')] : [say('stopped')];
    return words(timed('title_stopped'), ...parts, othersWork);
  }
  const silent = code === 'timeout' || code === 'connect_failed';
  const title = timed(silent ? 'title_no_answer' : 'title_not_read');
  return words(title, what, check, code && say('keeps_trying'), othersWork);
}
