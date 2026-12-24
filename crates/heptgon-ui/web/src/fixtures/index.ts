/** Answers for tests, written by tests/fixtures.rs. A field renamed in Rust does not compile here. */
import type { ConnectionValues, EventPage, Status } from '../lib/types';
import allFine from './all_fine.json';
import awaitingHost from './awaiting_host.json';
import bothDown from './both_down.json';
import brokerDown from './broker_down.json';
import degraded from './degraded.json';
import deviceDown from './device_down.json';
import dropping from './dropping.json';
import eventPage from './events.json';
import valuePage from './values.json';

export const statuses = {
  allFine,
  awaitingHost,
  bothDown,
  brokerDown,
  degraded,
  deviceDown,
  dropping,
} satisfies Record<string, Status>;

export const events = eventPage satisfies EventPage;
export const values = valuePage satisfies ConnectionValues;

/** A copy that a test may change. */
export const status = (name: keyof typeof statuses): Status => structuredClone(statuses[name]);
