import { delivers, type Finding } from './health';
import { isLate, type Rates } from './rates';
import type { ConnectionReport, SinkReport, Status } from './types';

export type State = 'ok' | 'warn' | 'fault';
/** `held`: the pipe is whole, but nothing goes through. */
export type Pipe = 'flow' | 'held' | 'cut';
type Part = { state: State; pipe: Pipe; finding?: Finding };
export type Source = Part & { connection: ConnectionReport };
export type Tank = {
  state: State;
  /** Why its values are lost or late. */
  finding?: Finding;
  /** Whether values stay in it. Those that leave at once do not count. */
  waiting: boolean;
  /** Per cent of the byte limit, `null` if the limit is not known. */
  level: number | null;
};
export type Output = Part & { sink: SinkReport; tank: Tank };

/** Whether a tank becomes emptier. Until that is known, the daemon's word counts. */
const empties = ({ id, queue }: SinkReport, rates: Rates) =>
  queue.depth > 0 && (rates.queue(id)?.falls ?? queue.replaying);

const LOOKS: Record<Finding['kind'], [State, Pipe]> = {
  daemon_down: ['fault', 'held'],
  sink_down: ['fault', 'cut'],
  queue_dropping: ['fault', 'flow'],
  connection_down: ['fault', 'cut'],
  connection_degraded: ['warn', 'flow'],
  queue_waiting: ['warn', 'flow'],
  awaiting_host: ['warn', 'held'],
  ok: ['ok', 'flow'],
};

/** How bad a finding is. The title and the picture both take it from here. */
export const stateOf = (kind: Finding['kind']): State => LOOKS[kind][0];

/** Most connections that are drawn. */
const MOST = 8;
/** Less would not be seen in the tank. */
const LOWEST = 4;

/**
 * How each part of the path is drawn. `found`: the findings of `status`, the worst first. `old`: the
 * last answer is too long ago, so nobody knows whether anything flows.
 */
export function parts(status: Status, found: Finding[], rates: Rates, old: boolean) {
  const find = (target: string, ...kinds: Finding['kind'][]) =>
    found.find((f) => f.target === target && kinds.includes(f.kind));
  const part = (finding: Finding | undefined, filled: boolean): Part => {
    const [state, pipe] = LOOKS[finding?.kind ?? 'ok'];
    return { state, pipe: old || (pipe === 'flow' && !filled) ? 'held' : pipe, finding };
  };
  // Of all connections, also of those that are not drawn.
  const any = !old && status.connections.some((c) => delivers(c, rates));

  const all: Source[] = status.connections.map((connection) => ({
    ...part(find(connection.id, 'connection_down', 'connection_degraded'), delivers(connection, rates)),
    connection,
  }));
  const ranked = (['fault', 'warn', 'ok'] as const).flatMap((s) => all.filter((p) => p.state === s));

  const outputs = status.sinks.map((sink): Output => {
    const own = part(find(sink.id, 'sink_down', 'awaiting_host'), any || empties(sink, rates));
    const { depth, bytes, max_bytes, replaying } = sink.queue;
    const held = !sink.connected || !!sink.sparkplug?.awaiting_host;
    const waiting = depth > 0 && (held || replaying || isLate(sink.queue));
    const trouble = find(sink.id, 'queue_dropping', 'queue_waiting');
    const state = trouble ? stateOf(trouble.kind) : waiting ? own.state : 'ok';
    const full = max_bytes ? Math.min(100, Math.max(LOWEST, (bytes / max_bytes) * 100)) : null;
    return { ...own, sink, tank: { state, finding: trouble, waiting, level: waiting ? full : 0 } };
  });
  const sends = outputs.some((o) => o.pipe === 'flow');
  return {
    /** All connections, in the order of `status`. */
    connections: all,
    sources: all.length > MOST ? ranked.slice(0, MOST) : all,
    /** Connections that are not drawn. */
    more: Math.max(0, all.length - MOST),
    outputs,
    /** Whether values come from any machine. */
    delivers: any,
    /** Whether values come from a machine or leave a tank. */
    moves: any || sends,
    /** Whether values reach any broker. */
    sends,
  };
}
