import { ApiError, get, getNews } from './api';
import { daemonDown, describe, findings, type Finding, type Words } from './health';
import { poll } from './poll';
import { prefs } from './prefs.svelte';
import { Rates } from './rates';
import { session } from './session.svelte';
import { isGap, merge, type Entry } from './timeline';
import type { Config, EventPage, Status } from './types';

/** The web service gives the daemon 5 s, so after this the gateway itself is away. */
const STATUS_LIMIT = 10_000;
/** From this age on, the last answer is shown as old. */
const OLD = 10_000;
const CONFIG_RETRY = 30_000;
/** As many as the gateway itself keeps. */
const EVENTS = 500;

/** What the gateway last said. All screens read it from here, only the frame asks. */
class Gateway {
  /** The last answer, also while the gateway no longer answers. `undefined` before the first one. */
  status = $state.raw<Status>();
  /** What was wrong at the last answer, the worst first, or one `ok`. */
  found = $state.raw<Finding[]>([]);
  /** Set while there is no answer. Then `status` and `found` are old. */
  down = $state.raw<Finding>();
  /** Set when the page rested, for example in a hidden tab: the last answer is old, and no newer one came. */
  stale = $state.raw(false);
  config = $state.raw<Config>();
  /** Why the last request for the config failed. It is asked for again by itself. */
  configError = $state.raw<string>();
  /** The last events, the oldest first, with the gateway's clock at the last answer. */
  log = $state.raw<EventPage>();
  /** Why the last request for the events failed. */
  logError = $state.raw<string>();
  /**
   * The events, also those from before a restart that this page has seen, and the sign-ins while
   * the screen Activity shows them. The oldest first.
   */
  timeline = $state.raw<Entry[]>([]);
  rates = new Rates();
  /** By the clock of the browser: when the last answer came. */
  #at = 0;
  /** What the config belongs to, empty when it has to be asked for. */
  #configOf = '';
  /** By the gateway's clock. */
  #configAt = '';
  #configFailed = -Infinity;
  /** Counts the requests for the config, so that only the answer to the last one is taken. */
  #turn = 0;

  /** Whether the picture is from earlier, so that nobody knows how things are now. */
  get old(): boolean {
    return !!this.down || this.stale;
  }

  take(status: Status) {
    this.found = findings(status, this.rates);
    this.status = status;
    this.down = undefined;
    this.stale = false;
    this.#at = performance.now();
    session.node = status.node;
  }

  checkAge() {
    // shortcut: this clock can stand still while a computer sleeps, then the next answer or its failure tells.
    this.stale = !!this.status && performance.now() - this.#at > OLD;
  }

  /** Asks for the config only when it can be another one: each request is a line in the audit log. */
  keepConfig({ epoch, now, connections, sinks }: Status) {
    const of = JSON.stringify([epoch, connections.map((c) => [c.id, c.points]), sinks.map((s) => s.id)]);
    if (of === this.#configOf || performance.now() - this.#configFailed < CONFIG_RETRY) return;
    this.#configOf = of;
    this.#configAt = now;
    const turn = ++this.#turn;
    get<Config>('/api/config').then(
      (config) => {
        if (turn !== this.#turn) return;
        this.config = config;
        this.configError = undefined;
      },
      (e: ApiError) => {
        if (turn !== this.#turn) return;
        this.configError = e.code;
        this.#configFailed = performance.now();
        this.#configOf = '';
      },
    );
  }

  /** Adds new events, or begins again when the gateway service has started again. */
  takeEvents(page: EventPage) {
    const same = this.log?.epoch === page.epoch;
    const before = same ? this.log!.events : [];
    // The gateway keeps only the last events, so one that is missing here may have been a reload.
    const missed = same && isGap(page, before.at(-1)?.id ?? 0);
    this.log = { ...page, events: [...before, ...page.events].slice(-EVENTS) };
    this.logError = undefined;
    this.timeline = merge(page, undefined, this.timeline);
    // A new config that keeps all ids and numbers of points shows only here.
    const applied = page.events.some(
      (e) =>
        e.kind === 'reload' &&
        e.state === 'applied' &&
        Date.parse(e.ts) > Date.parse(this.#configAt),
    );
    if (applied || missed) this.#configOf = '';
  }

  /** Adds new sign-ins from `/api/audit`. */
  takeAudit(page: EventPage) {
    this.timeline = merge(undefined, page, this.timeline);
  }

  /** Forgets the sign-ins: only an Engineer who is looking at them may have them. */
  dropAudit() {
    this.timeline = this.timeline.filter((e) => e.source === 'daemon');
  }

  fail(code: string) {
    this.down = daemonDown(code, this.status);
  }

  reset() {
    this.status = this.down = this.config = this.configError = undefined;
    this.log = this.logError = undefined;
    this.found = [];
    this.timeline = [];
    this.stale = false;
    this.rates = new Rates();
    this.#configOf = this.#configAt = '';
    this.#configFailed = -Infinity;
    this.#turn++;
  }

  /** Title and next step of a finding in the chosen language. `here`: on the page of its connection. */
  say(finding: Finding, here = false): Words {
    return describe(finding, this.status, this.rates, prefs.lang, here, this.config);
  }
}

export const gateway = new Gateway();

/** Asks for the status every 2 s and for new events every 5 s until the returned function is called. */
export function watchGateway(): () => void {
  let over = false;
  const state = poll(async () => {
    try {
      const status = await get<Status>('/api/status', STATUS_LIMIT);
      if (over) return;
      gateway.take(status);
      gateway.keepConfig(status);
    } catch (e) {
      // Anything else than an `ApiError` means that the answer had not the form of a status.
      if (!over) gateway.fail(e instanceof ApiError ? e.code : 'daemon_invalid');
      throw e;
    }
  }, 2000);
  const events = poll(async () => {
    const { log } = gateway;
    try {
      const last = log && { epoch: log.epoch, id: log.events.at(-1)?.id ?? 0 };
      const page = await getNews('/api/events', last);
      if (!over) gateway.takeEvents(page);
    } catch (e) {
      const code = e instanceof ApiError ? e.code : 'daemon_invalid';
      // An older gateway service has no events.
      if (!over) gateway.logError = code === 'not_found' ? 'daemon_invalid' : code;
      throw e;
    }
  }, 5000);
  const check = () => gateway.checkAge();
  const timer = setInterval(check, 2000);
  document.addEventListener('visibilitychange', check);
  return () => {
    over = true;
    state.stop();
    events.stop();
    clearInterval(timer);
    document.removeEventListener('visibilitychange', check);
    gateway.reset();
  };
}
