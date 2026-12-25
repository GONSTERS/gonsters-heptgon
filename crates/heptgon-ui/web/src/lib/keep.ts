export const object = (v: unknown): v is Record<string, unknown> =>
  typeof v === 'object' && v !== null && !Array.isArray(v);

/**
 * `now`, but with what `was` loaded wherever it says the same: a number that the file writes as
 * `5.0` or `1_000` is not written anew. Gives back `was` itself when nothing differs.
 */
export function keep(was: unknown, now: unknown): unknown {
  if (was === now) return was;
  if (typeof was === 'number' && typeof now === 'string' && String(was) === now) return was;
  if (typeof was === 'string' && typeof now === 'number') {
    const same = was.trim() !== '' && Number(was.replaceAll('_', '')) === now;
    return same && Number.isSafeInteger(Math.trunc(now)) ? was : now;
  }
  if (Array.isArray(was) && Array.isArray(now)) {
    // Blocks (the points) move when one is deleted, and their table compares each with its own.
    const out = now.map((v, i) => (object(v) ? v : keep(was[i], v)));
    return out.length === was.length && out.every((v, i) => v === was[i]) ? was : out;
  }
  if (object(was) && object(now)) {
    const keys = Object.keys(now);
    const out = Object.fromEntries(keys.map((k) => [k, keep(was[k], now[k])]));
    const same = keys.length === Object.keys(was).length && keys.every((k) => out[k] === was[k]);
    return same ? was : out;
  }
  return now;
}
