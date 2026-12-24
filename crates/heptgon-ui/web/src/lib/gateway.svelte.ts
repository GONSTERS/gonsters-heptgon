import { ApiError, get } from './api';
import { daemonDown, describe, findings, type Finding, type Words } from './health';
import { poll } from './poll';
import { prefs } from './prefs.svelte';
import { Rates } from './rates';
import { session } from './session.svelte';
import type { Config, Status } from './types';

/** The web service gives the daemon 5 s, so after this the gateway itself is away. */
const STATUS_LIMIT = 10_000;

/** What the gateway last said. All screens read it from here, only the frame asks. */
class Gateway {
  /** The last answer, also while the gateway no longer answers. `undefined` before the first one. */
  status = $state.raw<Status>();
  /** What was wrong at the last answer, the worst first, or one `ok`. */
  found = $state.raw<Finding[]>([]);
  /** Set while there is no answer. Then `status` and `found` are old. */
  down = $state.raw<Finding>();
  config = $state.raw<Config>();
  rates = new Rates();

  take(status: Status) {
    this.found = findings(status, this.rates);
    this.status = status;
    this.down = undefined;
    session.node = status.node;
  }

  fail(code: string) {
    this.down = daemonDown(code, this.status);
  }

  reset() {
    this.status = this.down = this.config = undefined;
    this.found = [];
    this.rates = new Rates();
  }

  /** Title and next step of a finding in the chosen language. */
  say(finding: Finding): Words {
    return describe(finding, this.status, this.rates, prefs.lang);
  }
}

export const gateway = new Gateway();

/** Asks for the status every 2 s until the returned function is called. */
export function watchGateway(): () => void {
  let over = false;
  const { stop } = poll(async () => {
    try {
      const status = await get<Status>('/api/status', STATUS_LIMIT);
      if (!over) gateway.take(status);
    } catch (e) {
      // Anything else than an `ApiError` means that the answer had not the form of a status.
      if (!over) gateway.fail(e instanceof ApiError ? e.code : 'daemon_invalid');
      throw e;
    }
  }, 2000);
  return () => {
    over = true;
    stop();
    gateway.reset();
  };
}

/** Keeps `gateway.config` fresh while a screen needs it. */
export function watchConfig(): () => void {
  // shortcut: a reload shows after up to 30 s, take its event if that is too late.
  return poll(async () => (gateway.config = await get<Config>('/api/config')), 30_000).stop;
}
