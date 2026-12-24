import type { Pipe } from './parts';

/** Where an element stands, in pixels from the corner of the path. */
export type Box = { left: number; right: number; top: number; middle: number };
/** `dashed`: nothing goes through. `mark`: the short bar where a pipe is cut. */
export type Line = { d: string; width: number; look: 'pipe' | 'dashed' | 'mark' };

const WIDE = 10;

/** Wider with more values per second, but never wider than the pipe that collects all. */
const wide = (rate: number | null) => Math.min(2 + (rate ?? 0) / 5, WIDE);

const line = (d: string, width: number, flows = true): Line =>
  flows ? { d, width, look: 'pipe' } : { d, width: 2, look: 'dashed' };

/**
 * The pipes from the machines through one tank for each output to the brokers. `delivers`: whether
 * values come from any machine, also from one that is not among `sources`.
 */
export function pipes(
  sources: (Box & { pipe: Pipe; rate: number | null })[],
  delivers: boolean,
  tanks: Box[],
  brokers: (Box & { pipe: Pipe })[],
): Line[] {
  const [first, tank] = [sources[0], tanks[0]];
  if (!tank) return [];
  const lines: Line[] = [];
  if (first) {
    const bus = (first.right + tank.left) / 2;
    for (const { right, middle, pipe, rate } of sources) {
      if (pipe === 'cut') {
        lines.push(line(`M${right + 16} ${middle}H${bus}`, 2, false));
        lines.push({ d: `M${right + 12} ${middle - 13}V${middle + 13}`, width: 5, look: 'mark' });
      } else lines.push(line(`M${right} ${middle}H${bus}`, wide(rate), pipe === 'flow'));
    }
    // Half a width longer at both ends, so that it covers the ends of the others.
    const ends = [...sources, ...tanks].map((b) => b.middle);
    const [top, bottom] = [Math.min(...ends) - WIDE / 2, Math.max(...ends) + WIDE / 2];
    lines.push(line(`M${bus} ${top}V${bottom}`, WIDE, delivers));
    for (const t of tanks) lines.push(line(`M${bus} ${t.middle}H${t.left}`, WIDE, delivers));
  }
  tanks.forEach((t, i) => {
    const broker = brokers[i];
    if (!broker) return;
    const { left, middle, pipe } = broker;
    const cut = pipe === 'cut';
    const d = `M${t.right} ${t.top + 24}H${left - 40}V${middle}H${cut ? left - 22 : left}`;
    lines.push(line(d, WIDE, pipe === 'flow'));
    if (cut) lines.push({ d: `M${left - 13} ${middle - 24}V${middle + 24}`, width: 7, look: 'mark' });
  });
  return lines;
}
