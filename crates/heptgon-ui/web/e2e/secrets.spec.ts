// Set a password in the browser, use it, and read a new connection before saving it, against the real
// services (FR-U04, FR-U06, NFR-06).
import { randomUUID } from 'node:crypto';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from './gateway';

/** Every file below `dir` that holds `value`. Links are not followed: their targets are below too. */
function holding(dir: string, value: string): string[] {
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => join(entry.parentPath, entry.name))
    .filter((file) => readFileSync(file).includes(value))
    .map((file) => relative(dir, file));
}

test('a password set in the browser is used by an output and is in no file but the store', async ({ page, gateway }) => {
  const secret = `pw-${randomUUID()}`;
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const field = (name: string) => page.getByLabel(name, { exact: true });
  const answers: string[] = [];
  page.on('response', async (response) => {
    if (response.url().includes('/api/')) answers.push(await response.text().catch(() => ''));
  });
  await gateway.signIn(page);

  await page.goto(`${gateway.url}#edit/sink/json-uns`);
  await field('username').fill('press-user');
  await button('Set a new password for password').click();
  await field('Name to keep it under').fill('broker');
  await field('New password').fill(secret);
  await button('Save password').click();
  const reference = `\${file:${gateway.dir}/state/secrets/broker}`;
  await expect(field('password')).toHaveValue(reference);
  await button('Save to the draft').click();
  await expect(page).toHaveURL(/#yaml$/);

  await page.goto(`${gateway.url}#edit/connection`);
  await field('id').fill('mixer-03');
  await field('connector').selectOption('sim');
  await field('asset').fill('line3/mixer03');
  await field('interval_ms').fill('500');
  await page.getByText('Import from a file or paste').click();
  await page.getByLabel('Paste cells with a header row, or CSV').fill('path,address,type\nmotor/speed,constant:value=7,int32\n');
  await button('Add to the points').click();
  await button('Read values').click();
  const read = page.getByRole('table').filter({ has: page.getByRole('columnheader', { name: 'Quality' }) });
  await expect(read.getByRole('cell', { name: '7', exact: true })).toBeVisible();
  await expect(read.getByRole('cell', { name: 'Good' })).toBeVisible();
  // A test saves nothing.
  expect(gateway.readConfig()).not.toContain('mixer-03');
  await button('Save to the draft').click();

  await expect(page).toHaveURL(/#yaml$/);
  await button('Check').click();
  await expect(page.getByText('Restart: output json-uns')).toBeVisible();
  await expect(page.getByText('Add: connection mixer-03')).toBeVisible();
  const before = gateway.proxy.sent.length;
  await button('Apply 2 changes').click();
  await expect(page.getByText('Applied. heptgond runs this config now.')).toBeVisible();
  expect(gateway.readConfig()).toContain(reference);

  // The output signs in to the broker with it. The test broker takes anybody, so this shows that
  // the reference resolves and what is sent, not that a broker checks it.
  await expect.poll(() => Buffer.concat(gateway.proxy.sent.slice(before)).includes(secret)).toBe(true);
  await page.goto(`${gateway.url}#connection/mixer-03`);
  await expect(page.getByRole('row', { name: 'motor/speed' }).locator('td').nth(1)).toHaveText('7');

  expect(statSync(join(gateway.dir, 'state/secrets/broker')).mode & 0o777).toBe(0o600);
  expect(statSync(join(gateway.dir, 'state/secrets')).mode & 0o777).toBe(0o700);
  expect(holding(gateway.dir, secret)).toEqual(['state/secrets/broker']);
  // And the files that could have held it were there.
  expect(holding(gateway.dir, reference)).toEqual(expect.arrayContaining(['managed/heptgon.yaml']));
  expect(readdirSync(join(gateway.dir, 'ui/versions')).length).toBeGreaterThan(0);
  expect(gateway.log('heptgond')).toContain('secret-set');
  expect(gateway.log('heptgon-ui')).toContain('secret-set:broker');
  expect(gateway.log('heptgon-ui')).toContain('config-test-read:mixer-03');
  expect(answers.filter((answer) => answer.includes(secret))).toEqual([]);
  expect(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage, location.href]))).not.toContain(secret);
});
