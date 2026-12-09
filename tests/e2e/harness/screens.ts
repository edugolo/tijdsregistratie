/**
 * Helpers of the screens run (`SCREENS=1`, specs `screens-*.spec.ts`): a signed-in admin of the
 * installation that `e2e.spec.ts` set up, people added through the UI, enrollment links and the
 * employee phones that follow them.
 *
 * The screens specs run after `e2e.spec.ts` in the same database. The admin gets a new passkey
 * through an enrollment token that is put in the database (`newAdminDevice`): a saved passkey
 * cannot be reused, because its signature counter is out of date once it has signed in.
 */
import { Browser, Page, expect } from '@playwright/test';
import { createHash, randomBytes } from 'node:crypto';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { Client } from 'pg';
import { ARTIFACTS, Device, newDevice, qrFitsContainer, readQrLink } from './device';

export const IOS_SAFARI =
  'Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1';
export const ANDROID_CHROME =
  'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Mobile Safari/537.36';

const PAGE_TIMEOUT = 20_000;

type Geolocation = { latitude: number; longitude: number; accuracy: number };

/** The file that lists every state of the screens run that could not be photographed. */
export const MISSING_FILE = path.join(ARTIFACTS, 'screens-missing.txt');

/** What one state may take before it counts as lost: a hung page must not eat the test's time. */
const CAPTURE_BUDGET_MS = 90_000;

/**
 * Runs one independent state of the screens run. A failure is written to `screens-missing.txt`
 * (and, with `pageOf`, photographed as `<label>-FAILED`) and never rethrown: one broken state must
 * not fail the test, because Playwright would restart the worker and lose the other states.
 *
 * A state that does not finish within `budgetMs` (a page that stops answering ignores the action
 * timeout) is given up the same way, and its page is closed so that the abandoned steps stop; the
 * caller then asks for a new device (see `adminNow` in the specs).
 */
export async function capture(
  label: string,
  fn: () => Promise<void>,
  pageOf?: () => Page | undefined,
  budgetMs = CAPTURE_BUDGET_MS,
): Promise<void> {
  let timer: NodeJS.Timeout | undefined;
  let timedOut = false;
  const work = fn();
  work.catch(() => undefined);
  const deadline = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      timedOut = true;
      reject(new Error(`no result within ${budgetMs} ms`));
    }, budgetMs);
  });
  try {
    await Promise.race([work, deadline]);
  } catch (error) {
    const first = String(error instanceof Error ? error.message : error).split('\n')[0];
    fs.mkdirSync(ARTIFACTS, { recursive: true });
    fs.appendFileSync(MISSING_FILE, `MISSING ${label}: ${first}\n`);
    const page = pageOf?.();
    if (page && !page.isClosed()) {
      await page
        .screenshot({
          path: path.join(ARTIFACTS, `${label.replace(/\W+/g, '_')}-FAILED.png`),
          fullPage: true,
          timeout: 5_000,
        })
        .catch(() => undefined);
      if (timedOut) await page.close().catch(() => undefined);
    }
  } finally {
    clearTimeout(timer);
  }
}

/** A new desktop device that is signed in as the administrator of the installation, with a fresh passkey. */
export async function newAdminDevice(browser: Browser): Promise<Device> {
  const device = await newDevice(browser);
  // A new passkey for the existing administrator, through an enrollment token whose only stored
  // form is its hash (as for every token).
  const raw = randomBytes(32).toString('base64url');
  await withDb(async (db) => {
    const { rows } = await db.query(
      `SELECT person_id FROM role_assignment WHERE role = 'admin' ORDER BY created_at LIMIT 1`,
    );
    if (rows.length === 0) throw new Error('The installation has no administrator: run e2e.spec.ts first');
    await db.query(
      `INSERT INTO enrollment_token (token_hash, person_id, issued_by, expires_at)
       VALUES ($1, $2, $2, now() + interval '1 hour')`,
      [createHash('sha256').update(raw).digest(), rows[0].person_id],
    );
  });
  await device.page.goto(`/koppel#${raw}`);
  await device.page.getByRole('button', { name: 'Verder' }).click();
  await device.page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(device.page).toHaveURL(/\/beheer/, { timeout: PAGE_TIMEOUT });
  return device;
}

let adminDevice: Device | undefined;

/** The admin of the installation, signed in on a desktop browser; one per worker, reused by every test. */
export async function getAdmin(browser: Browser): Promise<Device> {
  if (adminDevice && !adminDevice.page.isClosed()) return adminDevice;
  adminDevice = await newAdminDevice(browser);
  return adminDevice;
}

