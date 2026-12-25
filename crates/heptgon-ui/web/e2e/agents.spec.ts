// An AI agent from its token to a change (FR-A01 to FR-A04). The agent is this test's own plain
// JSON-RPC requests, not an AI client.
import { ask, callTool, expect, PRESS, test } from './gateway';

test.use({ connections: PRESS });

test('an agent reads and proposes, an Engineer applies, and a revoked token is refused', async ({ page, gateway, request }) => {
  await gateway.signIn(page);
  await page.goto(`${gateway.url}#agents`);
  await page.getByLabel('Name', { exact: false }).fill('helper');
  await page.getByLabel('Access').selectOption('propose');
  await page.getByRole('button', { name: 'Create token' }).click();
  const token = await page.getByLabel('Token of agent helper').inputValue();
  expect(token).toMatch(/^[0-9a-f]{64}$/);
  await page.getByRole('button', { name: 'I have copied it' }).click();
  await expect(page.locator('main')).not.toContainText(token);

  const hello = await ask(request, gateway.url, token, 'initialize', {
    protocolVersion: '2025-06-18',
    capabilities: {},
    clientInfo: { name: 'e2e', version: '1' },
  });
  expect(hello.status()).toBe(200);
  const { result } = await (await ask(request, gateway.url, token, 'tools/list')).json();
  expect(result.tools.map((t: { name: string }) => t.name)).toEqual([
    'get_status', 'list_connections', 'get_connection', 'list_outputs', 'read_values', 'list_events', 'get_config',
    'get_config_schema', 'diagnose_connection', 'test_read', 'browse_source', 'check_change', 'propose_change',
  ]);
  await expect
    .poll(async () => {
      const { untrusted } = await callTool(request, gateway.url, token, 'read_values', { id: 'press-01' });
      return untrusted.values.find((v: { point: string }) => v.point === 'spindle/speed')?.quality;
    })
    .toBe('good');

  const value = {
    id: 'oven-02',
    connector: 'sim',
    asset: 'line2/oven02',
    interval_ms: 500,
    points: [{ path: 'temperature', address: 'constant:value=180', type: 'float64' }],
  };
  const change = { op: 'add', kind: 'connection', value };
  expect((await callTool(request, gateway.url, token, 'check_change', { change })).ok).toBe(true);
  const before = gateway.readConfig();
  await callTool(request, gateway.url, token, 'propose_change', { change, reason: 'The oven is not read yet.' });
  expect(gateway.readConfig()).toBe(before);

  await page.goto(`${gateway.url}#proposals`);
  await page.getByRole('button', { name: 'Review proposal 1' }).click();
  await expect(page.locator('main')).toContainText('Added: connection oven-02');
  await page.getByRole('button', { name: 'Apply' }).click();
  await expect(page.getByText('heptgond runs this config now.')).toBeVisible();
  expect(gateway.readConfig()).toContain('oven-02');
  await expect
    .poll(async () => (await callTool(request, gateway.url, token, 'list_connections')).connections.map((c: { id: string }) => c.id))
    .toContain('oven-02');

  await page.goto(`${gateway.url}#agents`);
  page.once('dialog', (dialog) => dialog.accept());
  await page.getByRole('button', { name: 'Revoke helper' }).click();
  await expect(page.locator('main')).toContainText('No agent has a token.');
  expect((await ask(request, gateway.url, token, 'tools/list')).status()).toBe(401);
  expect(gateway.log('heptgon-ui')).not.toContain(token);
});
