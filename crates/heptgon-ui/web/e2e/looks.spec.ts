import { AxeBuilder } from '@axe-core/playwright';
import type { APIRequestContext, Page } from '@playwright/test';
import { callTool, expect, test, type Gateway } from './gateway';

/** Good, uncertain and bad values, more rows than fit, long texts, and a device that does not answer. */
const CONNECTIONS = `
  - id: press-01
    connector: sim
    asset: line1/press01
    interval_ms: 500
    points:
      - { path: spindle/speed, address: 'ramp:min=0,max=3000,period_s=20', type: float64, unit: rpm }
      - { path: spindle/drift, address: 'constant:value=-385.55399400000005', type: float64, unit: rpm }
      - { path: spindle/load, address: 'constant:value=7,fault=uncertain', type: int32, unit: '%' }
      - { path: hydraulics/pressure, address: 'constant:value=7,fault=bad', type: int32, unit: bar }
${Array.from({ length: 12 }, (_, i) => `      - { path: c${i}, address: 'counter:step=${i + 1}', type: int32 }`).join('\n')}
  - id: labels-03
    connector: sim
    asset: line2/labels03
    interval_ms: 500
    points:
      - { path: a-long-name/without-a-place-to-break/pressure_behind_the_second_filter, address: 'constant:value=7', type: int32 }
      - { path: recipe, address: 'constant:value=A text that is longer than the room there is for it in a row of the table', type: string }
  - id: oven-02
    connector: modbus
    asset: line2/oven02
    interval_ms: 500
    modbus: { transport: tcp, host: 127.0.0.1, port: 9, unit_id: 1, byte_order: big, word_order: big, address_base: 0 }
    points:
      - { path: temperature, address: 'hr:1', type: uint16 }`;
test.use({ connections: CONNECTIONS });

const SCREENS = ['overview', 'connections', 'assets', 'outputs', 'alarms', 'activity', 'fleet', 'yaml', 'changes', 'agents', 'proposals', 'manual', 'about'];
/** With a point whose details are opened. */
const POINTS = [
  ['connection/press-01', 'spindle/speed'],
  ['connection/oven-02', 'temperature'],
  ['connection/labels-03', 'recipe'],
] as const;

/** The forms: new entries, points with and without a connector block, and an output. */
const FORMS = [
  'edit/connection',
  'edit/connection/press-01',
  'edit/connection/oven-02',
  'edit/sink',
  'edit/sink/sparkplug',
];

/**
 * No text and no control is out of reach at the right edge, and no table has to be pushed aside. Only
 * the one with the long texts may, and not on a phone, where each row is a block. And the points
 * table of a form, which has too many columns for any width.
 */
async function fits(page: Page) {
  page.removeAllListeners('console');
  page.on('console', (m) => m.text().startsWith('DBG') && process.stdout.write(`${m.text()}\n`));
  const outside = await page.evaluate(() => {
    const mayPush = innerWidth > 760 && location.hash === '#connection/labels-03';
    const inForm = location.hash.startsWith('#edit/connection') || location.hash === '#start';
    const found: string[] = [];
    for (const e of document.querySelectorAll('body *')) {
      let part: Element | null = e;
      // Code scrolls sideways by design; its box must still fit (the checks below look at it).
      if (e.parentElement?.closest('.diff')) continue;
      // Clipped away: only for screen readers.
      while (part && getComputedStyle(part).clipPath === 'none') part = part.parentElement;
      if (part || !e.checkVisibility() || ((mayPush || inForm) && e.closest('.scroll'))) continue;
      const style = getComputedStyle(e);
      const pushed = !e.matches('textarea, .diff') && /auto|scroll/.test(style.overflowX) && e.scrollWidth > e.clientWidth;
      if (e.matches('input.m')) console.log('DBG', pushed, style.overflowX, e.scrollWidth, e.clientWidth, e.getBoundingClientRect().right, document.documentElement.clientWidth);
      if (pushed || e.getBoundingClientRect().right > document.documentElement.clientWidth + 0.5) {
        found.push(`${e.tagName} ${e.getAttribute('class')} ${e.textContent!.trim().slice(0, 40)}`);
      }
    }
    return found;
  });
  expect(outside).toEqual([]);
}