/** Runs `work` with a connection to the throwaway database. */
export async function withDb<T>(work: (db: Client) => Promise<T>): Promise<T> {
  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    return await work(db);
  } finally {
    await db.end();
  }
}

/** The person whose passkey was made last: the employee who just enrolled. */
export function lastEnrolledPerson(db: Client): Promise<string> {
  return db
    .query('SELECT person_id FROM passkey ORDER BY created_at DESC LIMIT 1')
    .then((res) => res.rows[0].person_id as string);
}

/** The row of one person on the Vandaag or Mensen page. */
export function row(page: Page, name: string) {
  return page.getByRole('listitem').filter({ hasText: name });
}

export async function openPeople(page: Page) {
  await page.goto('/beheer/mensen');
  await expect(page.getByRole('heading', { name: 'Mensen', exact: true })).toBeVisible();
}

/** Adds an employee of the first school through the "Persoon toevoegen" form. */
export async function addPerson(page: Page, fullName: string) {
  await openPeople(page);
  await page.getByRole('button', { name: 'Persoon toevoegen' }).click();
  await page.getByLabel('Naam', { exact: true }).fill(fullName);
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
  await expect(row(page, fullName)).toBeVisible();
}

/** Opens the person's panel, asks for a new enrollment code and returns the link of its QR code. */
export async function issueEnrollmentLink(page: Page, fullName: string): Promise<string> {
  await openPeople(page);
  await row(page, fullName).getByRole('button').click();
  await page.getByRole('button', { name: 'Toestel koppelen' }).click();
  // Step-up: confirm with the passkey before the code is made, unless an earlier check is fresh.
  const confirm = page.getByRole('button', { name: 'Bevestigen', exact: true });
  const qr = page.getByRole('img', { name: 'QR-code om het toestel te koppelen' });
  await expect(qr.or(confirm)).toBeVisible();
  if (await confirm.isVisible()) await confirm.click();
  await expect(qr).toBeVisible();
  expect(await qrFitsContainer(qr)).toBe(true);
  return readQrLink(qr);
}

/**
 * Adds a person, links a new phone through the QR link and walks the employee onboarding to the
 * start screen. Without `geolocation` the phone has no location permission ("denied").
 */
export async function enrollEmployee(
  browser: Browser,
  admin: Page,
  fullName: string,
  opts: { geolocation?: Geolocation; userAgent?: string } = {},
): Promise<Device> {
  await addPerson(admin, fullName);
  const link = await issueEnrollmentLink(admin, fullName);
  const phone = await newDevice(browser, { mobile: true, userAgent: opts.userAgent });
  const { page } = phone;
  await page.goto(link);
  await expect(page.getByRole('heading', { name: `Welkom ${fullName.split(' ')[0]}` })).toBeVisible({
    timeout: PAGE_TIMEOUT,
  });
  await page.getByRole('button', { name: 'Verder' }).click();
  await page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(page.getByRole('heading', { name: 'Waarom je locatie?' })).toBeVisible();
  if (opts.geolocation) {
    await phone.context.grantPermissions(['geolocation'], { origin: new URL(page.url()).origin });
    await phone.context.setGeolocation(opts.geolocation);
  }
  await page.getByRole('button', { name: 'Ik begrijp het' }).click();
  await expect(page.getByRole('button', { name: 'Start je dag' })).toBeVisible({ timeout: PAGE_TIMEOUT });
  await expect(admin.getByText('Gekoppeld').first()).toBeVisible({ timeout: 15_000 });
  await admin.getByRole('button', { name: 'Klaar' }).click();
  return phone;
}

/** Gives the person a contract of `hours` (like "7:36") on today's weekday, from the admin's panel. */
export async function setTodayContract(admin: Page, fullName: string, hours: string) {
  await openPeople(admin);
  await row(admin, fullName).getByRole('button').click();
  const panel = admin.locator('aside.st-panel');
  const weekday = await admin.evaluate(() =>
    ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].indexOf(
      new Intl.DateTimeFormat('en-US', { timeZone: 'Europe/Brussels', weekday: 'short' }).format(new Date()),
    ),
  );
  await panel.locator(`#contract-day-${weekday}`).fill(hours);
  await panel.getByRole('button', { name: 'Contract opslaan' }).click();
  await expect(panel.getByText('Opgeslagen')).toBeVisible();
}
