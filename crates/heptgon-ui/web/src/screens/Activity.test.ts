import { flushSync, mount, unmount } from 'svelte';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { events, status } from '../fixtures';
import { day, moment, time } from '../lib/format';
import { gateway } from '../lib/gateway.svelte';
import { setLang } from '../lib/prefs.svelte';
import { session } from '../lib/session.svelte';
import type { Config, EventPage, EventRecord } from '../lib/types';
import Activity from './Activity.svelte';

const START = Date.parse(events.now);
const at = (minute: number) => new Date(START + minute * 60_000).toISOString();
const CONFIG = {
  sinks: [{ id: 'json-uns', type: 'mqtt-json', url: 'mqtt://b', sparkplug: null }],
  connections: [{ id: 'press-01', connector: 'modbus', asset: 'line1/press01', points: [] }],
} satisfies Config;

const entry = (id: number, minute: number, kind: string, target: string, state: string | null, code: string | null = null): EventRecord =>
  ({ id, ts: at(minute), kind, target, state, code });
const page = (epoch: string, entries: EventRecord[], oldest = entries[0]?.id ?? 0): EventPage =>
  ({ epoch, now: at(0), oldest, events: entries });
/** Events of outputs, one each minute, the last one just now. */
const many = (n: number) => Array.from({ length: n }, (_, i) => entry(i + 1, i + 1 - n, 'sink', `out-${i + 1}`, 'connected'));

let app: object | undefined;
let asked: string[];
/** What the web service has. Its answers follow `after`, like the real ones. */
let audit: EventPage;
let refuse: [status: number, code: string] | undefined;

beforeEach(() => {
  vi.useFakeTimers();
  asked = [];
  refuse = undefined;
  audit = page('ui-1', [
    entry(1, -200, 'login', 'ana', 'denied', '10.0.0.7'),
    entry(2, -199, 'login', 'ana', 'ok', '10.0.0.7'),
  ]);
  vi.stubGlobal('fetch', async (path: string) => {
    asked.push(path);
    if (refuse) return new Response(JSON.stringify({ code: refuse[1] }), { status: refuse[0] });
    const after = Number(new URL(path, 'https://gw.example').searchParams.get('after'));
    return new Response(JSON.stringify({ ...audit, events: audit.events.filter((e) => e.id > after) }));
  });
  gateway.config = CONFIG;
  session.user = { user: 'ana', role: 'engineer' };
});