async function accessible(page: Page) {
  const { violations } = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
    // Belongs to WCAG 2.2 AA, but axe leaves it out unless asked.
    .options({ rules: { 'target-size': { enabled: true } } })
    .analyze();
  expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join('\n')}`)).toEqual([]);
}

/** `ready` runs at each width before the checks. */
async function check(page: Page, what: string, ready?: (width: number) => Promise<void>) {
  for (const width of [390, 768, 1280]) {
    await page.setViewportSize({ width, height: 800 });
    await test.step(`${what}, ${width} px`, async () => {
      await ready?.(width);
      await fits(page);
      if (width !== 768) await accessible(page);
    });
  }
}

async function open(page: Page, gateway: Gateway, screen: string) {
  // A form asks for recent input (60 s), and the checks of the screens before it can take longer.
  await page.keyboard.press('Shift');
  await page.goto(`${gateway.url}#${screen}`);
  const [name, id, entry] = screen.split('/');
  const section = name === 'edit' ? (id === 'sink' ? 'outputs' : 'connections') : id ? 'connections' : name;
  // The manual and About are in the menu of the user, not in the navigation.
  if (name === 'manual' || name === 'about') await expect(page.locator('h1')).toBeVisible();
  else await expect(page.locator('nav [aria-current]')).toHaveAttribute('href', `#${section}`);
  if (name === 'edit') {
    await expect(page.locator('main form .fields').first()).toBeVisible();
    if (entry) await expect(page.locator('h1')).toContainText(entry);
  } else if (id) await expect(page.locator('h1')).toHaveText(id);
  await expect(page.locator('main')).not.toContainText(/Loading|Memuat|Reading the draft|membaca draf/);
}

/** Every screen, with the details of a point and with the menu open. */
async function checkAll(page: Page, gateway: Gateway) {
  for (const screen of SCREENS) {
    await open(page, gateway, screen);
    await check(page, screen);
  }
  for (const screen of FORMS) {
    await open(page, gateway, screen);
    await check(page, screen);
  }
  for (const [screen, point] of POINTS) {
    await open(page, gateway, screen);
    await check(page, screen);
    await page.getByRole('button', { name: point }).click();
    await check(page, `${screen} with details`);
  }
  await open(page, gateway, 'assets');
  await page.locator('tr.point button').first().click();
  await check(page, 'assets with details');
  await page.keyboard.press('Control+k');
  await check(page, 'search');
  await page.keyboard.press('Escape');
  await check(page, 'menu', async (width) => {
    // At 960 px another menu takes its place, a closed one.
    await expect(page.locator(width > 960 ? '.topbar details' : 'details + nav')).toBeVisible();
    const menu = page.locator(width > 960 ? '.topbar details' : 'header details');
    if ((await menu.getAttribute('open')) === null) await menu.locator('summary').click();
    await expect(menu).toHaveAttribute('open');
    await expect(menu.getByRole('button')).toBeVisible();
  });
  await page.keyboard.press('Escape');
}

/**
 * The states of the config screens that only input brings up. Leaves two versions and no draft.
 * No texts are used: the language changes them.
 */
async function checkConfig(page: Page, gateway: Gateway) {
  const editor = page.locator('textarea[name=config]');
  const check_ = page.locator('.acts button').first();
  await open(page, gateway, 'yaml');
  const text = await editor.inputValue();

  await editor.fill(`${text}connections: [\n`);
  await check_.click();
  await expect(page.locator('[aria-live] li')).not.toHaveCount(0);
  await check(page, 'config with problems');

  const changed = text.replace('step=1 ', 'step=1000 ').replace("'counter:step=1'", "'counter:step=100'");
  expect(changed).not.toBe(text);
  await editor.fill(changed);
  await check_.click();
  await expect(page.locator('.diff .a')).not.toHaveCount(0);
  await check(page, 'config with changes');

  await page.locator('.apply button').click();
  await expect(page.locator('.apply')).toHaveCount(0);
  await expect(page.locator('p[role=status][tabindex]')).toHaveText(/\S/);
  await check(page, 'config applied');

  await open(page, gateway, 'changes');
  await expect(page.locator('tbody tr')).toHaveCount(2);
  await page.locator('tbody button').last().click();
  await expect(page.locator('.diff .d')).not.toHaveCount(0);
  await check(page, 'versions compared');
}

/** The states of a form that only input brings up. Saves nothing. */
async function checkForm(page: Page, gateway: Gateway) {
  await open(page, gateway, 'edit/connection');
  const paste = page.locator('#points-paste');
  const append = page.locator('.import .acts button').first();
  await page.locator('details.import summary').click();

  await paste.fill('path,address\na,b');
  await append.click();
  await expect(page.locator('.import [role=alert]')).toBeVisible();
  await check(page, 'form with points that cannot be read');

  // More than one page of the table, and a path twice.
  const rows = Array.from({ length: 250 }, (_, i) => `a/${i % 249},constant:value=1,int32`);
  await paste.fill(['path,address,type', ...rows].join('\n'));
  await append.click();
  await expect(page.locator('#points-page')).toBeVisible();
  await expect(page.locator('.import p.w')).toBeVisible();
  await check(page, 'form with many points');

  // Sent without an id.
  await page.locator('button[type=submit]').click();
  await expect(page.locator('form > [role=alert]')).toBeVisible();
  await check(page, 'form that cannot be saved');
  page.once('dialog', (dialog) => dialog.accept());
  await page.goto(`${gateway.url}#overview`);
  await expect(page.locator('main form')).toHaveCount(0);
}

