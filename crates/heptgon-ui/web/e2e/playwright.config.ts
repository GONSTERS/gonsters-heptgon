import { defineConfig } from '@playwright/test';

export default defineConfig({
  outputDir: '../test-results',
  // Each test has its own services, and they are debug builds.
  timeout: 90_000,
  expect: { timeout: 20_000 },
  fullyParallel: true,
  workers: 2,
  // A test that passes only at the second try shows a fault.
  retries: 0,
  forbidOnly: true,
  reporter: 'list',
  use: {
    actionTimeout: 20_000,
    browserName: 'chromium',
    // The certificate is made for each test, like the accounts and tokens in the traces.
    ignoreHTTPSErrors: true,
    locale: 'en-GB',
    viewport: { width: 1280, height: 800 },
    permissions: ['clipboard-read', 'clipboard-write'],
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
});
