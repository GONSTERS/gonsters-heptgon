import type { EventPage, EventRecord } from './types';

/** `daemon`: events of the gateway service. `ui`: sign-ins and sign-outs at the web service. */
export type Source = 'daemon' | 'ui';

export type Entry = EventRecord & {
  source: Source;
  /** Of the start of the service that it comes from. The numbers begin again with each start. */
  epoch: string;
  /** The entries of its source right before it are not kept any more. */
  gap: boolean;
  /** The first one after a start of its service that this page has noticed. */
  restart: boolean;
};

/** Most entries of each source. The services keep 500, so those from before a restart have room. */
const MOST = 1000;

/** Unique, and the same as long as the entry is there. */
export const keyOf = ({ source, epoch, id }: Entry): string => `${source} ${epoch} ${id}`;

/** Whether entries between number `last` and this page are not kept any more. */
export const isGap = (page: EventPage, last: number): boolean => page.oldest > last + 1;

/** Adds what is new in `page` to the entries of its source. */
function extend(source: Source, seen: Entry[], page: EventPage | undefined): Entry[] {
  const own = seen.filter((e) => e.source === source);
  if (!page) return own;
  const { epoch } = page;
  const before = own.at(-1);
  const restart = !!before && before.epoch !== epoch;
  const last = before && !restart ? before.id : 0;
  const added = page.events
    .filter((e) => e.id > last)
    .map((e, i) => ({ ...e, source, epoch, gap: !i && isGap(page, last), restart: !i && restart }));
  const all = [...own, ...added];
  const kept = all.slice(-MOST);
  if (kept.length < all.length) kept[0] = { ...kept[0]!, gap: true };
  return kept;
}

/**
 * The times to sort by. A source knows the order of its own entries. When its clock was set back, the
 * later clock counts: the older entries are put right before the first one with the new time.
 */
function ranked(own: Entry[]): { entry: Entry; time: number }[] {
  let next = Infinity;
  return own
    .map((entry) => ({ entry, time: Date.parse(entry.ts) }))
    .reverse()
    .map(({ entry, time }) => ({ entry, time: (next = Math.min(next, time)) }))
    .reverse();
}

/**
 * Adds new pages of the two services to the entries that this function returned before, `seen`. The
 * oldest is first; at the same time the gateway service comes first, then the lower number. A page
 * may contain entries that are there already. Without news it returns `seen` itself.
 */
export function merge(daemon: EventPage | undefined, ui: EventPage | undefined, seen: Entry[]): Entry[] {
  const [events, signIns] = [extend('daemon', seen, daemon), extend('ui', seen, ui)];
  const last = (source: Source) => seen.findLast((e) => e.source === source);
  if (events.at(-1) === last('daemon') && signIns.at(-1) === last('ui')) return seen;
  // `sort` keeps the order of equal ones.
  return [...ranked(events), ...ranked(signIns)].sort((a, b) => a.time - b.time).map((r) => r.entry);
}