/**
 * Test read, browse and a new password (FR-U04, FR-U06). Saves nothing. No server here can be
 * browsed, so that answer and the stored names are made up, as long as they can be.
 */
async function checkProbes(page: Page, gateway: Gateway) {
  const read = page.getByRole('button', { name: /^(Read values|Baca nilai)$/ });
  await open(page, gateway, 'edit/connection/press-01');
  await read.click();
  await expect(page.locator('main td.m').filter({ hasText: /^c11$/ })).toBeVisible();
  await check(page, 'form with values read');
  // The port is closed.
  await open(page, gateway, 'edit/connection/oven-02');
  await read.click();
  await expect(page.locator('main form p.f[role=alert]')).toBeVisible();
  await check(page, 'form with a test that did not work');

  const nodes = Array.from({ length: 300 }, (_, i) => ({
    name: `AVariableWithAVeryLongNameAndNoPlaceToBreakIt_${i}`,
    address: `ns=2;s=Plant.Line1.Press01.Hydraulics.PressureBehindTheSecondFilter.${i}`,
    data_type: null,
  }));
  await page.route('**/api/config/browse', (route) => route.fulfill({ json: { connection: 'ua', nodes } }));
  await open(page, gateway, 'edit/connection');
  await page.getByLabel('id', { exact: true }).fill('ua');
  await page.getByLabel('connector', { exact: true }).selectOption('opcua');
  await page.getByRole('button', { name: /^(Browse|Jelajahi)$/ }).click();
  await page.locator('.nodes input[type=checkbox]').first().check();
  await check(page, 'form with nodes');
  page.once('dialog', (dialog) => dialog.accept());
  await page.goto(`${gateway.url}#overview`);
  await expect(page.locator('main form')).toHaveCount(0);

  const names = ['a'.repeat(64), 'broker'];
  await page.route('**/api/secrets', (route) => route.fulfill({ json: { dir: '/var/lib/heptgon/secrets', names } }));
  await open(page, gateway, 'edit/sink/json-uns');
  await page.locator('main form .acts button.l').click();
  await expect(page.getByText(names[0]!)).toBeVisible();
  await page.locator('[data-secret-name]').fill('broker');
  // Saved without a password.
  await page.locator('[data-secret-name]').press('Enter');
  await expect(page.locator('.panel [role=alert]')).toBeVisible();
  await check(page, 'form with the password panel');
  await page.unrouteAll();
}

/** A token that is shown once, the tables with the longest texts, and a proposal opened. */
async function checkAgents(page: Page, gateway: Gateway, request: APIRequestContext) {
  await open(page, gateway, 'agents');
  await page.locator('input[name=name]').fill('a'.repeat(64));
  await page.locator('select[name=scope]').selectOption('propose');
  await page.locator('main form button[type=submit]').click();
  const shown = page.locator('main input[readonly]');
  await expect(shown).toBeVisible();
  const token = await shown.inputValue();
  await check(page, 'a new token');

  // The oven at another address, with other points.
  const oven = {
    id: 'oven-02',
    connector: 'modbus',
    asset: 'line2/oven02',
    interval_ms: 500,
    modbus: {
      transport: 'tcp',
      host: `${'a-host-without-a-place-to-break.'.repeat(4)}example`,
      port: 9,
      unit_id: 1,
      byte_order: 'big',
      word_order: 'big',
      address_base: 0,
    },
    points: [{ path: 'temperature', address: 'hr:2', type: 'uint16' }],
  };
  const change = { op: 'replace', kind: 'connection', id: 'oven-02', value: oven };
  await callTool(request, gateway.url, token, 'propose_change', { change, reason: 'x'.repeat(1000) });

  await open(page, gateway, 'proposals');
  await check(page, 'proposals with one');
  await page.locator('tbody button').click();
  await expect(page.locator('.first li')).not.toHaveCount(0);
  await expect(page.locator('.diff .a')).not.toHaveCount(0);
  await check(page, 'a proposal opened');
}

