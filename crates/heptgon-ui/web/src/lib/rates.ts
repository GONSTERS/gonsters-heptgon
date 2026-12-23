import { age } from './format';
import type { ConnectionReport, Status } from './types';

/** Seconds that a rate looks back. */
const WINDOW = 60;
/** Seconds after which values per second mean something. */
const FIRST = 10;
const MOST = 120;

const isUp = (c: ConnectionReport) => c.state === 'online' || c.state === 'degraded';

/** What the answers of about the last minute tell together. One object for as long as a page polls. */
export class Rates {
  #seen: Status[] = [];

  add(status: Status) {
    const last = this.#seen.at(-1);
    if (last?.epoch === status.epoch && last.now === status.now) return;
    const passed = last ? (Date.parse(status.now) - Date.parse(last.now)) / 1000 : 0;
    // Also after a pause, for example of a hidden tab: nobody knows what happened meanwhile.
    if (last?.epoch !== status.epoch || !(passed > 0 && passed <= WINDOW)) this.#seen = [];
    this.#seen.push(status);
    while (this.#seen[1] && age(this.#seen[1].now, status.now) >= WINDOW) this.#seen.shift();
    if (this.#seen.length > MOST) this.#seen.shift();
  }

  /** An answer from about a minute ago or less, for `findings`. */
  get earlier(): Status | undefined {
    return this.#seen.length > 1 ? this.#seen[0] : undefined;
  }

  /** The newest item, the oldest one that `fits` with all after it, and the seconds between. */
  #span<T>(pick: (s: Status) => T | undefined, fits: (older: T, newer: T) => boolean) {
    const end = this.#seen.at(-1);
    const last = end && pick(end);
    if (!last) return null;
    let [start, first] = [end, last];
    for (const status of this.#seen.slice(0, -1).reverse()) {
      const item = pick(status);
      if (!item || !fits(item, first)) break;
      [start, first] = [status, item];
    }
    return { first, last, seconds: age(start.now, end.now) };
  }

  /** Good and uncertain values that a connection delivers. `null`: not known yet. */
  perSecond(connection: string): number | null {
    const count = ({ samples }: ConnectionReport) => samples.good + samples.uncertain;
    const span = this.#span(
      (s) => s.connections.find((c) => c.id === connection),
      (older, newer) => count(older) <= count(newer) && isUp(older) === isUp(newer),
    );
    if (!span || span.seconds < FIRST) return null;
    return (count(span.last) - count(span.first)) / span.seconds;
  }

  /**
   * Seconds until the queue of an output reaches its size or age limit, whichever comes first.
   * `null`: not known yet, no limit known, or the queue does not grow.
   */
  fullInSeconds(sink: string): number | null {
    const span = this.#span(
      (s) => s.sinks.find((o) => o.id === sink),
      (older, newer) =>
        older.connected === newer.connected &&
        older.sparkplug?.awaiting_host === newer.sparkplug?.awaiting_host,
    );
    if (!span || span.seconds < WINDOW) return null;
    const [first, last] = [span.first.queue, span.last.queue];
    const growth = (last.bytes - first.bytes) / span.seconds;
    if (!(growth > 0)) return null;
    const oldest = (last.oldest_age_ms ?? 0) / 1000;
    const ageing = (oldest - (first.oldest_age_ms ?? 0) / 1000) / span.seconds;
    let full = Infinity;
    if (last.max_bytes) full = (last.max_bytes - last.bytes) / growth;
    if (last.max_age_s && ageing > 0) full = Math.min(full, (last.max_age_s - oldest) / ageing);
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
