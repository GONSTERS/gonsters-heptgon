// The first run on an empty install (FR-U07): the page writes the config and the values flow.
import { expect, test } from './gateway';

test.use({ connections: null });

test('an empty install is set up in the browser and shows simulator values', async ({ page, gateway }) => {
  await gateway.signIn(page);
  await page.getByRole('link', { name: 'Set up this gateway' }).click();

  const node = page.getByRole('region', { name: 'This gateway' });
  await node.getByLabel('id', { exact: true }).fill(gateway.enterprise);
  await node.getByLabel('enterprise', { exact: true }).fill(gateway.enterprise);
  await node.getByLabel('site', { exact: true }).fill('demo');
  await page.getByRole('region', { name: 'Broker' }).getByLabel('url', { exact: true }).fill(gateway.broker);
  await page.getByRole('button', { name: 'Start the gateway' }).click();
  await expect(page.getByText('The config is written.')).toBeVisible();

  // The path unit starts the daemon; its units are tested by `deploy/packaging/systemd-test.sh`.
  await gateway.startDaemonWhenConfigured();

  await expect(page.locator('h1')).toHaveText('sim01');
  for (const [point, value] of [['spindle/speed', /\d/], ['counter/parts', /\d/], ['door/open', /true|false/]] as const) {
    await expect(page.getByRole('row').filter({ hasText: point })).toContainText(value);
  }
  // Published as typed, not only shown.
  await expect.poll(() => Buffer.concat(gateway.proxy.sent).toString()).toContain(`${gateway.enterprise}/demo/line1/demo`);
});
