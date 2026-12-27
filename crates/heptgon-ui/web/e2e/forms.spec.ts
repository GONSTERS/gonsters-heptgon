// Change connections and outputs with the forms, against the real services (FR-U04, NFR-06).
import type { Page } from '@playwright/test';
import { expect, OVEN, PRESS, test, type Gateway } from './gateway';

const ABOVE = '# the press is in hall 2, do not rename it';
const END = '# end of the list';
test.use({ connections: `\n  ${ABOVE}${PRESS}${OVEN}\n  ${END}` });

const CSV = `path,address,type,unit,scale_factor
motor/speed,constant:value=7,int32,rpm,
motor/temperature,constant:value=20,float64,°C,2
motor/running,toggle:period_s=4,bool,,
`;

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const field = (page: Page, name: string) => page.getByLabel(name, { exact: true });
const editor = (page: Page) => page.getByRole('textbox', { name: 'Text of the config file' });

/** A saved form ends on Config, where the draft is checked and applied. */
async function apply(page: Page, effect: string) {
  await expect(page).toHaveURL(/#yaml$/);
  await button(page, 'Check').click();
  await expect(page.getByText(effect)).toBeVisible();
  await button(page, 'Apply 1 change').click();
  await expect(page.getByText('Applied. heptgond runs this config now.')).toBeVisible();
}

async function value(page: Page, point: string, shown: string | RegExp) {
  await expect(page.getByRole('row', { name: point }).locator('td').nth(1)).toHaveText(shown);
}

function commentsKept(gateway: Gateway) {
  const text = gateway.readConfig();
  expect(text).toContain(`  ${ABOVE}\n  - id: press-01\n`);
  expect(text).toContain(`\n  ${END}\n`);
}

test('forms add a connection with points from CSV, change an output and remove a connection', async ({ page, gateway }) => {
  await gateway.signIn(page);
  const before = gateway.readConfig();

  await page.goto(`${gateway.url}#connections`);
  await page.getByRole('link', { name: 'Add a connection' }).click();
  await field(page, 'id').fill('mixer-03');
  await field(page, 'connector').selectOption('sim');
  await field(page, 'asset').fill('line3/mixer03');
  await field(page, 'interval_ms').fill('500');
  await page.getByText('Import from a file or paste').click();
  await page.getByLabel('Or choose a CSV file').setInputFiles({ name: 'mixer.csv', mimeType: 'text/csv', buffer: Buffer.from(CSV) });
  await expect(page.getByLabel('Paste cells with a header row, or CSV')).toHaveValue(CSV);
  await button(page, 'Add to the points').click();
  await expect(page.getByText('Points read: 3.')).toBeVisible();
  await expect(field(page, 'scale.factor of row 2')).toHaveValue('2');
  await button(page, 'Save to the draft').click();
  // Only a draft so far.
  expect(gateway.readConfig()).toBe(before);
  await apply(page, 'Add: connection mixer-03');
  await page.goto(`${gateway.url}#connection/mixer-03`);
  await value(page, 'motor/speed', '7');
  await value(page, 'motor/temperature', /^40(\.0+)?$/);
  await value(page, 'motor/running', /./);
  commentsKept(gateway);

  await page.goto(`${gateway.url}#outputs`);
  await page.getByRole('link', { name: 'Edit json-uns' }).click();
  await page.getByRole('group', { name: 'queue' }).getByLabel('max_bytes', { exact: true }).fill('64MB');
  await button(page, 'Save to the draft').click();
  await apply(page, 'Restart: output json-uns');
  expect(gateway.readConfig()).toContain('64MB');
  commentsKept(gateway);

  await page.goto(`${gateway.url}#connection/oven-02`);
  await page.getByRole('link', { name: 'Edit oven-02' }).click();
  page.once('dialog', (dialog) => dialog.accept());
  await button(page, 'Remove').click();
  await apply(page, 'Remove: connection oven-02');
  expect(gateway.readConfig()).not.toContain('oven-02');
  commentsKept(gateway);
  await page.goto(`${gateway.url}#connections`);
  await expect(page.getByRole('link', { name: 'mixer-03' })).toBeVisible();
  await expect(page.getByRole('link', { name: 'oven-02' })).toHaveCount(0);
});

test('a form keeps what was typed, is worked with the keyboard and leaves an unchanged entry alone', async ({ page, gateway }) => {
  await gateway.signIn(page);
  const before = gateway.readConfig();
  await page.goto(`${gateway.url}#edit/connection/press-01`);

  await button(page, 'Save to the draft').click();
  await expect(page.getByText('Nothing was changed, so the draft stays as it is.')).toBeVisible();

  // Down and up by keyboard; Enter goes down and does not send the form.
  await field(page, 'path of row 1').focus();
  await page.keyboard.press('Enter');
  await expect(field(page, 'path of row 2')).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(field(page, 'path of row 3')).toBeFocused();
  await page.keyboard.press('Shift+Enter');
  await expect(field(page, 'path of row 2')).toBeFocused();
  await page.keyboard.press('End');
  await page.keyboard.press('ArrowRight');
  await expect(field(page, 'address of row 2')).toBeFocused();
  await expect(page).toHaveURL(/#edit\/connection\/press-01$/);

  // Typed, and the field not left: a link must still ask.
  await field(page, 'asset').fill('line9/press01');
  page.once('dialog', (dialog) => dialog.dismiss());
  await page.getByRole('navigation').getByRole('link', { name: 'Outputs' }).click();
  await expect(page).toHaveURL(/#edit\/connection\/press-01$/);
  await expect(field(page, 'asset')).toHaveValue('line9/press01');
  // Back is refused as well, and the history is not shifted: the next Back still leaves the form.
  page.once('dialog', (dialog) => dialog.dismiss());
  await page.goBack();
  await expect(page).toHaveURL(/#edit\/connection\/press-01$/);
  await expect(field(page, 'asset')).toHaveValue('line9/press01');
  page.once('dialog', (dialog) => dialog.accept());
  await page.goBack();
  await expect(page).not.toHaveURL(/#edit/);
  await page.goForward();
  await field(page, 'asset').fill('line9/press01');
  page.once('dialog', (dialog) => dialog.accept());
  await page.getByRole('navigation').getByRole('link', { name: 'Config', exact: true }).click();
  await expect(editor(page)).toHaveValue(before);
});

test('pasted spreadsheet cells become points', async ({ page, gateway }) => {
  await gateway.signIn(page);
  await page.goto(`${gateway.url}#edit/connection/press-01`);
  await page.evaluate(() => navigator.clipboard.writeText('path\taddress\ttype\r\nextra/one\tconstant:value=1\tint32\r\n'));
  await page.getByText('Import from a file or paste').click();
  await page.getByLabel('Paste cells with a header row, or CSV').focus();
  await page.keyboard.press('ControlOrMeta+v');
  await button(page, 'Add to the points').click();
  await expect(field(page, 'path of row 4')).toHaveValue('extra/one');
  await button(page, 'Save to the draft').click();
  await apply(page, 'Restart: connection press-01');
  await page.goto(`${gateway.url}#connection/press-01`);
  await value(page, 'extra/one', '1');
});