for (const lang of ['en', 'id']) {
  for (const theme of ['light', 'dark'] as const) {
    test(`every screen fits and is accessible: ${lang}, ${theme}`, async ({ page, gateway, request }) => {
      test.setTimeout(480_000);
      // The language as chosen before, the theme as the system says.
      await page.emulateMedia({ colorScheme: theme });
      await page.addInitScript((l) => localStorage.setItem('heptgon.lang', l), lang);
      // The forms with every step on one page.
      await page.addInitScript(() => localStorage.setItem('heptgon.form-all', '1'));
      await page.goto(gateway.url);
      await expect(page.locator('html')).toHaveAttribute('lang', lang);
      await check(page, 'sign-in');
      await page.locator('input[name=username]').fill(gateway.user);
      await page.locator('input[name=password]').fill('wrong');
      await page.keyboard.press('Enter');
      await expect(page.getByRole('alert')).toBeVisible();
      await check(page, 'failed sign-in');
      await page.locator('input[name=password]').fill(gateway.password);
      await page.keyboard.press('Enter');
      await expect(page.getByRole('navigation')).toBeVisible();
      await expect(page.locator('.headline')).toContainText('oven-02');
      await checkAll(page, gateway);
      await checkForm(page, gateway);
      await checkProbes(page, gateway);
      await checkConfig(page, gateway);
      await checkAgents(page, gateway, request);

      gateway.proxy.cut();
      await page.goto(`${gateway.url}#overview`);
      await expect(page.locator('.headline')).toContainText('json-uns');
      await checkAll(page, gateway);

      // A page that was open keeps its values, now old ones; others only say what is wrong.
      await open(page, gateway, POINTS[0][0]);
      await page.getByRole('button', { name: POINTS[0][1] }).click();
      await gateway.stopDaemon();
      await expect(page.locator('.old').first()).toBeVisible();
      await check(page, 'old values');
      for (const screen of [...SCREENS, POINTS[0][0]]) {
        await open(page, gateway, screen);
        await check(page, `${screen} without the gateway service`);
      }
    });
  }
}

test('on a phone screen readers still get the heads of the columns, and each day has its name', async ({ page, gateway }) => {
  await page.setViewportSize({ width: 390, height: 800 });
  await gateway.signIn(page);
  // As the browser gives them away: its roles also depend on the styles.
  const cdp = await page.context().newCDPSession(page);
  const tables = async () => {
    const { nodes } = await cdp.send('Accessibility.getFullAXTree');
    const names = (role: string) =>
      nodes.filter((n) => !n.ignored && n.role?.value === role).map((n) => String(n.name?.value));
    return { tables: names('table'), heads: names('columnheader'), cells: names('cell').length };
  };

  await open(page, gateway, 'connections');
  const list = await tables();
  expect(list.heads).toEqual(['Name', 'Status', 'Protocol', 'Asset', 'Points', 'Values per second', 'Last']);
  expect(list.cells).toBe(3 * list.heads.length);
  await open(page, gateway, 'connection/oven-02');
  expect((await tables()).heads).toEqual(['Point', 'Value', 'Unit', 'Quality', 'Age', 'Address in device']);
  await open(page, gateway, 'activity');
  await expect(page.getByRole('row').first()).toBeAttached();
  const log = await tables();
  expect(log.heads).toEqual(['Time', 'Event']);
  expect(log.tables).toEqual(await page.locator('main h2').allTextContents());
});

test.describe('an empty install', () => {
  test.use({ connections: null });

  for (const lang of ['en', 'id']) {
    for (const theme of ['light', 'dark'] as const) {
      test(`the first run fits and is accessible: ${lang}, ${theme}`, async ({ page, gateway }) => {
        await page.emulateMedia({ colorScheme: theme });
        await page.addInitScript((l) => localStorage.setItem('heptgon.lang', l), lang);
        // Only for the message of a slow start.
        await page.clock.install();
        await page.goto(gateway.url);
        await page.locator('input[name=username]').fill(gateway.user);
        await page.locator('input[name=password]').fill(gateway.password);
        await page.keyboard.press('Enter');

        const offer = page.locator('main a[href="#start"]');
        await expect(offer).toBeVisible();
        await check(page, 'overview of an empty install');
        await offer.click();
        const submit = page.locator('main form button[type=submit]');
        await expect(submit).toBeVisible();
        await check(page, 'first run');

        await submit.click();
        await expect(page.locator('main form > [role=alert]')).toBeVisible();
        await check(page, 'first run that cannot be used');

        const fill = (section: string, field: string, text: string) =>
          page.locator(`section[aria-labelledby=start-${section}]`).getByLabel(field, { exact: true }).fill(text);
        await fill('node', 'id', gateway.enterprise);
        await fill('node', 'enterprise', gateway.enterprise);
        await fill('node', 'site', 'demo');
        await fill('broker', 'url', gateway.broker);
        await submit.click();
        await expect(page.locator('main p[tabindex]')).toBeFocused();
        await check(page, 'first run, waiting');
        await page.clock.fastForward(31_000);
        await expect(page.locator('main pre')).toBeVisible();
        await check(page, 'first run, late');
      });
    }
  }
});
