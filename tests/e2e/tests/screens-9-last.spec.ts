// Runs last in the screens run: 70 wrong codes lock code entry for ten minutes and use up the
// per-minute sign-in limit, which would break every spec after it.
import { expect, test } from '@playwright/test';
import { AT_SCHOOL, Device, FAR_AWAY, SCREENS, newDevice, shot } from '../harness/device';
import {
  ANDROID_CHROME,
  IOS_SAFARI,
  addPerson,
  enrollEmployee,
  getAdmin,
  issueEnrollmentLink,
  lastEnrolledPerson,
  openPeople,
  row,
  setTodayContract,
  withDb,
} from '../harness/screens';

test.describe.configure({ mode: 'default' });
test.skip(!SCREENS, 'screens run only (SCREENS=1)');

const PAGE_TIMEOUT = 20_000;

const opened: Device[] = [];
const track = (device: Device): Device => {
  opened.push(device);
  return device;
};

test.beforeEach(() => {
  test.setTimeout(180_000);
});
test.afterEach(async () => {
  for (const d of opened.splice(0)) await d.context.close().catch(() => undefined);
});

/** A synthetic install prompt, as Android Chrome fires it; retried until the app listens. */
async function offerInstall(page: Device['page'], expected: () => Promise<void>) {
  await expect(async () => {
    await page.evaluate(() => window.dispatchEvent(new Event('beforeinstallprompt', { cancelable: true })));
    await expected();
  }).toPass({ timeout: 15_000 });
}

/** Opens the welcome page of a new person on a phone with the given user agent. */
async function openWelcome(
  browser: Parameters<typeof getAdmin>[0],
  fullName: string,
  userAgent?: string,
): Promise<Device> {
  const admin = await getAdmin(browser);
  await addPerson(admin.page, fullName);
  const link = await issueEnrollmentLink(admin.page, fullName);
  const phone = track(await newDevice(browser, { mobile: true, userAgent }));
  await phone.page.goto(link);
  await expect(phone.page.getByRole('heading', { name: `Welkom ${fullName.split(' ')[0]}` })).toBeVisible({
    timeout: PAGE_TIMEOUT,
  });
  return phone;
}

async function startAndStop(page: Device['page']) {
  await page.getByRole('button', { name: 'Start je dag' }).click();
  await expect(page.getByText(/Gestart om \d{2}:\d{2}/)).toBeVisible({ timeout: PAGE_TIMEOUT });
  await page.getByRole('button', { name: 'Stop je dag' }).click();
  await expect(page.getByRole('heading', { name: /Gestopt om \d{2}:\d{2}/ })).toBeVisible({
    timeout: PAGE_TIMEOUT,
  });
}

test('03j: too many wrong codes', async ({ browser }) => {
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
});