afterEach(async () => {
  if (app) await unmount(app);
  app = undefined;
  document.body.innerHTML = '';
  gateway.reset();
  session.user = null;
  setLang('en');
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const $ = <T extends Element>(selector: string) => document.querySelector<T>(selector);
const $$ = <T extends Element>(selector: string) => [...document.querySelectorAll<T>(selector)];
const words = (e?: Element | null) => e?.textContent?.replace(/\s+/g, ' ').trim();
const rows = () => $$<HTMLTableRowElement>('tbody tr').map((tr) => [...tr.cells].map(words).filter(Boolean).join(' '));
const button = (name: string) => $$<HTMLButtonElement>('button').find((b) => words(b) === name);

async function later(ms: number) {
  await vi.advanceTimersByTimeAsync(ms);
  flushSync();
}

async function open(log: EventPage | null = events) {
  gateway.take(status('allFine'));
  if (log) gateway.takeEvents(log);
  app = mount(Activity, { target: document.body });
  await later(1);
}

const t = (minute: number, lang: 'en' | 'id' = 'en') => time(at(minute), lang);

test('one list of events and sign-ins, the newest first, under the name of the day', async () => {
  await open();
  expect(words($('h1'))).toBe('Activity');
  expect(rows()).toEqual([
    `${t(-6)} No answer from press-01. The gateway could not connect to the device.`,
    `${t(-190)} Output json-uns has no connection to its broker`,
    `${t(-199)} ana signed in. Address: 10.0.0.7`,
    `${t(-200)} Sign-in as ana failed: the password was wrong. Address: 10.0.0.7`,
    expect.stringMatching(/The new config was not loaded\. The config file has a mistake\.$/),
    `${t(-390)} Gateway started`,
  ]);
  // A sign beside the words, only where something went wrong.
  expect($$('tbody tr').map((tr) => tr.querySelector('svg.mark path')?.classList[0] ?? '')).toEqual(['fault', 'fault', '', 'warn', 'warn', '']);
  expect($$('h2').map(words)).toEqual([...new Set([-6, -190, -199, -200, -258, -390].map((m) => day(at(m), 'en')))]);
  expect($$('table').every((table) => table.querySelectorAll('th').length === 2)).toBe(true);
  setLang('id');
  await later(1);
  expect(rows()[2]).toBe(`${t(-199, 'id')} ana masuk. Alamat: 10.0.0.7`);
  expect(words($('h2'))).toBe(day(at(-6), 'id'));
});

test('each day has its heading once, also when new entries come', async () => {
  audit = page('ui-1', []);
  const DAY = 1440;
  const days = [entry(1, -2 * DAY, 'started', 'e', null), entry(2, -DAY, 'reload', 'e', 'applied'), entry(3, -DAY + 1, 'reload', 'e', 'applied')];
  await open(page('A', days));
  const headings = [-DAY, -2 * DAY].map((m) => day(at(m), 'en'));
  expect($$('h2').map(words)).toEqual(headings);
  expect($$('table').map((table) => table.querySelectorAll('tbody tr').length)).toEqual([2, 1]);
  const old = $$('h2');
  gateway.takeEvents(page('A', [entry(4, 0, 'reload', 'e', 'applied')], 1));
  await later(1);
  expect($$('h2').map(words)).toEqual([day(at(0), 'en'), ...headings]);
  expect($$('h2').slice(1)).toEqual(old);
});

test('names lead to their pages while they are in the config', async () => {
  await open(
    page('A', [
      entry(1, -5, 'connection', 'press-01', 'online'),
      entry(2, -4, 'connection', 'oven-02', 'removed'),
      entry(3, -3, 'sink', 'json-uns', 'connected'),
      entry(4, -2, 'sink', 'press-01', 'removed'),
      entry(5, -1, 'pump', 'press-01', 'full'),
    ]),
  );
  const links = () => $$('tbody a').map((a) => [words(a), a.getAttribute('href')]);
  expect(links()).toEqual([['json-uns', '#outputs'], ['press-01', '#connection/press-01']]);
  expect(rows()).toContain(`${t(-4)} oven-02 was removed from the config`);
  // A user can have the name of a connection.
  audit = { ...audit, events: [...audit.events, entry(3, 0, 'login', 'press-01', 'ok')] };
  gateway.config = undefined;
  await later(5000);
  expect(links()).toEqual([]);
  gateway.config = CONFIG;
  await later(1);
  expect(links()).toHaveLength(2);
});

test('the web service is asked every 5 s for what is new, the gateway not at all', async () => {
  await open();
  expect(asked).toEqual(['/api/audit?after=0']);
  audit.events.push(entry(3, 1, 'logout', 'bo', 'ok', '::1'));
  await later(5000);
  await later(5000);
  expect(asked).toEqual(['/api/audit?after=0', '/api/audit?after=2', '/api/audit?after=3']);
  expect(rows()[0]).toBe(`${t(1)} bo signed out. Address: ::1`);
  expect(rows()).toHaveLength(7);
  await unmount(app!);
  app = undefined;
  await later(60_000);
  expect(asked).toHaveLength(3);
  // The sign-ins are not kept, so the next visit asks for all of them.
  await open(null);
  expect(asked.at(-1)).toBe('/api/audit?after=0');
  expect(rows()).toHaveLength(7);
});

test('a Viewer sees the events, and that sign-ins are for Engineers', async () => {
  session.user = { user: 'bo', role: 'viewer' };
  await open();
  await later(20_000);
  expect(asked).toEqual([]);
  expect(rows()).toHaveLength(4);
  expect(words(document.body)).toContain('Only Engineers see sign-ins and sign-outs here.');
  setLang('id');
  await later(1);
  expect(words(document.body)).toContain('Hanya Engineer yang melihat siapa yang masuk dan keluar di sini.');
});

test('an Engineer who has become a Viewer meanwhile sees what a Viewer sees', async () => {
  await open();
  expect(rows()).toHaveLength(6);
  expect(words(document.body)).not.toContain('Only Engineers');
  refuse = [403, 'forbidden'];
  await later(5000);
  expect(rows()).toHaveLength(4);
  expect(words(document.body)).toContain('Only Engineers see sign-ins and sign-outs here.');
  expect(session.user!.role).toBe('viewer');
  const before = asked.length;
  await later(60_000);
  expect(asked).toHaveLength(before);
});

test('when only the sign-ins fail, a sentence says so and everything else stays', async () => {
  await open();
  refuse = [500, 'internal'];
  await later(5000);
  expect(rows()).toHaveLength(6);
  expect(words(document.body)).toContain('New sign-ins cannot be shown now. The web service on the gateway had an error of its own.');
  gateway.takeEvents(page(events.epoch, [entry(5, 1, 'connection', 'press-01', 'online')], 1));
  await later(1);
  expect(rows()).toHaveLength(7);
  refuse = undefined;
  await later(10_000);
  expect(words(document.body)).not.toContain('New sign-ins cannot be shown now.');
});

test('when only the events fail, a sentence says so', async () => {
  gateway.logError = 'daemon_invalid';
  await open(null);
  expect(words(document.body)).toContain('New events cannot be shown now.');
  expect(words(document.body)).not.toContain('Loading');
  expect(rows()).toHaveLength(2);
  gateway.takeEvents(events);
  await later(1);
  expect(words(document.body)).not.toContain('New events cannot be shown now.');
});

test('without an answer of the gateway its events are from before, the sign-ins are not', async () => {
  await open();
  gateway.fail('daemon_unreachable');
  await later(1);
  expect(words($('.notice strong'))).toBe('The gateway service is not answering');
  expect(words(document.body)).toContain(`Last seen ${moment(status('allFine').now, 'en')}`);
  expect($$('tbody tr').map((tr) => tr.classList.contains('old'))).toEqual([true, true, false, false, true, true]);
  // Without a network the web service does not answer either.
  refuse = [500, 'internal'];
  await later(5000);
  expect($$('tbody tr:not(.old)')).toHaveLength(0);
  refuse = undefined;
  await later(10_000);
  gateway.take(status('allFine'));
  await later(1);
  expect($('.old, .notice')).toBeNull();
});

test('before the first answers it is loading, not empty', async () => {
  refuse = [500, 'internal'];
  app = mount(Activity, { target: document.body });
  flushSync();
  expect(words(document.body)).toBe('Activity Loading …');
  gateway.fail('no_connection');
  refuse = [0, 'x'];
  await later(1);
  expect(words(document.body)).not.toContain('Loading');
  expect(words($('.notice strong'))).toBe('No connection to the gateway');
});

test('an empty list says what will be here and since when it counts', async () => {
  audit = page('ui-1', []);
  await open(page('A', []));
  const text = words(document.body)!;
  expect(text).toContain('No events yet.');
  expect(text).toContain(moment(status('allFine').started, 'en'));
  expect(text).toContain('journalctl -u heptgond');
  expect(text).toContain('journalctl -u heptgon-ui');
  expect($('table')).toBeNull();
  setLang('id');
  await later(1);
  expect(words(document.body)).toContain('Belum ada kejadian.');
});

test('a restart is visible, and what was before it stays', async () => {
  await open();
  gateway.takeEvents(page('next', [entry(1, 1, 'started', 'edge-01', null), entry(2, 2, 'connection', 'press-01', 'down', 'timeout')]));
  await later(1);
  expect(rows().slice(0, 4)).toEqual([
    `${t(2)} No answer from press-01. The device did not answer in time.`,
    `${t(1)} Gateway started`,
    'The gateway service has started again. Its older events are only on this page, and the last ones before the start may be missing.',
    `${t(-6)} No answer from press-01. The gateway could not connect to the device.`,
  ]);
  expect($$('tbody time')).toHaveLength(8);
  audit = page('ui-2', [entry(1, 3, 'login', 'bo', 'ok')]);
  await later(5000);
  expect(asked.slice(-2)).toEqual(['/api/audit?after=2', '/api/audit?after=0']);
  expect(rows().slice(0, 2)).toEqual([
    `${t(3)} bo signed in`,
    'The web service has started again. Older sign-ins are only on this page, and the last ones before the start may be missing.',
  ]);
  expect($$('tbody time')).toHaveLength(9);
});

test('a gap is named where it is, in both languages', async () => {
  audit = page('ui-1', [entry(7, -300, 'login', 'ana', 'ok')]);
  await open(page('A', [entry(1, -10, 'started', 'e', null)]));
  gateway.takeEvents(page('A', [entry(5, -1, 'reload', 'e', 'applied')]));
  await later(1);
  const [events, signIns] = [
    'Older events are no longer kept. The log on the gateway goes back further: journalctl -u heptgond.',
    'Older sign-ins are no longer kept. The log on the gateway goes back further: journalctl -u heptgon-ui.',
  ];
  expect(rows()).toEqual([`${t(-1)} New config loaded`, events, `${t(-10)} Gateway started`, `${t(-300)} ana signed in`, signIns]);
  setLang('id');
  await later(1);
  expect(rows()[1]).toMatch(/^Kejadian yang lebih lama sudah tidak disimpan\./);
  expect(rows()[4]).toMatch(/^Catatan masuk yang lebih lama sudah tidak disimpan\./);
});

test('100 entries at first, 100 more with each step, and the focus goes to the first of them', async () => {
  audit = page('ui-1', []);
  await open(page('A', many(250)));
  expect(rows()).toHaveLength(100);
  expect(rows().at(-1)).toContain('out-151 ');
  button('Show older')!.click();
  await later(1);
  expect(rows()).toHaveLength(200);
  expect(words(document.querySelector('tr:focus'))).toContain('out-150 ');
  button('Show older')!.click();
  await later(1);
  expect(rows()).toHaveLength(250);
  expect(words(document.querySelector('tr:focus'))).toContain('out-50 ');
  expect(button('Show older')).toBeUndefined();
});

test('new entries leave rows and focus alone, also in the last row, and are not announced', async () => {
  gateway.config = { ...CONFIG, sinks: many(250).map((e) => ({ ...CONFIG.sinks[0]!, id: e.target })) };
  audit = page('ui-1', []);
  await open(page('A', many(250)));
  const before = $$('tbody tr');
  const link = before.at(-1)!.querySelector('a')!;
  link.focus();
  gateway.takeEvents(page('A', [entry(251, 1, 'sink', 'out-1', 'connected'), entry(252, 2, 'sink', 'out-2', 'connected')], 1));
  audit.events.push(entry(1, 3, 'login', 'bo', 'ok'));
  await later(5000);
  expect(rows()).toHaveLength(103);
  expect($$('tbody tr').slice(3)).toEqual(before);
  expect(document.activeElement).toBe(link);
  expect($('[aria-live], [role=status], [role=log], [role=alert]')).toBeNull();
});

test('at the cap the list shows what is left, with the same rows and the focus', async () => {
  audit = page('ui-1', []);
  await open(page('A', many(500)));
  gateway.takeEvents(page('A', many(1000).slice(500), 1));
  await later(1);
  while (button('Show older')) {
    button('Show older')!.click();
    await later(1);
  }
  expect(rows()).toHaveLength(1000);
  const before = $$<HTMLElement>('tbody tr');
  const row = before[600]!;
  row.tabIndex = -1;
  row.focus();
  gateway.takeEvents(page('A', [entry(1001, 1, 'sink', 'new', 'connected')], 1));
  await later(1);
  // The oldest one gives way, and the row after the new oldest one says that older ones are gone.
  expect($$('tbody time')).toHaveLength(1000);
  expect(rows()[0]).toContain('new ');
  expect($$('tbody tr:has(time)').slice(1)).toEqual(before.slice(0, 999));
  expect(document.activeElement).toBe(row);
});

test('a page left open does not grow by itself, except while somebody reads further down', async () => {
  audit = page('ui-1', []);
  await open(page('A', many(250)));
  let id = 250;
  const more = async (n: number) => {
    const added = Array.from({ length: n }, () => entry(++id, 0, 'sink', `out-${id}`, 'connected'));
    gateway.takeEvents(page('A', added, 1));
    await later(1);
    return rows().length;
  };
  expect([await more(1), await more(50)]).toEqual([100, 100]);
  expect(rows()[0]).toContain('out-301 ');

  const scrolled = vi.spyOn(window, 'scrollY', 'get').mockReturnValue(900);
  const last = $$('tbody tr').at(-1);
  // The last one is the remark that older ones are gone.
  expect([await more(30), await more(500), await more(500)]).toEqual([130, 630, 1001]);
  expect(last!.isConnected).toBe(false);
  // Back at the top.
  scrolled.mockReturnValue(0);
  expect(await more(1)).toBe(100);

  button('Show older')!.click();
  await later(1);
  // The focus is in the list.
  expect(await more(5)).toBe(205);
  (document.activeElement as HTMLElement).blur();
  expect(await more(1)).toBe(200);
});

/** Hides the tab, or shows it again. */
function tab() {
  let hidden = false;
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
  return async (to: boolean) => {
    hidden = to;
    document.dispatchEvent(new Event('visibilitychange'));
    await later(1);
  };
}
/** The list keeps its height, so that the page stays where it is. */
const held = () => $$<HTMLElement>('div').map((e) => e.style.minHeight).find(Boolean);
const rowOf = (name: string) => $$<HTMLElement>('tr.entry').find((tr) => words(tr)!.includes(`${name} `));
const focusOn = (name: string) => {
  const row = rowOf(name)!;
  row.tabIndex = -1;
  row.focus();
};
const signIns = (n: number) => page('ui-1', Array.from({ length: n }, (_, i) => entry(i + 1, i - 700, 'login', `user-${i + 1}`, 'ok')));

test('after a change of tabs the reader is at the same place, with the focus on the same row', async () => {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(4300);
  const turn = tab();
  audit = signIns(150);
  await open();
  focusOn('user-90');
  const before = rows();
  let answer = () => {};
  const real = globalThis.fetch;
  vi.stubGlobal('fetch', async (path: string) => {
    await new Promise<void>((done) => (answer = done));
    return real(path);
  });
  await turn(true);
  expect(held()).toBe('4300px');
  expect(document.body.innerHTML).not.toContain('user-');
  expect(button('Show older')).toBeDefined();
  await turn(false);
  // Away again before the answer: the first place counts.
  await turn(true);
  await turn(false);
  await later(3000);
  expect(held()).toBe('4300px');
  expect(document.body.innerHTML).not.toContain('user-');
  button('Show older')!.click();
  await later(1);
  answer();
  await later(1);
  expect(rows()).toEqual(before);
  expect(held()).toBeUndefined();
  expect(document.activeElement).toBe(rowOf('user-90'));
});

test('the place is kept over a failed answer, but not for ever', async () => {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(4300);
  const turn = tab();
  audit = signIns(150);
  await open();
  focusOn('user-90');
  const before = rows();
  await turn(true);
  await later(600_000);
  expect(held()).toBe('4300px');
  // For example a computer that wakes up before its network does.
  refuse = [503, 'busy'];
  await turn(false);
  expect(held()).toBe('4300px');
  refuse = undefined;
  await later(10_000);
  expect(rows()).toEqual(before);
  expect(held()).toBeUndefined();
  expect(document.activeElement).toBe(rowOf('user-90'));

  await turn(true);
  await turn(false);
  await turn(true);
  // Each time another error.
  let n = 0;
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ code: `error_${++n}` }), { status: 500 }));
  await turn(false);
  await later(19_000);
  expect(held()).toBe('4300px');
  await later(2000);
  expect(held()).toBeUndefined();
  expect(rows()).toHaveLength(4);
});

