import { age } from './format';
import type { ConnectionReport, QueueReport, SinkReport, Status } from './types';

/** Seconds that a rate looks back. */
const WINDOW = 60;
/** Seconds after which values per second mean something. */
const FIRST = 10;
const MOST = 120;

const isUp = (c: ConnectionReport) => c.state === 'online' || c.state === 'degraded';
const valid = ({ samples }: ConnectionReport) => samples.good + samples.uncertain;

const oldest = (q: QueueReport) => (q.oldest_age_ms ?? 0) / 1000;
/** Younger values are the burst of a read: for a minute all answers can fall into such bursts. */
export const isLate = (q: QueueReport) => oldest(q) >= 1;

/** Counters of values that will never arrive. Ignored commands and rebirths are no values. */
export function losses(sink: SinkReport): Record<string, number> {
  return {
    ...sink.queue.dropped,
    corrupt_records: sink.queue.corrupt_records,
    rejected: sink.rejected,
    unmapped: sink.sparkplug?.unmapped ?? 0,
  };
}

const lost = (sink: SinkReport) => Object.values(losses(sink)).reduce((sum, n) => sum + n, 0);

/** When the counters of an output were first compared, and when each of them last grew. */
type Sent = { from: string; lost?: string; acked?: string };

function follow(sent: Sent | undefined, older: SinkReport | undefined, newer: SinkReport, now: string): Sent {
  if (!sent || !older || lost(older) > lost(newer) || older.acked > newer.acked) return { from: now };
  return {
    from: sent.from,
    lost: lost(newer) > lost(older) ? now : sent.lost,
    acked: newer.acked > older.acked ? now : sent.acked,
  };
}

/** Items of the answers with their age in seconds, the newest first. */
type Run<T> = { item: T; ago: number }[];

/**
 * Change per second from the lowest level of the older half to that of the newer half. The lowest,
 * because each read puts many values into a queue at once, and they are gone a moment later.
 */
function rise<T>(older: Run<T>, newer: Run<T>, level: (item: T) => number): number {
  const lowest = (run: Run<T>) => run.reduce((a, b) => (level(b.item) < level(a.item) ? b : a));
  const [from, to] = [lowest(older), lowest(newer)];
  return (level(to.item) - level(from.item)) / (from.ago - to.ago);
}

/** What the answers of about the last minute tell together. One object for as long as a page polls. */
export class Rates {
  #seen: Status[] = [];
  /** Of the outputs of the newest answer. Unlike the answers it outlasts a pause. */
  #sent = new Map<string, Sent>();

