// Change the config from the browser, against the real services (FR-U05).
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import type { Page } from '@playwright/test';
import { expect, PRESS, test, type Gateway } from './gateway';

const MARKER = `${PRESS}
      - { path: marker, address: 'constant:value=7', type: int32 }`;
test.use({ connections: MARKER });

const editor = (page: Page) => page.getByRole('textbox', { name: 'Text of the config file' });
const button = (page: Page, name: string | RegExp) => page.getByRole('button', { name });
const applied = (page: Page) => expect(page.getByText('Applied. heptgond runs this config now.')).toBeVisible();

async function openConfig(page: Page, gateway: Gateway) {
  await page.goto(`${gateway.url}#yaml`);
  await expect(editor(page)).toHaveValue(/marker/);
}

/** Types a change of the constant, checks it and applies it. */
async function setMarker(page: Page, value: number) {
  const text = await editor(page).inputValue();
  await editor(page).fill(text.replace(/constant:value=\d+/, `constant:value=${value}`));
  await button(page, 'Check').click();
  await expect(page.getByText('Restart: connection press-01')).toBeVisible();
  await button(page, 'Apply 1 change').click();
  await applied(page);
}

async function marker(page: Page, gateway: Gateway, value: number) {
  await page.goto(`${gateway.url}#connection/press-01`);
  await expect(page.getByRole('row', { name: /marker/ }).locator('td').nth(1)).toHaveText(String(value));
}

test('a changed point shows its value, and an earlier version brings the old one back', async ({ page, gateway }) => {
  await gateway.signIn(page);
  await marker(page, gateway, 7);
  await openConfig(page, gateway);
  await setMarker(page, 42);
  expect(gateway.readConfig()).toContain('constant:value=42');
  await marker(page, gateway, 42);

  await page.goto(`${gateway.url}#changes`);
  await button(page, 'Compare version 1').click();
  await expect(page.getByRole('region', { name: 'Version 1 and the current file' })).toContainText('constant:value=7');
  await button(page, 'Use this version').click();
  await expect(editor(page)).toHaveValue(/constant:value=7'/);
  // Only a draft so far.
  expect(gateway.readConfig()).toContain('constant:value=42');
  await button(page, 'Check').click();
  await button(page, 'Apply 1 change').click();
  await applied(page);
  await marker(page, gateway, 7);
});

test('a hand edit during a draft is not overwritten', async ({ page, gateway }) => {
  await gateway.signIn(page);
  await openConfig(page, gateway);
  const draft = (await editor(page).inputValue()).replace('constant:value=7', 'constant:value=42');
  await editor(page).fill(draft);
  await button(page, 'Check').click();
  await expect(button(page, 'Apply 1 change')).toBeVisible();

  const hand = `${gateway.readConfig()}# by hand\n`;
  gateway.editConfig(hand);
  await button(page, 'Apply 1 change').click();
  await expect(page.getByText('The file changed since your draft started.', { exact: true })).toBeVisible();
  await expect(page.getByText('so it cannot be applied')).toBeVisible();
  expect(gateway.readConfig()).toBe(hand);
  await button(page, 'Open the new file').click();
  await expect(editor(page)).toHaveValue(hand);
  await expect(page.getByRole('textbox', { name: 'Your earlier draft' })).toHaveValue(draft);

  // An editor that replaces the link: shown and checked, not written.
  gateway.replaceLink(`${hand}# again\n`);
  await button(page, 'Load the file again').click();
  await expect(page.getByText('sudo heptgon-ui setup')).toBeVisible();
  await editor(page).fill(`${hand}# again\n`.replace('constant:value=7', 'constant:value=43'));
  await button(page, 'Check').click();
  await expect(page.getByText('The text is valid.')).toBeVisible();
  await expect(button(page, /^Apply/)).toHaveCount(0);
  expect(gateway.readConfig()).toBe(`${hand}# again\n`);
});

test('a reload that fails puts the old file back and says so', async ({ page, gateway }) => {
  await gateway.signIn(page);
  await openConfig(page, gateway);
  const before = gateway.readConfig();
  // It passes the check, which does not open a queue, and fails when the sink opens it.
  const queue = join(gateway.dir, 'bad-queue');
  mkdirSync(join(queue, 'cursor'), { recursive: true });
  await editor(page).fill(before.replace('queue: { overflow: drop_oldest }', `queue: { overflow: drop_oldest, dir: ${queue} }`));
  await button(page, 'Check').click();
  await button(page, 'Apply 1 change').click();
  const said = page.getByRole('alert');
  await expect(said).toContainText('Not applied.');
  await expect(said).toContainText('The old file is back');
  await expect(said).toContainText('heptgond runs the old config again.');
  await expect(said).not.toContainText('restart');
  expect(gateway.readConfig()).toBe(before);
  await marker(page, gateway, 7);
});

test('a death between writing the file and the reload is said at the next start', async ({ page, gateway }) => {
  await gateway.signIn(page);
  // Simulated: no product hook can stop the service at that point. The file is as the store would
  // have left it, the daemon was not asked, and the service is killed.
  gateway.editConfig(gateway.readConfig().replace('constant:value=7', 'constant:value=42'));
  await gateway.killUi();
  await gateway.startUi();
  await expect.poll(() => gateway.log('heptgon-ui')).toContain('the config file differs from the running one');

  await gateway.signIn(page);
  await page.goto(`${gateway.url}#yaml`);
  await expect(page.getByText('heptgond does not run this file.')).toBeVisible();
  await expect(page.getByText('Restart: connection press-01')).toBeVisible();
  await button(page, 'Check').click();
  await button(page, 'Apply 1 change').click();
  await applied(page);
  await expect(page.getByText('heptgond does not run this file.')).toBeHidden();
  await marker(page, gateway, 42);
});