test('the focus is not taken from where the reader has put it meanwhile', async () => {
  const turn = tab();
  audit = signIns(5);
  await open();
  focusOn('user-3');
  refuse = [503, 'busy'];
  await turn(true);
  await turn(false);
  const link = $<HTMLElement>('tbody a')!;
  link.focus();
  refuse = undefined;
  await later(10_000);
  expect(rowOf('user-3')).toBeDefined();
  expect(document.activeElement).toBe(link);
});

test('who has become a Viewer in a hidden tab finds no empty place', async () => {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(4300);
  const turn = tab();
  audit = signIns(5);
  await open();
  await turn(true);
  expect(held()).toBe('4300px');
  refuse = [403, 'forbidden'];
  await turn(false);
  expect(held()).toBeUndefined();
  expect(rows()).toHaveLength(4);
});

test('a list of sign-ins alone keeps its place too, and one that has grown keeps its rows', async () => {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(4300);
  const turn = tab();
  audit = signIns(150);
  await open(page('A', []));
  const scrolled = vi.spyOn(window, 'scrollY', 'get').mockReturnValue(900);
  audit.events.push(...signIns(170).events.slice(150));
  await later(5000);
  expect(rows()).toHaveLength(120);
  scrolled.mockReturnValue(0);
  await turn(true);
  expect(held()).toBe('4300px');
  expect(rows()).toHaveLength(0);
  expect(words(document.body)).toContain('Loading');
  await turn(false);
  expect(rows()).toHaveLength(120);
});

