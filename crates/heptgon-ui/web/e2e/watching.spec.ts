import { expect, PRESS, test } from './gateway';

test('a broker outage is found, and its end is seen', async ({ page, gateway }) => {
  await gateway.signIn(page);
  const title = page.getByRole('heading', { level: 1 });
  await expect(title).toHaveText('All values are reaching both outputs');

  gateway.proxy.cut();
  await expect(title).toHaveText(/^Output json-uns has (no connection to|not reached) its broker/);
  await expect(page.getByText(/values are stored on this gateway/)).toBeVisible();
  // The machines are still read, and the other output works.
  await page.getByRole('link', { name: 'Open Outputs' }).click();
  const output = (name: string) => page.locator('section', { has: page.getByRole('heading', { name, exact: true }) });
  const json = output('json-uns');
  await expect(json).toContainText('No connection for');
  await expect(json).toContainText('Last error');
  await expect(output('sparkplug')).toContainText('Connected');
  const waiting = json.locator('dl').nth(1).locator('dd').first();
  await expect.poll(async () => Number(await waiting.textContent())).toBeGreaterThan(20);

  await gateway.proxy.restore();
  await expect(json).not.toContainText('No connection for', { timeout: 60_000 });
  await expect(json.locator('dl').nth(2)).toContainText('Number 0');
  await page.getByRole('link', { name: 'Overview' }).click();
  await expect(title).toHaveText('All values are reaching both outputs');
  await page.getByRole('link', { name: 'All events' }).click();
  await expect(page.getByText('Output json-uns is connected to its broker again')).toBeVisible();
});

test('a restart of the gateway service needs no new sign-in', async ({ page, gateway }) => {
  await gateway.signIn(page);
  await page.getByRole('link', { name: 'Connections' }).click();
  await page.getByRole('link', { name: 'press-01' }).click();
  const counter = page.getByRole('row', { name: /counter/ });
  await expect(counter).toContainText('Good');
  const signIns: string[] = [];
  page.on('request', (request) => {
    if (request.method() !== 'GET') signIns.push(request.url());
  });

  await gateway.stopDaemon();
  await expect(page.getByRole('main').getByText('The gateway service is not answering')).toBeVisible();
  await expect(page.getByText(/^Last seen/)).toBeVisible();
  // It gets another token and other event numbers.
  await gateway.startDaemon();
  await expect(page.getByRole('main').getByText('The gateway service is not answering')).toBeHidden();
  await expect(counter).toContainText('Good');
  const value = () => counter.locator('td').nth(1).textContent();
  const before = await value();
  await expect.poll(value).not.toBe(before);
  await page.getByRole('link', { name: 'Activity' }).click();
  await expect(page.getByText('The gateway service has started again.')).toBeVisible();
  expect(signIns).toEqual([]);
});

test('the end of the session leads back to the same page', async ({ page, gateway }) => {
  await gateway.signIn(page);
  await page.goto(`${gateway.url}#connection/press-01?q=speed`);
  await expect(page.getByRole('row')).toHaveCount(2);

  // The sessions are in the memory of the web service.
  await gateway.stopUi();
  await expect(page.getByRole('main').getByText('No connection to the gateway')).toBeVisible();
  await gateway.startUi();
  await expect(page.getByText('Your session has ended. Sign in again.')).toBeVisible();
  await expect(page.getByLabel('User name')).toHaveValue(gateway.user);
  await page.getByLabel('Password').fill(gateway.password);
  await page.keyboard.press('Enter');

  await expect(page.getByRole('heading', { name: 'press-01' })).toBeVisible();
  await expect(page).toHaveURL(`${gateway.url}#connection/press-01?q=speed`);
  await expect(page.getByLabel('Search by point or address')).toHaveValue('speed');
  await expect(page.getByRole('row', { name: /spindle\/speed/ })).toContainText('Good');
});

test('the page of a removed connection says so', async ({ page, gateway }) => {
  await gateway.signIn(page);
  await page.goto(`${gateway.url}#connection/oven-02`);
  await expect(page.getByRole('row', { name: /temperature/ })).toContainText('Good');

  gateway.configure(PRESS);
  gateway.reload();
  await expect(page.getByText('This connection is no longer in the config.')).toBeVisible();
  await page.getByRole('link', { name: 'Open Connections' }).click();
  await expect(page.getByRole('link', { name: 'press-01' })).toBeVisible();
  await expect(page.getByRole('link', { name: 'oven-02' })).toHaveCount(0);
});
