import { defineConfig } from '@playwright/test';

// System Chromium; Playwright's own browser download is not used.
const executablePath = process.env.E2E_CHROMIUM ?? '/usr/bin/chromium-browser';

export default defineConfig({
  testDir: './tests',
  outputDir: './artifacts/test-results',
  globalSetup: './harness/global-setup.ts',
  // The scenarios share one server, one database and one installation: strictly sequential.
  fullyParallel: false,
  workers: 1,
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 15_000 },
  reporter: [['list']],
  use: {
    headless: true,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    locale: 'nl-BE',
    timezoneId: 'Europe/Brussels',
    launchOptions: {
      executablePath,
      // Chrome formats <input type=time> by its UI language, not by the context locale. On Linux
      // that language comes from the environment; the --lang switch is ignored there.
      args: ['--no-sandbox', '--disable-gpu', '--lang=nl-BE'],
      env: { ...process.env, LANGUAGE: 'nl_BE', LANG: 'nl_BE.UTF-8', LC_ALL: 'nl_BE.UTF-8' },
    },
  },
});