  add(status: Status) {
    const last = this.#seen.at(-1);
    if (last?.epoch === status.epoch && last.now === status.now) return;
    const passed = last ? (Date.parse(status.now) - Date.parse(last.now)) / 1000 : 0;
    const older = last?.epoch === status.epoch && passed > 0 ? last.sinks : [];
    this.#sent = new Map(
      status.sinks.map((s) => [
        s.id,
        follow(this.#sent.get(s.id), older.find((o) => o.id === s.id), s, status.now),
      ]),
    );
    // Also after a pause, for example of a hidden tab: nobody knows what happened meanwhile.
    if (last?.epoch !== status.epoch || !(passed > 0 && passed <= WINDOW)) this.#seen = [];
    this.#seen.push(status);
    while (this.#seen[1] && age(this.#seen[1].now, status.now) >= WINDOW) this.#seen.shift();
    if (this.#seen.length > MOST) this.#seen.shift();
  }

  /** How far the answers reach back. */
  get seconds(): number {
    const [first, last] = [this.#seen[0], this.#seen.at(-1)];
    return first && last ? age(first.now, last.now) : 0;
  }

  /** An answer from about a minute ago or less. */
  get earlier(): Status | undefined {
    return this.#seen.length > 1 ? this.#seen[0] : undefined;
  }

  /** The newest item and those before it, as long as each `fits` with the next one. */
  #run<T>(pick: (s: Status) => T | undefined, fits: (older: T, newer: T) => boolean): Run<T> {
    const end = this.#seen.at(-1);
    const run: Run<T> = [];
    for (const status of this.#seen.toReversed()) {
      const item = pick(status);
      const next = run.at(-1);
      if (!item || (next && !fits(item, next.item))) break;
      run.push({ item, ago: age(status.now, end!.now) });
    }
    return run;
  }

  /** Whether all values reach an output: it never lost any, or it sent some a minute after that. */
  isLossless(sink: SinkReport): boolean {
    if (lost(sink) === 0) return true;
    const sent = this.#sent.get(sink.id);
    return sent?.acked !== undefined && age(sent.lost ?? sent.from, sent.acked) >= WINDOW;
  }

  /** Good and uncertain values that a connection delivers. `null`: not known yet. */
  perSecond(connection: string): number | null {
    const run = this.#run(
      (s) => s.connections.find((c) => c.id === connection),
      (older, newer) => valid(older) <= valid(newer) && isUp(older) === isUp(newer),
    );
    const [last, first] = [run[0], run.at(-1)];
    if (!last || !first || first.ago < FIRST) return null;
    return (valid(last.item) - valid(first.item)) / first.ago;
  }

  /** The last minute of a queue in two halves, `null` if its output has not been in one state so long. */
  #halves(sink: string): { older: Run<QueueReport>; newer: Run<QueueReport> } | null {
    const run = this.#run<SinkReport>(
      (s) => s.sinks.find((o) => o.id === sink),
      (older, newer) =>
        older.connected === newer.connected &&
        older.sparkplug?.awaiting_host === newer.sparkplug?.awaiting_host,
    );
    const seconds = run.at(-1)?.ago ?? 0;
    if (seconds < WINDOW) return null;
    const queues = run.map(({ item, ago }) => ({ item: item.queue, ago }));
    return {
      older: queues.filter(({ ago }) => ago >= seconds / 2),
      newer: queues.filter(({ ago }) => ago < seconds / 2),
    };
  }

  /**
   * Whether the queue of an output has become longer or shorter in the last minute. Shorter only if
   * both its lowest and its highest level fell, because each read lifts it for a moment.
   * `ages`: its oldest value becomes older. `null`: not known yet.
   */
  queue(sink: string): { grows: boolean; falls: boolean; ages: boolean } | null {
    const halves = this.#halves(sink);
    if (!halves) return null;
    const { older, newer } = halves;
    // shortcut: a level queue can seem to fall for one answer, compare more parts if that matters.
    const falls = (level: (q: QueueReport) => number) => {
      const [before, after] = [older, newer].map((run) => run.map((q) => level(q.item)));
      return (
        Math.min(...after!) < Math.min(...before!) && Math.max(...after!) < Math.max(...before!)
      );
    };
    return {
      grows: isLate(newer[0]!.item) && rise(older, newer, (q) => q.bytes) > 0,
      falls: falls((q) => q.bytes) || falls((q) => q.depth),
      ages: rise(older, newer, oldest) > 0,
    };
  }

  /**
   * Seconds until the queue of an output reaches its size or age limit, whichever comes first.
   * `null`: not known yet, no limit known, the queue becomes shorter, or nothing comes closer.
   */
  fullInSeconds(sink: string): number | null {
    const halves = this.#halves(sink);
    if (!halves || this.queue(sink)?.falls) return null;
    const { older, newer } = halves;
    const growth = rise(older, newer, (q) => q.bytes);
    const ageing = rise(older, newer, oldest);
    const now = newer[0]!.item;
    if (!isLate(now)) return null;
    let full = Infinity;
    if (now.max_bytes && growth > 0) full = (now.max_bytes - now.bytes) / growth;
    if (now.max_age_s && ageing > 0) full = Math.min(full, (now.max_age_s - oldest(now)) / ageing);
    return full === Infinity ? null : Math.max(0, full);
  }

  /** The error code of the outage of a connection. The daemon sends none during a new attempt. */
  lastCode(connection: string): string | undefined {
    const pick = (s: Status | undefined) => s?.connections.find((c) => c.id === connection);
    const now = pick(this.#seen.at(-1));
    if (!now?.down_since) return undefined;
    const same = (c?: ConnectionReport) => c?.down_since === now.down_since && c.error_code;
    return this.#seen.map(pick).findLast(same)?.error_code ?? undefined;
  }
}