test('entries that came meanwhile do not move the text, unless the reader is at the top or has scrolled', async () => {
  const turn = tab();
  const scrolled = vi.spyOn(window, 'scrollY', 'get').mockReturnValue(900);
  const by = vi.spyOn(window, 'scrollBy').mockImplementation(() => {});
  // Each row is 40 px high.
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    return new DOMRect(0, $$('tr.entry').indexOf(this) * 40 - 900);
  });
  audit = signIns(80);
  await open();
  focusOn('user-50');
  const focus = vi.spyOn(HTMLElement.prototype, 'focus');
  const away = async (more: number, y = 900) => {
    by.mockClear();
    await turn(true);
    audit = signIns(audit.events.length + more);
    scrolled.mockReturnValue(y);
    await turn(false);
  };
  await away(0);
  expect(by.mock.calls.filter(([, y]) => y)).toEqual([]);
  expect(focus.mock.calls).toEqual([[{ preventScroll: true }]]);
  await away(2);
  expect(by.mock.calls).toEqual([[0, 80]]);
  await away(2, 700);
  expect(by).not.toHaveBeenCalled();
  scrolled.mockReturnValue(0);
  await away(2, 0);
  expect(by).not.toHaveBeenCalled();
});

test('in a hidden tab nothing of the sign-ins is kept, and a late answer does not bring them back', async () => {
  const turn = tab();
  const kept = () => gateway.timeline.filter((e) => e.source === 'ui').length;
  // The oldest rows are sign-ins.
  audit = signIns(150);
  await open();
  expect([rows().length, kept()]).toEqual([100, 150]);
  const before = rows();
  const daemon = $$('tbody tr').slice(0, 4);
  await turn(true);
  expect([rows().length, kept()]).toEqual([4, 0]);
  await turn(false);
  expect(asked).toEqual(['/api/audit?after=0', '/api/audit?after=0']);
  expect(rows()).toEqual(before);
  expect($$('tbody tr').slice(0, 4)).toEqual(daemon);

  let answer = () => {};
  const real = globalThis.fetch;
  vi.stubGlobal('fetch', async (path: string) => {
    await new Promise<void>((done) => (answer = done));
    return real(path);
  });
  await later(5000);
  await turn(true);
  answer();
  await later(1);
  expect(kept()).toBe(0);
  await turn(false);
  await unmount(app!);
  app = undefined;
  answer();
  await later(1);
  expect(kept()).toBe(0);
});

test('markup and very long names from outside are only text', async () => {
  const name = `<img src=x onerror=alert(1)>\u202e${'n'.repeat(227)}`;
  audit = page('ui-1', [entry(1, -1, '<b>act</b>', name, '<i>done</i>', '<u>\u202e')]);
  await open(page('A', [entry(1, -3, 'connection', name, 'online'), entry(2, -2, '<b>kind</b>', name, '<i>\u202e')]));
  expect($$('tbody img, tbody b, tbody i, tbody u')).toHaveLength(0);
  expect($$('tbody bdi').map(words)).toEqual(Array(3).fill(name.replace('\u202e', '\ufffd')));
  expect(document.body.textContent).not.toContain('\u202e');
});

test('nothing on the page can change anything', async () => {
  await open(page('A', many(250)));
  expect($$('button, input, select, form').map(words)).toEqual(['Show older']);
});
