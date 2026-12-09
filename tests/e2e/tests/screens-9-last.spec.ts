// Runs last in the screens run: 70 wrong codes lock code entry for ten minutes and use up the
// per-minute sign-in limit, which would break every spec after it.
import { expect, test } from '@playwright/test';
import * as fs from 'node:fs';
import { Device, SCREENS, newDevice, shot } from '../harness/device';
import { MISSING_FILE,
  capture,
} from '../harness/screens';

test.describe.configure({ mode: 'default' });
test.skip(!SCREENS, 'screens run only (SCREENS=1)');

const PAGE_TIMEOUT = 20_000;

const opened: Device[] = [];
const track = (device: Device): Device => {
  opened.push(device);
  return device;
};

/** The page of the newest phone of the running test, for the `-FAILED` photo of a state that broke. */
const lastPage = () => opened.at(-1)?.page;

test.beforeEach(() => {
  test.setTimeout(180_000);
});
test.afterEach(async () => {
  for (const d of opened.splice(0)) await d.context.close().catch(() => undefined);
});




test('03j: too many wrong codes', async ({ browser }) => {
  await capture('03j', async () => {
    const { page } = track(await newDevice(browser, { mobile: true }));
    await page.goto('/koppel');
    await expect(page.getByRole('heading', { name: 'Heb je een code?' })).toBeVisible({ timeout: PAGE_TIMEOUT });
    for (let attempt = 0; attempt < 70; attempt++) {
      await page.getByLabel('Code', { exact: true }).fill('ABCD-EFGH-JKLM');
      const [response] = await Promise.all([
        page.waitForResponse((r) => r.url().includes('/api/auth/code/')),
        page.getByRole('button', { name: 'Verder' }).click(),
      ]);
      if (response.status() === 429) break;
    }
    await expect(page.getByText('Te veel pogingen. Probeer het over enkele minuten opnieuw.')).toBeVisible();
    await shot(page, '03j-employee-code-rate-limited');
  }, lastPage);
});

// After the last state: what the whole screens run could not photograph, in the log of the job.
test.afterAll(() => {
  const missing = fs.existsSync(MISSING_FILE) ? fs.readFileSync(MISSING_FILE, 'utf8').trim() : '';
  console.log(missing ? `Screens that are MISSING:\n${missing}` : 'No screens are missing.');
});
