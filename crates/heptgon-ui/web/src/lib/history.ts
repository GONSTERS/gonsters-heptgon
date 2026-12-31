import { age, isNumber } from './format';
import type { ConnectionValues, PointValue } from './types';

const MOST = 600;

type Entry = { t: number; n: number; gap: boolean };
type Extreme = { n: number; value: string };

/** What the page saw of a numeric point. The `n` are only for drawing: they have 53 bits. */
export type History = {
  /** `value_ts` of the last entry. */
  seen: string;
  /** There was a time without a current value since the last entry. */
  gap: boolean;
  /** `gap`: no line leads to this entry. */
  points: Entry[];
  /** Of all values, also of those that are no longer in `points`. */
  low: Extreme;
  high: Extreme;
};

/** Whether a value is good and its age is known. */
export const isGood = (p: PointValue, now: string): boolean =>
  p.quality === 'good' && !Number.isNaN(age(p.value_ts ?? '', now));

function follow(old: History | undefined, p: PointValue, good: boolean, paused: boolean): History | undefined {
  if (!isNumber(p.data_type)) return undefined;
  if (!good) return old && { ...old, gap: true };
  const { value, value_ts } = p;
  const [n, t] = [Number(value ?? NaN), Date.parse(value_ts ?? '')];
  if (!Number.isFinite(n) || !Number.isFinite(t) || old?.seen === value_ts) return old;
  // The clock of the gateway was set back.
  const before = old && old.points.at(-1)!.t < t ? old : undefined;
  const now = { n, value: value! };
  return {
    seen: value_ts!,
    gap: false,
    points: [...(before?.points ?? []), { t, n, gap: !!before && (before.gap || paused) }].slice(-MOST),
    low: before && before.low.n <= n ? before.low : now,
    high: before && before.high.n >= n ? before.high : now,
  };
}

/**
 * Adds the values of an answer. `current`: whether its good values are how things are now. `paused`:
 * no answer came for a while before it. Points that are not in the answer are forgotten.
 */
export function remember(
  old: ReadonlyMap<string, History>,
  page: ConnectionValues,
  current: boolean,
  paused: boolean,
): Map<string, History> {
  return new Map(
    page.values.flatMap((p) => {
      const next = follow(old.get(p.point), p, current && isGood(p, page.now), paused);
      return next ? [[p.point, next] as const] : [];
    }),
  );
}

export const WIDTH = 150;
export const HEIGHT = 28;
const EDGE = 3;

const round = (n: number) => Math.round(n * 10) / 10;

/** The path of a line through the entries, broken at each gap. An entry alone is a dot. */
export function line(points: Entry[], width = WIDTH, height = HEIGHT): string {
  const [first, last] = [points[0]!.t, points.at(-1)!.t];
  // Halves, because the distance of two large numbers can be infinite.
  const halves = points.map((p) => p.n / 2);
  const low = Math.min(...halves);
  const range = Math.max(...halves) - low;
  return points
    .map(({ t, gap }, i) => {
      const x = round(last > first ? ((t - first) / (last - first)) * width : width);
      const up = range > 0 ? ((halves[i]! - low) / range) * (height - 2 * EDGE) : height / 2 - EDGE;
      const y = round(height - EDGE - up);
      return i === 0 || gap ? `M${x} ${y}h0` : `L${x} ${y}`;
    })
    .join('');
}
