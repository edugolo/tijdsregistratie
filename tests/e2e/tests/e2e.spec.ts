import { expect, test, Browser, Page, Request, Route } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Client } from 'pg';
import {
  AT_SCHOOL,
  Device,
  FAR_AWAY,
  SCHOOL,
  newDevice,
  origin,
  qrFitsContainer,
  readQrLink,
  shot,
} from '../harness/device';

test.describe.configure({ mode: 'default' });

const SETUP_ORGANISATION = 'Voorbeeldschool Test';
const EMPLOYEE_PAGE_TIMEOUT = 20_000;

let admin: Device;
let fatima: Device;
const early: Device[] = [];
/** Whether the QR svg fitted its container, one entry per enrollment (asserted in the last test). */
const qrFits: boolean[] = [];

async function countEvents(): Promise<number> {
  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    const res = await db.query('SELECT count(*)::int AS n FROM time_event');
    return res.rows[0].n as number;
  } finally {
    await db.end();
  }
}

/**
 * Validation only covers finished days. Copies today's events to yesterday (without coordinates)
 * and stops every day that is still open, so yesterday looks like a completed day to validate.
 */
async function copyTodayToYesterday() {
  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    await db.query(`
      INSERT INTO time_event (person_id, kind, server_ts, client_ts, site_id, zone_status, source)
      SELECT person_id, kind, server_ts - interval '1 day', NULL, site_id, zone_status, source
      FROM time_event
      WHERE server_ts >= (date_trunc('day', now() AT TIME ZONE 'Europe/Brussels') AT TIME ZONE 'Europe/Brussels')`);
    await db.query(`
      INSERT INTO time_event (person_id, kind, server_ts, site_id, zone_status, source)
      SELECT person_id, 'stop', server_ts + interval '1 hour', site_id, 'no_location', 'personal'
      FROM (
        SELECT DISTINCT ON (person_id) person_id, kind, server_ts, site_id
        FROM time_event
        WHERE server_ts < (date_trunc('day', now() AT TIME ZONE 'Europe/Brussels') AT TIME ZONE 'Europe/Brussels')
          AND server_ts >= (date_trunc('day', now() AT TIME ZONE 'Europe/Brussels') AT TIME ZONE 'Europe/Brussels') - interval '1 day'
        ORDER BY person_id, server_ts DESC
      ) last_event
      WHERE kind = 'start'`);
  } finally {
    await db.end();
  }
}

/** The row of one person on the Vandaag or Mensen page. */
function row(page: Page, name: string) {
  return page.getByRole('listitem').filter({ hasText: name });
}

async function openToday(page: Page) {
  await page.goto('/beheer');
  await expect(page.getByRole('heading', { name: 'Vandaag', exact: true })).toBeVisible();
}

async function openPeople(page: Page) {
  await page.goto('/beheer/mensen');
  await expect(page.getByRole('heading', { name: 'Mensen', exact: true })).toBeVisible();
}

/** Adds an employee, links a device through the QR link and walks the employee onboarding. */
async function enrollEmployee(
  browser: Browser,
  fullName: string,
  geolocation: { latitude: number; longitude: number; accuracy: number } | undefined,
): Promise<Device> {
  const page = admin.page;
  await openPeople(page);
  await page.getByRole('button', { name: 'Persoon toevoegen' }).click();
  await page.getByLabel('Naam', { exact: true }).fill(fullName);
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
  await expect(row(page, fullName)).toBeVisible();
  return linkDeviceAndEnroll(browser, fullName, geolocation, true);
}

/** Links a phone for a person who exists, through the QR link, and walks the employee onboarding.
 *  `takeShots` takes the screenshots of the very first enrollment. */
async function linkDeviceAndEnroll(
  browser: Browser,
  fullName: string,
  geolocation: { latitude: number; longitude: number; accuracy: number } | undefined,
  takeShots: boolean,
): Promise<Device> {
  const page = admin.page;
  // The row opens the person's modal, which holds "Toestel koppelen" (a new person's opens by itself).
  const person = page.getByRole('dialog');
  const own = person.getByRole('heading', { name: fullName });
  if (!(await own.isVisible())) {
    // Another person's modal may still be open from an earlier scenario: close it first.
    if (await person.isVisible()) {
      await page.keyboard.press('Escape');
      await expect(person).toBeHidden();
    }
    await row(page, fullName).getByRole('button').click();
  }
  await expect(person.getByRole('heading', { name: fullName })).toBeVisible();
  await page.getByRole('button', { name: 'Toestel koppelen' }).click();

  // Step-up: confirm with the passkey before the code is made, unless an earlier check is still fresh.
  const confirm = page.getByRole('button', { name: 'Bevestigen', exact: true });
  const qr = page.getByRole('img', { name: 'QR-code om het toestel te koppelen' });
  await expect(qr.or(confirm)).toBeVisible();
  if (await confirm.isVisible()) await confirm.click();
  await expect(qr).toBeVisible();
  qrFits.push(await qrFitsContainer(qr));
  const link = await readQrLink(qr);
  if (takeShots) await shot(page, '02-admin-enroll-qr');

  // Employee phone: no geolocation permission yet, so the explanation screen is shown.
  const phone = await newDevice(browser, { mobile: true });
  await phone.page.goto(link);
  const first = fullName.split(' ')[0];
  await expect(phone.page.getByRole('heading', { name: `Welkom ${first}` })).toBeVisible({
    timeout: EMPLOYEE_PAGE_TIMEOUT,
  });
  if (takeShots) await shot(phone.page, '03-employee-welcome');
  await phone.page.getByRole('button', { name: 'Verder' }).click();
  await expect(phone.page.getByRole('heading', { name: 'Maak je sleutel aan' })).toBeVisible();
  await phone.page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(phone.page.getByRole('heading', { name: 'Waarom je locatie?' })).toBeVisible();
  if (takeShots) await shot(phone.page, '04-employee-location-explain');

  if (geolocation) {
    await phone.context.grantPermissions(['geolocation'], { origin: origin() });
    await phone.context.setGeolocation(geolocation);
  }
  await phone.page.getByRole('button', { name: 'Ik begrijp het' }).click();
  await expect(phone.page.getByRole('button', { name: 'Start je dag' })).toBeVisible({
    timeout: EMPLOYEE_PAGE_TIMEOUT,
  });

  // The manager page polls and flips to "Gekoppeld".
  await expect(page.getByText('Gekoppeld').first()).toBeVisible({ timeout: 15_000 });
  await page.getByRole('button', { name: 'Klaar' }).click();
  await person.getByRole('button', { name: 'Sluiten' }).click();
  await expect(row(page, fullName).getByText('Gekoppeld')).toBeVisible();
  return phone;
}

test.afterAll(async () => {
  for (const d of [admin, fatima, ...early]) await d?.context.close().catch(() => undefined);
});

test('1. first-run setup creates the organisation and the admin', async ({ browser }) => {
  admin = await newDevice(browser);
  const { page } = admin;

  await page.goto('/');
  await expect(page).toHaveURL(/\/setup$/);
  await expect(page.getByRole('heading', { name: 'Welkom' })).toBeVisible();
  await shot(page, '01a-setup-welcome');

  // Wrong code first: refused.
  await page.getByLabel('Installatiecode').fill('XXXX-XXXX-XXXX');
  await page.getByRole('button', { name: 'Volgende' }).click();
  await expect(page.getByRole('alert')).toBeVisible();

  await page.getByLabel('Installatiecode').fill(process.env.E2E_SETUP_CODE!);
  await page.getByRole('button', { name: 'Volgende' }).click();

  await expect(page.getByRole('heading', { name: 'Je organisatie' })).toBeVisible();
  await page.getByLabel('Naam van de organisatie').fill(SETUP_ORGANISATION);
  await page.getByLabel('Korte naam').fill('Voorbeeld');
  await shot(page, '01b-setup-org');
  await page.getByRole('button', { name: 'Volgende' }).click();

  await expect(page.getByRole('heading', { name: 'Je eerste vestiging' })).toBeVisible();
  await page.getByLabel('Naam van de vestiging', { exact: true }).fill('Basisschool Voorbeeld');
  await page.getByLabel('Breedtegraad').fill(String(SCHOOL.lat));
  await page.getByLabel('Lengtegraad').fill(String(SCHOOL.lng));
  await page.getByLabel('Straal in meter').fill('150');
  await shot(page, '01c-setup-school');
  await page.getByRole('button', { name: 'Volgende' }).click();

  await expect(page.getByRole('heading', { name: 'Over jou' })).toBeVisible();
  await page.getByLabel('Je naam').fill('Beheerder Test');
  await expect(page.getByLabel('Ik ben ook verantwoordelijke van deze vestiging')).toBeChecked();
  await page.getByRole('button', { name: 'Volgende' }).click();

  await expect(page.getByRole('heading', { name: 'Maak je sleutel aan' })).toBeVisible();
  await shot(page, '01d-setup-key');
  await page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(page.getByRole('heading', { name: 'Klaar' })).toBeVisible();
  await shot(page, '01e-setup-done');

  expect(cspViolations(admin)).toEqual([]);
});

test('2. admin adds Fatima, links her phone through the enrollment link', async ({ browser }) => {
  await page2Overview();
  fatima = await enrollEmployee(browser, 'Fatima Test', AT_SCHOOL);
  await shot(fatima.page, '05-employee-home');
  await shot(admin.page, '06-admin-team-linked');
  expect(cspViolations(fatima)).toEqual([]);

  async function page2Overview() {
    await admin.page.getByRole('link', { name: 'Naar het overzicht' }).click();
    await expect(admin.page).toHaveURL(/\/beheer$/);
    await expect(admin.page.getByRole('heading', { name: 'Vandaag', exact: true })).toBeVisible();
  }
});

test('3. employee in the zone: one START event, then STOP gives the day summary', async () => {
  const { page } = fatima;
  const before = await countEvents();
  // Headless Chromium fires no beforeinstallprompt and is not iOS Safari: nothing to offer.
  await expect(page.getByRole('button', { name: 'Start je dag' })).toBeVisible();
  await expect(page.getByText('Zet de app op je gsm')).toHaveCount(0);
  // Both clicks of the double click run before dblclick() returns, so every clock request that
  // the app sends for them is already on the wire; the responses settle the count.
  const clockRequests: Promise<unknown>[] = [];
  const onRequest = (r: Request) => {
    if (r.url().endsWith('/api/clock')) clockRequests.push(r.response());
  };
  page.on('request', onRequest);
  // A slow server shows what the app is doing, in a status line under the disabled button.
  const slowClock = async (route: Route) => {
    await new Promise((resolve) => setTimeout(resolve, 1500));
    await route.continue();
  };
  await page.route('**/api/clock', slowClock);
  await page.getByRole('button', { name: 'Start je dag' }).dblclick();
  await expect(page.getByRole('status').filter({ hasText: 'Registreren…' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Even wachten' })).toBeDisabled();
  await expect(page.getByText(/Gestart om \d{2}:\d{2}/)).toBeVisible();
  await page.unroute('**/api/clock', slowClock);
  await shot(page, '07-employee-working');
  await Promise.all(clockRequests);
  page.off('request', onRequest);
  expect(clockRequests).toHaveLength(1);
  expect(await countEvents()).toBe(before + 1);

  // Back in the foreground the app fetches its day again, so a start made elsewhere shows.
  await page.waitForLoadState('networkidle');
  const [dayAgain] = await Promise.all([
    page.waitForResponse((r) => r.url().endsWith('/api/clock/today')),
    page.evaluate(() => document.dispatchEvent(new Event('visibilitychange'))),
  ]);
  expect(dayAgain.ok()).toBe(true);
  await expect(page.getByText(/Gestart om \d{2}:\d{2}/)).toBeVisible();

  await openToday(admin.page);
  await expect(row(admin.page, 'Fatima Test').getByText('Gestart', { exact: true })).toBeVisible();

  await page.getByRole('button', { name: 'Stop je dag' }).click();
  await expect(page.getByRole('heading', { name: /Gestopt om \d{2}:\d{2}/ })).toBeVisible();
  await expect(page.getByText('Tot morgen!')).toBeVisible();
  await shot(page, '08-employee-day-summary');
  expect(await countEvents()).toBe(before + 2);
  expect(cspViolations(fatima)).toEqual([]);

  // Someone who stopped is in no list of Vandaag.
  await openToday(admin.page);
  await expect(row(admin.page, 'Fatima Test')).toHaveCount(0);
});

test('3b. employee opens Mijn uren and sees today\'s start and stop', async () => {
  const { page } = fatima;
  // The day summary of scenario 3 is still showing; the link sits below everything else.
  await page.getByRole('link', { name: 'Mijn uren' }).click();
  await expect(page).toHaveURL(/\/mijn-uren$/);
  await expect(page.getByRole('heading', { name: 'Mijn uren', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Deze week' })).toBeVisible();
  // One row for today, with the start and the stop of scenario 3.
  await expect(page.getByRole('listitem')).toHaveCount(1);
  await expect(page.getByRole('listitem').filter({ hasText: /\d{2}:\d{2} – \d{2}:\d{2}/ })).toBeVisible();
  await expect(page.getByText(/^Gewerkt .* · contract .* · verschil .* \(tot vandaag\)$/)).toBeVisible();
  // The buttons stay reachable (aria-disabled, not disabled); there is no week after this one.
  await expect(page.getByRole('button', { name: 'Week erna' })).toHaveAttribute('aria-disabled', 'true');
  await shot(page, '08b-employee-my-hours');
  // The three weeks before can be opened one by one; the focus moves to the week title.
  await page.getByRole('button', { name: 'Week ervoor' }).click();
  const lastWeek = page.getByRole('heading', { name: 'Vorige week', exact: true });
  await expect(lastWeek).toBeVisible();
  await expect(lastWeek).toBeFocused();
  await expect(page.getByText('Geen uren in deze week.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Week erna' })).toHaveAttribute('aria-disabled', 'false');
  // "Terug" returns to the clock screen.
  await page.getByRole('button', { name: 'Terug' }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole('heading', { name: /Gestopt om|Goeiemorgen/ })).toBeVisible();
});

test('4. employee out of the zone: start is kept and flagged', async ({ browser }) => {
  const jonas = await enrollEmployee(browser, 'Jonas Test', FAR_AWAY);
  early.push(jonas);
  await jonas.page.getByRole('button', { name: 'Start je dag' }).click();
  await expect(jonas.page.getByRole('heading', { name: 'Je bent niet op de vestiging' })).toBeVisible();
  await expect(jonas.page.getByText(/We hebben je start toch bewaard om/)).toBeVisible();
  await shot(jonas.page, '09-employee-out-of-zone');

  await openToday(admin.page);
  await expect(row(admin.page, 'Jonas Test').getByText(/Niet op de vestiging/)).toBeVisible();
  await shot(admin.page, '10-admin-team-out-of-zone');
});

test('5. location denied: start is kept, "we weten niet waar je bent"', async ({ browser }) => {
  const amira = await enrollEmployee(browser, 'Amira Test', undefined);
  early.push(amira);
  const before = await countEvents();
  await amira.page.getByRole('button', { name: 'Start je dag' }).click();
  await expect(
    amira.page.getByRole('heading', { name: 'We weten niet waar je bent' }),
  ).toBeVisible({ timeout: 20_000 });
  await shot(amira.page, '11-employee-no-location');
  expect(await countEvents()).toBe(before + 1);
});

test('5b. coarse location: start is kept and the employee is told how to get an exact one', async ({
  browser,
}) => {
  test.setTimeout(120_000);
  // About 3 km accuracy, as an iPhone with "Exacte locatie" off reports. The app waits up to
  // 10 s for a better reading before it sends this one.
  const coarse = { ...AT_SCHOOL, accuracy: 3000 };
  const mila = await enrollEmployee(browser, 'Mila Test', coarse);
  early.push(mila);
  const before = await countEvents();
  await mila.page.getByRole('button', { name: 'Start je dag' }).click();
  await expect(mila.page.getByRole('heading', { name: 'We weten niet waar je bent' })).toBeVisible({
    timeout: 30_000,
  });
  await expect(mila.page.getByText('Je locatie is maar tot op 3,0 km nauwkeurig.')).toBeVisible();
  // Headless Chromium is not an iPhone: the text for other phones.
  await expect(
    mila.page.getByText(
      'Geef je browser toegang tot je exacte locatie (niet ‘bij benadering’) in de instellingen van je toestel.',
    ),
  ).toBeVisible();
  await shot(mila.page, '54-employee-coarse-location');
  expect(await countEvents()).toBe(before + 1);
});

test('6. login with the passkey after the session is gone', async () => {
  const { page, context } = fatima;
  await context.clearCookies();
  await page.goto('/');
  await expect(page).toHaveURL(/\/aanmelden$/);
  await shot(page, '12-employee-login');
  await page.getByRole('button', { name: 'Aanmelden' }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole('heading', { name: /Gestopt om|Goeiemorgen/ })).toBeVisible();
});

test('7. revoking the devices ends the session and the old passkey stops working', async () => {
  const { page } = fatima;
  await openPeople(admin.page);
  await row(admin.page, 'Fatima Test').getByRole('button').click();
  await admin.page.getByRole('button', { name: 'Toestel intrekken' }).click();
  await admin.page.getByRole('button', { name: 'Ja', exact: true }).click();
  // Step-up: confirm with the admin's own passkey (virtual authenticator).
  await admin.page.getByRole('button', { name: 'Bevestigen', exact: true }).click();
  await expect(row(admin.page, 'Fatima Test').getByText('Geen toestel')).toBeVisible();

  // The employee's next request ends on the login screen.
  await page.goto('/');
  await expect(page).toHaveURL(/\/aanmelden$/);
  await page.getByRole('button', { name: 'Aanmelden' }).click();
  await expect(page.getByText('Aanmelden is niet gelukt. Probeer opnieuw.')).toBeVisible();
  await expect(page).toHaveURL(/\/aanmelden$/);
  await shot(page, '13-employee-login-refused');
});

test('7b. admin adds and edits a school in Instellingen', async () => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Vestigingen', exact: true }).click();
  await page.getByRole('button', { name: 'Vestiging toevoegen' }).click();
  await expect(page.getByRole('heading', { name: 'Nieuwe vestiging' })).toBeVisible();

  // An untouched new form has defaults and shows no errors.
  await expect(page.getByLabel('Straal (meter)')).toHaveValue('150');
  await expect(page.getByLabel('Pauze (minuten)')).toHaveValue('30');
  await expect(page.getByLabel('Pauze na (minuten werk)')).toHaveValue('360');
  await expect(page.getByRole('alert')).toHaveCount(0);

  // Trying to save shows what is missing.
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.getByText('Vul een naam in.')).toBeVisible();

  await page.getByLabel('Naam', { exact: true }).fill('Tweede School');
  await page.getByLabel('Adres').fill('Voorbeeldlaan 2');
  await page.getByLabel('Breedtegraad').fill('50,86');
  await page.getByLabel('Lengtegraad').fill('4.36');
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Opgeslagen' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Nieuwe vestiging' })).toHaveCount(0);
  await expect(row(page, 'Tweede School')).toBeVisible();
  await shot(page, '14-admin-sites-desktop');
  await page.setViewportSize({ width: 390, height: 844 });
  await shot(page, '15-admin-sites-390');
  await page.setViewportSize({ width: 1280, height: 720 });

  // Edit opens that school in a modal; the page behind it is inert.
  await page.getByRole('button', { name: 'Bewerken: Tweede School' }).click();
  const siteDialog = page.getByRole('dialog');
  await expect(siteDialog.getByRole('heading', { name: 'Vestiging bewerken: Tweede School' })).toBeVisible();
  await expect(page.getByLabel('Adres')).toHaveValue('Voorbeeldlaan 2');
  await siteDialog.getByRole('button', { name: 'Annuleren' }).click();
  await expect(siteDialog).toHaveCount(0);
  await page.getByRole('button', { name: 'Vestiging toevoegen' }).click();
  await expect(siteDialog.getByRole('heading', { name: 'Nieuwe vestiging' })).toBeVisible();
  await expect(page.getByLabel('Naam', { exact: true })).toHaveValue('');
  await siteDialog.getByRole('button', { name: 'Annuleren' }).click();
  await expect(siteDialog).toHaveCount(0);

  // Unsaved changes are only discarded after confirmation, asked in the footer of the modal.
  await page.getByRole('button', { name: 'Bewerken: Tweede School' }).click();
  await page.getByLabel('Naam', { exact: true }).fill('Tweede School bis');
  await siteDialog.getByRole('button', { name: 'Annuleren' }).click();
  await expect(siteDialog.getByRole('button', { name: 'Weggooien' })).toBeVisible();
  await siteDialog.getByRole('button', { name: 'Verder bewerken' }).click();
  await expect(page.getByLabel('Naam', { exact: true })).toHaveValue('Tweede School bis');
  await page.keyboard.press('Escape');
  await expect(siteDialog.getByRole('button', { name: 'Weggooien' })).toBeVisible();
  await siteDialog.getByRole('button', { name: 'Verder bewerken' }).click();
  await siteDialog.getByRole('button', { name: 'Opslaan' }).click();
  await expect(row(page, 'Tweede School bis')).toBeVisible();
  await expect(siteDialog).toHaveCount(0);
});

test('7b2. a school added in Instellingen can be chosen for a new person without reloading', async () => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Vestigingen', exact: true }).click();
  await page.getByRole('button', { name: 'Vestiging toevoegen' }).click();
  await page.getByLabel('Naam', { exact: true }).fill('Derde School');
  await page.getByLabel('Adres').fill('Voorbeeldlaan 3');
  await page.getByLabel('Breedtegraad').fill('50,87');
  await page.getByLabel('Lengtegraad').fill('4.37');
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(row(page, 'Derde School')).toBeVisible();

  // Navigate inside the app, as a person would: no page reload.
  await page.getByRole('link', { name: 'Mensen', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Mensen', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Persoon toevoegen' }).click();
  const school = page.getByLabel('Vestiging', { exact: true });
  await expect(school.locator('option', { hasText: 'Derde School' })).toHaveCount(1);

  await page.getByLabel('Naam', { exact: true }).fill('Ruben Derde');
  await school.selectOption({ label: 'Derde School' });
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
  await expect(row(page, 'Ruben Derde')).toContainText('Derde School');
});

test('7c. admin adds an HR person (personeelsdienst) without a school', async () => {
  const { page } = admin;
  await openPeople(page);
  await page.getByRole('button', { name: 'Persoon toevoegen' }).click();

  // The validation message sits outside the label: the field keeps its plain accessible name.
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
  await expect(page.getByRole('alert').filter({ hasText: 'Vul een naam in.' })).toBeVisible();
  await expect(page.getByLabel('Naam', { exact: true })).toHaveAttribute('aria-invalid', 'true');

  await page.getByLabel('Naam', { exact: true }).fill('Hanne Personeel');
  await expect(page.getByLabel('Vestiging', { exact: true })).toBeVisible();
  await page.locator('label.st-seg', { hasText: 'Personeelsdienst' }).click();
  // HR works for the whole organisation: no school to choose.
  await expect(page.getByLabel('Vestiging', { exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();

  const hr = row(page, 'Hanne Personeel');
  await expect(hr).toBeVisible();
  await expect(hr).toContainText('Personeelsdienst');
  await expect(hr).not.toContainText('Basisschool Voorbeeld');
  const panel = page.getByRole('dialog');
  await expect(panel.getByRole('heading', { name: 'Hanne Personeel' })).toBeVisible();
  await expect(panel).toContainText('Personeelsdienst');
  await expect(panel.locator('header p')).not.toContainText('·');

  // An admin who is also manager of a school shows "Beheerder" only, not the school.
  await panel.getByRole('button', { name: 'Sluiten' }).click();
  await row(page, 'Beheerder Test').getByRole('button').click();
  await expect(panel.locator('header p')).toHaveText('Beheerder');
});

/**
 * The employee page "returns to the foreground": the app asks for its unread messages again.
 * Returns the texts of that answer, so the caller asserts on what the reload brought.
 */
async function returnToForeground(page: Page): Promise<string[]> {
  // Earlier inbox loads (of the page itself, or of a clock action) must have finished, or one of
  // their answers could be mistaken for the one the foreground triggers.
  await page.waitForLoadState('networkidle');
  const [response] = await Promise.all([
    page.waitForResponse((r) => r.url().endsWith('/api/messages/inbox')),
    page.evaluate(() => document.dispatchEvent(new Event('visibilitychange'))),
  ]);
  const inbox = (await response.json()) as { body: string }[];
  return inbox.map((m) => m.body);
}

/** Whether the URL query holds `view=berichten`, anywhere in it. */
const MESSAGES_VIEW = /[?&]view=berichten(&|$)/;
/** Whether the URL query holds a person to write to (`to=<uuid>`). */
const PERSON_CHOSEN = /[?&]to=[0-9a-f-]{36}(&|$)/;

test('7c2. internal messages: the admin writes to a school and to Fatima, she reads one, a withdrawn one never shows', async ({
  browser,
}) => {
  const { page } = admin;
  // Fatima's device was revoked in test 7: she links a new phone.
  early.push(fatima);
  fatima = await linkDeviceAndEnroll(browser, 'Fatima Test', AT_SCHOOL, false);
  await expect(fatima.page.getByRole('button', { name: 'Start je dag' })).toBeVisible();

  await openPeople(page);
  await page.getByRole('link', { name: 'Berichten', exact: true }).click();
  await expect(page).toHaveURL(MESSAGES_VIEW);
  await expect(page.getByRole('heading', { name: 'Nieuw bericht' })).toBeVisible();
  await expect(page.getByText('Je hebt nog geen berichten verstuurd.')).toBeVisible();
  // The admin may write to everyone; a manager never gets that choice.
  await expect(page.locator('label.st-seg', { hasText: 'Iedereen' })).toBeVisible();

  // Sending nothing shows everything that is missing.
  await page.getByRole('button', { name: 'Versturen', exact: true }).click();
  await expect(page.getByText('Kies een persoon.')).toBeVisible();
  await expect(page.getByText('Schrijf een bericht.')).toBeVisible();

  // To the whole school.
  await page.locator('label.st-seg', { hasText: 'Eén vestiging' }).click();
  await page.getByRole('button', { name: 'Versturen', exact: true }).click();
  await expect(page.getByText('Kies een vestiging.')).toBeVisible();
  await page.getByLabel('Vestiging', { exact: true }).selectOption({ label: 'Basisschool Voorbeeld' });
  const body = 'Morgen is de speelpleinwerking om 9 uur.';
  await page.getByLabel('Bericht', { exact: true }).fill(body);
  await expect(page.getByText(`${body.length} / 1000`)).toBeVisible();
  await shot(page, '31-admin-messages-compose');
  await page.getByRole('button', { name: 'Versturen', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Verstuurd.' })).toBeVisible();
  await expect(page.getByLabel('Bericht', { exact: true })).toHaveValue('');
  const school = page.locator('li.st-sent').filter({ hasText: 'Aan Basisschool Voorbeeld' });
  await expect(school).toContainText('Beheerder Test, ');
  await expect(school).toContainText(/0 van \d+ gelezen/);

  // Fatima comes back to the app: that reload brings the card, and "Gelezen" removes it for good.
  expect(await returnToForeground(fatima.page)).toContain(body);
  const card = fatima.page.getByRole('note').filter({ hasText: body });
  await expect(card).toContainText('Beheerder, ');
  await shot(fatima.page, '32-employee-message');
  await card.getByRole('button', { name: /Gelezen/ }).click();
  await expect(card).toHaveCount(0);
  expect(await returnToForeground(fatima.page)).not.toContain(body);
  await expect(card).toHaveCount(0);

  await openPeople(page);
  await page.getByRole('link', { name: 'Berichten', exact: true }).click();
  await expect(school).toContainText(/1 van \d+ gelezen/);

  // From the person panel: "Bericht sturen" opens this view with Fatima chosen.
  await openPeople(page);
  await row(page, 'Fatima Test').getByRole('button').click();
  await page.getByRole('link', { name: 'Bericht sturen', exact: true }).click();
  await expect(page).toHaveURL(MESSAGES_VIEW);
  await expect(page).toHaveURL(PERSON_CHOSEN);
  await expect(page.locator('label.st-seg.st-seg-on')).toHaveText('Eén persoon');
  await expect(page.getByText('Fatima Test', { exact: true })).toBeVisible();
  const second = 'Vergeet je badge niet.';
  await page.getByLabel('Bericht', { exact: true }).fill(second);
  await page.getByRole('button', { name: 'Versturen', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Verstuurd.' })).toBeVisible();
  const toFatima = page.locator('li.st-sent').filter({ hasText: 'Aan Fatima Test' });
  await expect(toFatima).toContainText('0 van 1 gelezen');

  // Withdrawn before she looks: it never shows for her, not even in her inbox.
  await toFatima.getByRole('button', { name: 'Intrekken', exact: true }).click();
  await toFatima.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(toFatima).toContainText('Ingetrokken op ');
  await expect(toFatima.getByRole('button', { name: 'Intrekken', exact: true })).toHaveCount(0);
  await shot(page, '33-admin-messages-sent');
  expect(await returnToForeground(fatima.page)).not.toContain(second);
  await expect(fatima.page.getByText(second)).toHaveCount(0);
  const inbox = await fatima.page.request.get(origin() + '/api/messages/inbox');
  expect(((await inbox.json()) as { body: string }[]).map((m) => m.body)).not.toContain(second);
  expect(cspViolations(fatima)).toEqual([]);
});

test('7d. admin links a second device in Mijn toestellen, both sign in, then one is revoked', async ({
  browser,
}) => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Mijn toestellen', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Mijn toestellen' })).toBeVisible();
  const devices = page.locator('li.st-row');
  await expect(devices).toHaveCount(1);
  await expect(devices.first()).toContainText('Dit toestel');
  await shot(page, '16-admin-my-devices');

  await page.getByRole('button', { name: 'Nog een toestel koppelen', exact: true }).click();
  // Step-up: confirm with the passkey before the code is made, unless an earlier check (test 7)
  // is still fresh.
  const qr = page.getByRole('img', { name: 'QR-code om het toestel te koppelen' });
  const confirm = page.getByRole('button', { name: 'Bevestigen', exact: true });
  await expect(qr.or(confirm)).toBeVisible();
  if (await confirm.isVisible()) await confirm.click();
  await expect(qr).toBeVisible();
  const link = await readQrLink(qr);

  // A second computer with its own virtual authenticator registers an additional passkey.
  const second = await newDevice(browser);
  early.push(second);
  await second.page.goto(link);
  await expect(second.page.getByRole('heading', { name: 'Welkom Beheerder' })).toBeVisible({
    timeout: EMPLOYEE_PAGE_TIMEOUT,
  });
  await second.page.getByRole('button', { name: 'Verder' }).click();
  await second.page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(second.page).toHaveURL(/\/beheer/, { timeout: EMPLOYEE_PAGE_TIMEOUT });
  await expect(page.getByText('Gekoppeld').first()).toBeVisible({ timeout: 15_000 });
  await page.getByRole('button', { name: 'Klaar' }).click();

  // The first device stays signed in and now lists both devices.
  await expect(devices).toHaveCount(2);
  await shot(page, '17-admin-two-devices');

  // Both devices can sign in with their own passkey.
  for (const d of [second, admin]) {
    await d.context.clearCookies();
    await d.page.goto('/');
    await expect(d.page).toHaveURL(/\/aanmelden$/);
    await d.page.getByRole('button', { name: 'Aanmelden' }).click();
    await expect(d.page).toHaveURL(/\/beheer/, { timeout: EMPLOYEE_PAGE_TIMEOUT });
  }

  // Revoke the other device: only its sessions end.
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Mijn toestellen', exact: true }).click();
  await expect(devices).toHaveCount(2);
  const other = devices.filter({ hasNotText: 'Dit toestel' });
  await other.getByRole('button', { name: 'Intrekken' }).click();
  await other.getByRole('button', { name: 'Ja', exact: true }).click();
  // New sign-in above, so the passkey check is asked again.
  await page.getByRole('button', { name: 'Bevestigen', exact: true }).click();
  await expect(devices).toHaveCount(1);
  await expect(devices.first()).toContainText('Dit toestel');

  await second.page.goto('/beheer');
  await expect(second.page).toHaveURL(/\/aanmelden$/);
  await second.page.getByRole('button', { name: 'Aanmelden' }).click();
  await expect(second.page.getByText('Aanmelden is niet gelukt. Probeer opnieuw.')).toBeVisible();
  // The first device is still signed in after a reload.
  await page.reload();
  await page.getByRole('button', { name: 'Mijn toestellen', exact: true }).click();
  await expect(devices).toHaveCount(1);
});

/** The day label of the Uren table ("ma 24 nov") for an ISO date. */
function dayLabel(iso: string): string {
  const days = ['zo', 'ma', 'di', 'wo', 'do', 'vr', 'za'];
  const months = ['jan', 'feb', 'mrt', 'apr', 'mei', 'jun', 'jul', 'aug', 'sep', 'okt', 'nov', 'dec'];
  const [y, m, d] = iso.split('-').map(Number);
  const weekday = new Date(Date.UTC(y, m - 1, d)).getUTCDay();
  return `${days[weekday]} ${d} ${months[m - 1]}`;
}

/** Hours and minutes of "now" in the browser time zone, as `<input type="time">` writes them. */
async function nowClock(page: Page): Promise<string> {
  return page.evaluate(() =>
    new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).format(new Date()),
  );
}

/** Hours and minutes of a unix timestamp in the organisation time zone, as the Uren pages show them. */
async function clockLabel(page: Page, ms: number): Promise<string> {
  return page.evaluate(
    (at) =>
      new Intl.DateTimeFormat('en-GB', {
        hour: '2-digit',
        minute: '2-digit',
        hourCycle: 'h23',
        timeZone: 'Europe/Brussels',
      }).format(new Date(at)),
    ms,
  );
}

test('7e. admin follows up the hours: correct a day, validate the period, a correction is refused, reopen', async () => {
  const { page } = admin;
  await page.goto('/beheer/uren');
  await expect(page.getByRole('heading', { name: 'Uren', exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Uren', exact: true })).toHaveAttribute('aria-current', 'page');

  // This week: Fatima has her start and stop of today.
  const card = (name: string) => page.locator('section.st-hours-person').filter({ hasText: name });
  await expect(card('Fatima Test')).toBeVisible();
  await expect(card('Fatima Test').locator('tbody tr')).toHaveCount(1);
  await expect(card('Jonas Test').getByText('Niet op de vestiging')).toBeVisible();
  await shot(page, '18-admin-hours-desktop');

  // Where Jonas's flagged registration happened: distance and direction, drawn as SVG.
  await card('Jonas Test').locator('button.st-link').click();
  const where = page.getByRole('dialog');
  const hint = /^(\d+ m|\d+,\d km) ten (noord|zuid|oost|west)\w* van Basisschool Voorbeeld \(straal \d+ m, nauwkeurigheid 10 m\)$/;
  await expect(where.getByText(hint)).toBeVisible();
  await expect(where.getByRole('img', { name: hint })).toBeVisible();
  await shot(page, '50-registration-location');
  await where.getByRole('button', { name: 'Sluiten' }).click();

  // The validation bar belongs to one school.
  await expect(page.getByText('Kies een vestiging om de periode te valideren.')).toBeVisible();
  await page.getByRole('button', { name: 'Basisschool Voorbeeld', exact: true }).click();
  const bar = page.getByRole('group', { name: /Validatie van/ });
  await expect(bar).toContainText('Niet gevalideerd');

  // Amira started without a location and never stopped: the admin adds the missing stop.
  await card('Amira Test').locator('button.st-link').click();
  const panel = page.getByRole('dialog');
  await expect(panel.getByRole('heading', { name: 'Amira Test' })).toBeVisible();
  await expect(panel.getByText('Geen locatie')).toBeVisible();
  await panel.getByRole('button', { name: 'Ontbrekende start/stop toevoegen' }).click();
  await panel.getByLabel('Tijdstip').fill(await nowClock(page));
  await panel.getByRole('button', { name: 'Opslaan' }).click();
  await expect(panel.getByText('Geef een reden van 3 tot 500 tekens.')).toBeVisible();
  await panel.getByLabel('Reden').fill('Vergat te stoppen');
  await panel.getByRole('button', { name: 'Opslaan' }).click();
  await expect(panel.getByText('Vergat te stoppen')).toBeVisible();
  await expect(panel.getByText('Beheerder Test, ')).toBeVisible();
  await expect(panel.getByText('Gecorrigeerd')).toBeVisible();
  await shot(page, '19-admin-hours-day-panel');
  await page.setViewportSize({ width: 390, height: 844 });
  await shot(page, '20-admin-hours-day-panel-390');
  await panel.getByRole('button', { name: 'Sluiten' }).click();
  await shot(page, '21-admin-hours-390');
  await page.setViewportSize({ width: 1280, height: 720 });
  await expect(card('Amira Test').getByText('Gecorrigeerd')).toBeVisible();

  // Only finished days can be validated: look at yesterday, with the same events.
  await copyTodayToYesterday();
  await page.getByRole('button', { name: 'Andere periode', exact: true }).click();
  const yesterday = await orgYesterday(page);
  await page.locator('#hours-from').fill(yesterday);
  await page.locator('#hours-to').fill(yesterday);
  // The card of the earlier period stays on screen until the new period has loaded: wait for the
  // day row of yesterday, which only exists after the change applied.
  await expect(card('Amira Test').locator('tbody tr')).toHaveCount(1);
  await expect(card('Amira Test').locator('button.st-link')).toHaveText(dayLabel(yesterday));

  // Validate the period: the confirmation lists the open points. The day panel stays open.
  const [dayResponse] = await Promise.all([
    page.waitForResponse((r) => r.url().endsWith('/api/hours/day')),
    card('Amira Test').locator('button.st-link').click(),
  ]);
  const day = await dayResponse.json();
  await expect(panel.getByRole('button', { name: 'Tijd aanpassen' }).first()).toBeVisible();

  // A replacement says what it replaced: the original time in the history, and struck through
  // next to the effective time. The start of the day is the first "Tijd aanpassen". Five minutes
  // earlier never leaves the day and stays before the stop.
  const started = Number(day.effective[0].at);
  const was = await clockLabel(page, started);
  const becomes = await clockLabel(page, started - 5 * 60_000);
  await panel.getByRole('button', { name: 'Tijd aanpassen' }).first().click();
  await panel.getByLabel('Tijdstip').fill(becomes);
  await panel.getByLabel('Reden').fill('Te laat geklokt');
  await panel.getByRole('button', { name: 'Opslaan' }).click();
  await expect(panel.getByText(`Gestart: ${was} aangepast naar ${becomes}`)).toBeVisible();
  // Scoped to the corrected row: a second moved event has its own struck-through time.
  const correctedRow = panel.locator('li.st-event').filter({ hasText: `(was ${was})` });
  await expect(correctedRow.locator('s.st-event-was')).toHaveText(`(was ${was})`);
  await shot(page, '21b-admin-hours-day-panel-replaced');
  // The day modal covers the page: close it to reach the validation bar.
  await panel.getByRole('button', { name: 'Sluiten' }).click();
  await expect(panel).toBeHidden();
  await bar.getByRole('button', { name: 'Periode valideren' }).click();
  // Jonas started outside the zone (4) and Mila with a too inaccurate location (5b).
  await expect(bar.getByText('2 dagen niet op de vestiging')).toBeVisible();
  await bar.getByRole('button', { name: 'Valideren', exact: true }).click();
  await expect(bar).toContainText('Gevalideerd door Beheerder Test op');
  await expect(card('Amira Test').getByText('Gevalideerd', { exact: true })).toBeVisible();
  await shot(page, '22-admin-hours-validated');

  // The day modal of a validated period is locked: the notice shows and no edit button is left.
  await card('Amira Test').locator('button.st-link').click();
  await expect(panel.getByText('Deze periode is gevalideerd. Heropen ze eerst.')).toBeVisible();
  await expect(panel.getByRole('button', { name: 'Tijd aanpassen' })).toHaveCount(0);
  await expect(panel.getByRole('button', { name: 'Ongeldig maken' })).toHaveCount(0);
  await expect(panel.getByRole('button', { name: 'Ontbrekende start/stop toevoegen' })).toHaveCount(0);

  // Whatever the screen shows, the server refuses a further correction.
  const refused = await page.request.post('/api/hours/correct', {
    headers: { Origin: origin() },
    data: {
      person_id: day.person_id,
      date: day.date,
      change: { Void: { event_id: day.effective[0].key } },
      reason: 'Nog een aanpassing',
    },
  });
  expect(refused.status()).toBe(409);
  await panel.getByRole('button', { name: 'Sluiten' }).click();

  // Reopen: validated no more.
  await bar.getByRole('button', { name: 'Heropenen' }).click();
  await bar.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(bar).toContainText('Niet gevalideerd');
  await expect(bar.getByRole('button', { name: 'Periode valideren' })).toBeVisible();

  // An open day panel unlocks at once as well.
  await card('Amira Test').locator('button.st-link').click();
  await expect(panel.getByRole('button', { name: 'Tijd aanpassen' }).first()).toBeVisible();
  await expect(panel.getByText('Deze periode is gevalideerd. Heropen ze eerst.')).toHaveCount(0);
  await panel.getByRole('button', { name: 'Sluiten' }).click();
});

test('7f. admin sets a contract type, contract, payroll number and cost centre', async () => {
  const { page } = admin;
  await openPeople(page);
  await row(page, 'Fatima Test').getByRole('button').click();
  const panel = page.getByRole('dialog');
  await expect(panel.getByRole('heading', { name: 'Contract' })).toBeVisible();
  await panel.locator('#contract-day-0').fill('7:36');
  await panel.locator('#contract-day-1').fill('x');
  await panel.getByRole('button', { name: 'Contract opslaan' }).click();
  await expect(panel.getByText('Gebruik uren en minuten, bijvoorbeeld 7:36.')).toBeVisible();
  // Digits only are hours and minutes: 0736 becomes 7:36 when the field is left.
  await panel.locator('#contract-day-1').fill('0736');
  await panel.locator('#contract-day-1').blur();
  await expect(panel.locator('#contract-day-1')).toHaveValue('7:36');
  // A personal break per weekday: empty follows the school, 0:00 is no break, more than 10:00 is refused.
  await panel.locator('#contract-break-3').fill('11:00');
  await panel.getByRole('button', { name: 'Contract opslaan' }).click();
  await expect(panel.getByText('Gebruik uren en minuten, bijvoorbeeld 0:30.')).toBeVisible();
  await panel.locator('#contract-break-3').fill('0045');
  await panel.locator('#contract-break-3').blur();
  await expect(panel.locator('#contract-break-3')).toHaveValue('0:45');
  await panel.locator('#contract-break-4').fill('0:00');
  // One or two digits are minutes in a break field: 10 becomes 0:10.
  await panel.locator('#contract-break-5').fill('10');
  await panel.locator('#contract-break-5').blur();
  await expect(panel.locator('#contract-break-5')).toHaveValue('0:10');
  await panel.getByRole('button', { name: 'Contract opslaan' }).click();
  await expect(panel.getByText('Opgeslagen')).toBeVisible();

  // The payroll number is masked until asked for.
  const payroll = panel.locator('#payroll-number');
  await expect(payroll).toHaveAttribute('type', 'password');
  await payroll.fill('P-100');
  await panel.getByRole('button', { name: 'Personeelsnummer opslaan' }).click();
  await expect(panel.getByText('Opgeslagen')).toBeVisible();
  await openPeople(page);
  await row(page, 'Fatima Test').getByRole('button').click();
  await expect(panel.locator('#payroll-number')).toHaveAttribute('type', 'password');
  await expect(panel.locator('#contract-day-0')).toHaveValue('7:36');
  await expect(panel.locator('#contract-break-3')).toHaveValue('0:45');
  await expect(panel.locator('#contract-break-4')).toHaveValue('0:00');
  await expect(panel.locator('#contract-break-5')).toHaveValue('0:10');
  await expect(panel.locator('#contract-break-0')).toHaveValue('');
  await panel.getByRole('button', { name: 'Toon personeelsnummer' }).click();
  await expect(panel.locator('#payroll-number')).toHaveValue('P-100');
  await expect(panel.locator('#payroll-number')).toHaveAttribute('type', 'text');
  await shot(page, '23-admin-person-contract');

  // Taken by someone else.
  await panel.getByRole('button', { name: 'Sluiten' }).click();
  await row(page, 'Amira Test').getByRole('button').click();
  await panel.locator('#payroll-number').fill('p-100');
  await panel.getByRole('button', { name: 'Personeelsnummer opslaan' }).click();
  await expect(panel.getByText('Dit personeelsnummer is al in gebruik.')).toBeVisible();
  // Nothing typed stays behind: unsaved input would ask before the next page load.
  await panel.locator('#payroll-number').fill('');

  // Cost centre of a school.
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Vestigingen', exact: true }).click();
  await page.getByRole('button', { name: 'Bewerken: Basisschool Voorbeeld' }).click();
  await page.getByLabel('Kostenplaats').fill('KP-1');
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Opgeslagen' })).toBeVisible();
  await page.getByRole('button', { name: 'Bewerken: Basisschool Voorbeeld' }).click();
  await expect(page.getByLabel('Kostenplaats')).toHaveValue('KP-1');
  await page.getByRole('dialog').getByRole('button', { name: 'Annuleren' }).click();

  // Contract types are made under Instellingen, then chosen per person in the panel.
  await page.getByRole('button', { name: 'Contracttypes', exact: true }).click();
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
  await page.getByLabel('Code', { exact: true }).fill('met spatie');
  await page.getByLabel('Naam', { exact: true }).fill('Contractueel');
  await page.getByRole('button', { name: 'Opslaan', exact: true }).click();
  await expect(
    page.getByText('Vul een code in van hoogstens 20 letters, cijfers, underscores of koppeltekens, die begint met een letter of cijfer.'),
  ).toBeVisible();
  await page.getByLabel('Code', { exact: true }).fill('contractueel');
  await page.getByRole('button', { name: 'Opslaan', exact: true }).click();
  const type = page.getByRole('listitem').filter({ hasText: 'Contractueel' });
  await expect(type).toContainText('contractueel');
  await expect(type).toContainText('Actief');
  await shot(page, '23b-admin-contract-types');

  await openPeople(page);
  await row(page, 'Fatima Test').getByRole('button').click();
  await panel.getByLabel('Soort contract').selectOption({ label: 'Contractueel' });
  await expect(panel.getByRole('status').filter({ hasText: 'Opgeslagen' })).toBeVisible();
  // The chosen type is still selected after the panel is reopened.
  await openPeople(page);
  await row(page, 'Fatima Test').getByRole('button').click();
  await expect(panel.getByLabel('Soort contract').locator('option:checked')).toHaveText(
    'Contractueel',
  );
  // Changing it back saves too, in the same open panel: the select follows the saved type, not
  // its own last pick. The status of the first save stays until the second choice is picked, so
  // the second save is awaited on its response before the status is checked again.
  const typeSelect = panel.getByLabel('Soort contract');
  const saved = panel.getByRole('status').filter({ hasText: 'Opgeslagen' });
  await typeSelect.selectOption({ label: 'Geen' });
  await expect(saved).toBeVisible();
  await Promise.all([
    page.waitForResponse((r) => r.url().endsWith('/api/hours/contract-type/person')),
    typeSelect.selectOption({ label: 'Contractueel' }),
  ]);
  await expect(saved).toBeVisible();
  // The select is off while a choice is saved and back on once the second save is done.
  await expect(typeSelect).toBeEnabled();
  // The reopened panel shows the type changed back.
  await openPeople(page);
  await row(page, 'Fatima Test').getByRole('button').click();
  await expect(panel.getByLabel('Soort contract').locator('option:checked')).toHaveText(
    'Contractueel',
  );
});

/** Yesterday in the organisation time zone as `<input type="date">` writes it. */
async function orgYesterday(page: Page): Promise<string> {
  return page.evaluate(() =>
    new Intl.DateTimeFormat('en-CA', { timeZone: 'Europe/Brussels', year: 'numeric', month: '2-digit', day: '2-digit' }).format(
      new Date(Date.now() - 24 * 60 * 60 * 1000),
    ),
  );
}

/** Opens Uren > Export and chooses yesterday as the period (only finished days are validated). */
async function openExportForYesterday(page: Page) {
  await page.goto('/beheer/uren');
  await page.getByRole('button', { name: 'Export', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Export voor de loonadministratie' })).toBeVisible();
  await page.getByRole('button', { name: 'Andere periode', exact: true }).click();
  const yesterday = await orgYesterday(page);
  await page.locator('#export-from').fill(yesterday);
  await page.locator('#export-to').fill(yesterday);
}

test('7g. HR or admin exports: problems first, then preview and download, then verify', async () => {
  const { page } = admin;
  await openExportForYesterday(page);
  const download = page.getByRole('button', { name: 'Downloaden', exact: true });
  const preview = page.getByRole('button', { name: 'Voorbeeld', exact: true });
  await expect(download).toBeDisabled();
  await preview.click();
  const problems = page.getByRole('alert').filter({ hasText: 'Dit moet eerst nog in orde' });
  await expect(problems).toContainText('nog niet gevalideerd');
  await expect(download).toBeDisabled();
  await shot(page, '24-admin-export-problems');

  // Each unvalidated school links to Uren for that school and period: validate it there.
  const links = await problems.getByRole('button', { name: 'Naar de uren' }).count();
  expect(links).toBeGreaterThan(0);
  for (let i = 0; i < links; i++) {
    await openExportForYesterday(page);
    await preview.click();
    await problems.getByRole('button', { name: 'Naar de uren' }).first().click();
    const bar = page.getByRole('group', { name: /Validatie van/ });
    await expect(bar).toBeVisible();
    await bar.getByRole('button', { name: 'Periode valideren' }).click();
    await bar.getByRole('button', { name: 'Valideren', exact: true }).click();
    await expect(bar).toContainText('Gevalideerd door Beheerder Test op');
  }

  // Now only missing payroll numbers are left: each name opens the person panel.
  await openExportForYesterday(page);
  await preview.click();
  await expect(problems).toContainText('nog geen personeelsnummer');
  await expect(problems).not.toContainText('nog niet gevalideerd');
  const names = await problems.locator('ul.st-issues').last().getByRole('button').allTextContents();
  expect(names.length).toBeGreaterThan(0);
  for (const [index, name] of names.entries()) {
    await openExportForYesterday(page);
    await preview.click();
    await problems.getByRole('button', { name, exact: true }).click();
    await expect(page).toHaveURL(/\/beheer\/mensen\?open=/);
    const panel = page.getByRole('dialog');
    await expect(panel.getByRole('heading', { name })).toBeVisible();
    await panel.locator('#payroll-number').fill(`P-20${index}`);
    await panel.getByRole('button', { name: 'Personeelsnummer opslaan' }).click();
    await expect(panel.getByText('Opgeslagen')).toBeVisible();
  }

  // Nothing blocks any more: preview shows rows, the download is enabled.
  await openExportForYesterday(page);
  await preview.click();
  await expect(page.getByText(/^\d+ rij(en)?/).first()).toBeVisible();
  await expect(page.locator('table.st-table-preview tbody tr').first()).toBeVisible();
  await expect(download).toBeEnabled();
  await shot(page, '25-admin-export-preview');

  const [file] = await Promise.all([page.waitForEvent('download'), download.click()]);
  expect(file.suggestedFilename()).toMatch(/^[^/\\]+\.(csv|xlsx)$/);
  await expect(page.getByText(/gedownload · \d+ rij(en)? · controlegetal [0-9a-f]{12}$/)).toBeVisible();
  await shot(page, '26-admin-export-done');

  // The history lists the export; checking it again gives the same checksum.
  const history = page.locator('table').last();
  await expect(history.locator('tbody tr').first()).toContainText('Beheerder Test');
  await history.getByRole('button', { name: 'Controleren' }).first().click();
  await expect(history.getByText('Klopt').first()).toBeVisible();

  // An exported period is locked: the plain reopen is refused with the date of the export, and
  // only an admin goes on, with a reason.
  await page.goto('/beheer/uren');
  await page.getByRole('button', { name: 'Andere periode', exact: true }).click();
  const exportedDay = await orgYesterday(page);
  await page.locator('#hours-from').fill(exportedDay);
  await page.locator('#hours-to').fill(exportedDay);
  await page.getByRole('button', { name: 'Basisschool Voorbeeld', exact: true }).click();
  const bar = page.getByRole('group', { name: /Validatie van/ });
  await expect(bar).toContainText('Gevalideerd door Beheerder Test op');
  await bar.getByRole('button', { name: 'Heropenen' }).click();
  await bar.getByRole('button', { name: 'Ja', exact: true }).click();
  const warning = bar.getByRole('alert').filter({ hasText: 'Deze periode is al geëxporteerd op' });
  await expect(warning).toContainText('Heropenen kan alleen een beheerder, met een reden.');
  await expect(bar).toContainText('Gevalideerd door Beheerder Test op');
  await shot(page, '34-admin-reopen-exported-warning');
  await warning.getByRole('button', { name: 'Toch heropenen' }).click();
  const reopenDialog = page.getByRole('dialog');
  await reopenDialog.getByRole('button', { name: 'Heropenen', exact: true }).click();
  await expect(reopenDialog.getByText('Geef een reden van 3 tot 500 tekens.')).toBeVisible();
  await reopenDialog.locator('#reopen-exported-reason').fill('Loonadministratie meldde een fout');
  await shot(page, '35-admin-reopen-exported-reason');
  await reopenDialog.getByRole('button', { name: 'Heropenen', exact: true }).click();
  await expect(bar).toContainText('Niet gevalideerd');
  await expect(warning).toHaveCount(0);
  // Validate again, so the later scenarios start from the same state.
  await bar.getByRole('button', { name: 'Periode valideren' }).click();
  await bar.getByRole('button', { name: 'Valideren', exact: true }).click();
  await expect(bar).toContainText('Gevalideerd door Beheerder Test op');

  // The history marks the export as replaced, with the time and the reason.
  await openExportForYesterday(page);
  const replaced = page.locator('table').last().locator('tbody tr').first();
  await expect(replaced.getByText('Vervangen', { exact: true })).toBeVisible();
  await expect(replaced).toContainText('Heropend door Beheerder Test op');
  await expect(replaced).toContainText('Loonadministratie meldde een fout');
  await shot(page, '36-admin-export-history-replaced');

  // A period that includes today exports the finished days only and says so.
  await page.goto('/beheer/uren');
  await page.getByRole('button', { name: 'Export', exact: true }).click();
  await page.getByRole('button', { name: 'Deze maand', exact: true }).click();
  await preview.click();
  await expect(page.getByText('Dagen vanaf vandaag worden niet meegenomen.')).toBeVisible();
});

test('7h. admin copies a profile, sees the errors of a wrong one and deactivates the copy', async () => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Export', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Exportprofielen' })).toBeVisible();
  await page.getByRole('button', { name: /^Kopie maken: / }).first().click();
  const toml = page.getByLabel('Instellingen van het profiel');
  const original = await toml.inputValue();
  expect(original).toContain('profile_version');
  await page.getByLabel('Naam', { exact: true }).fill('Kopie voor test');

  await toml.fill(original + '\nonbekende_instelling = 1\n');
  await page.getByRole('button', { name: 'Bewaren' }).click();
  const errors = page.getByRole('alert').filter({ hasText: 'Het profiel klopt nog niet' });
  await expect(errors.locator('li').first()).toContainText('De tekst van het profiel kan niet gelezen worden.');
  await shot(page, '27-admin-profile-errors');

  await toml.fill(original);
  await page.getByRole('button', { name: 'Bewaren' }).click();
  const copy = page.getByRole('listitem').filter({ hasText: 'Kopie voor test' });
  await expect(copy).toContainText('Eigen profiel');
  await copy.getByRole('button', { name: 'Uitschakelen' }).click();
  await copy.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(copy).toContainText('Uitgeschakeld');
});

test('7h2. admin starts a new profile from a file and deactivates it', async () => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Export', exact: true }).click();
  await page.getByRole('button', { name: 'Nieuw profiel', exact: true }).click();
  const toml = page.getByLabel('Instellingen van het profiel');
  await expect(toml).toHaveValue('');
  await page.getByRole('button', { name: 'Bewaren' }).click();
  await expect(page.getByText('Geef een naam van 1 tot 100 tekens.')).toBeVisible();

  const source = readFileSync(resolve(__dirname, '../../../config/export-profiles/generic-csv.toml'), 'utf8');
  const loaded = source.replace('name = "Generic CSV"', 'name = "Bestandsprofiel e2e"');
  await page.getByLabel('Bestand kiezen').setInputFiles({
    name: 'bestandsprofiel.toml',
    mimeType: 'text/plain',
    buffer: Buffer.from(loaded, 'utf8'),
  });
  await expect(page.getByText('Bestand geladen: bestandsprofiel.toml')).toBeVisible();
  await expect(toml).toHaveValue(loaded);
  await expect(page.getByLabel('Naam', { exact: true })).toHaveValue('Bestandsprofiel e2e');

  await page.getByRole('button', { name: 'Bewaren' }).click();
  const row = page.getByRole('listitem').filter({ hasText: 'Bestandsprofiel e2e' });
  await expect(row).toContainText('Eigen profiel');
  await row.getByRole('button', { name: 'Uitschakelen' }).click();
  await row.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(row).toContainText('Uitgeschakeld');
});

test('7i. admin makes an API key, sees it once, uses it and revokes it', async ({ request }) => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Integraties', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Integraties' })).toBeVisible();
  await expect(page.getByRole('link', { name: 'API-documentatie' })).toHaveAttribute('href', '/api/v1/docs');
  await expect(page.getByRole('link', { name: 'API-documentatie' })).toHaveAttribute('target', '_blank');

  await page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  const keyDialog = page.getByRole('dialog');
  await keyDialog.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(page.getByText('Geef een naam van 1 tot 100 tekens.')).toBeVisible();
  await page.getByLabel('Naam', { exact: true }).fill('Loonsync e2e');
  await keyDialog.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(page.getByText('Kies minstens één recht.')).toBeVisible();
  await page.getByRole('checkbox', { name: /Mensen lezen/ }).check();
  await keyDialog.getByRole('button', { name: 'Sleutel aanmaken' }).click();

  const secret = page.locator('#new-api-key');
  await expect(secret).toBeVisible();
  const key = await secret.inputValue();
  expect(key).toMatch(/^tr_live_/);
  await expect(page.getByText('Bewaar deze sleutel nu. Je ziet hem niet meer.')).toBeVisible();
  await shot(page, '28-admin-integrations-key');

  const row = page.locator('li.st-key').filter({ hasText: 'Loonsync e2e' });
  await expect(row).toContainText('Actief');
  await expect(row).toContainText('Mensen lezen');
  await expect(row).toContainText('Alle vestigingen');
  await expect(row).not.toContainText(key);

  const auth = { Authorization: `Bearer ${key}` };
  expect((await request.get(origin() + '/api/v1/people', { headers: auth })).status()).toBe(200);

  // Once confirmed, the secret is gone from the page.
  await page.getByRole('button', { name: 'Ik heb de sleutel bewaard' }).click();
  await expect(page.locator('#new-api-key')).toHaveCount(0);

  await row.getByRole('button', { name: 'Intrekken' }).click();
  await row.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(row).toContainText('Ingetrokken');
  expect((await request.get(origin() + '/api/v1/people', { headers: auth })).status()).toBe(401);
  await shot(page, '29-admin-integrations-list');

  // The interactive documentation loads from this origin (the CSP check of scenario 8 covers it).
  const external: string[] = [];
  const onRequest = (r: { url(): string }) => {
    const url = r.url();
    if (!url.startsWith(origin()) && !url.startsWith('data:') && !url.startsWith('blob:')) external.push(url);
  };
  page.on('request', onRequest);
  await page.goto('/api/v1/docs');
  await expect(page.locator('.scalar-app').first()).toBeVisible();
  await expect(page.getByText('Tijdsregistratie API').first()).toBeVisible();
  // None of Scalar's cloud features or tools, and nothing is fetched from another origin.
  for (const text of [/Ask AI/i, /Generate SDK/i, /Generate MCP/i, /Developer Tools/i, /Deploy API/i, /Open API Client/i]) {
    await expect(page.getByText(text)).toHaveCount(0);
  }
  page.off('request', onRequest);
  expect(external, 'requests to other origins').toEqual([]);
  await shot(page, '30-api-docs');
});

test('7j. admin sets "Geen start na" to a time that has passed: an employee with contract time who did not start gets "Geen start"', async ({
  browser,
}) => {
  const { page } = admin;
  const noor = await enrollEmployee(browser, 'Noor Test', undefined);
  early.push(noor);

  // Contract time on today's weekday: only then a missing start counts.
  await openPeople(page);
  await row(page, 'Noor Test').getByRole('button').click();
  const panel = page.getByRole('dialog');
  const weekday = await page.evaluate(() =>
    ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].indexOf(
      new Intl.DateTimeFormat('en-US', { timeZone: 'Europe/Brussels', weekday: 'short' }).format(new Date()),
    ),
  );
  await panel.locator(`#contract-day-${weekday}`).fill('7:36');
  await panel.getByRole('button', { name: 'Contract opslaan' }).click();
  await expect(panel.getByText('Opgeslagen')).toBeVisible();

  const openSignals = async () => {
    await page.goto('/beheer/instellingen');
    await page.getByRole('button', { name: 'Organisatie', exact: true }).click();
    return page.locator('section.st-signals');
  };
  let signals = await openSignals();
  try {
    await expect(signals.getByLabel('Geen start na', { exact: true })).toHaveValue('10:00');
    await signals.getByLabel('Niet gestopt na', { exact: true }).fill('abc');
    await signals.getByRole('button', { name: 'Bewaren' }).click();
    // The message sits next to the field it is about and names the format.
    await expect(signals.locator('#signal-stop-after-error')).toHaveText(
      'Gebruik uren en minuten, bijvoorbeeld 12:00. Minstens 1 minuut, hoogstens 24:00.',
    );
    // "00:00" has passed at any moment of the day.
    await signals.getByLabel('Geen start na', { exact: true }).fill('00:00');
    await signals.getByLabel('Niet gestopt na', { exact: true }).fill('12:00');
    await signals.getByRole('button', { name: 'Bewaren' }).click();
    await expect(signals.getByRole('status').filter({ hasText: 'Bewaard' })).toBeVisible();

    // The margin on the difference: 0 by default, 0 to 60 whole minutes.
    await expect(signals.getByLabel('Marge op het verschil (minuten)', { exact: true })).toHaveValue('0');
    await signals.getByLabel('Marge op het verschil (minuten)', { exact: true }).fill('61');
    await signals.getByRole('button', { name: 'Bewaren' }).click();
    await expect(signals.locator('#signal-margin-error')).toHaveText('Gebruik een geheel aantal minuten, van 0 tot 60.');
    await signals.getByLabel('Marge op het verschil (minuten)', { exact: true }).fill('5');
    await signals.getByRole('button', { name: 'Bewaren' }).click();
    await expect(signals.getByRole('status').filter({ hasText: 'Bewaard' })).toBeVisible();
    signals = await openSignals();
    await expect(signals.getByLabel('Marge op het verschil (minuten)', { exact: true })).toHaveValue('5');
    await shot(page, '31a-admin-settings-margin');

    await openToday(page);
    await expect(row(page, 'Noor Test').getByText('Geen start sinds 00:00')).toBeVisible();
    // The tab of "Vandaag" carries the number of signals, also for screen readers.
    await expect(page.getByRole('link', { name: /^Vandaag, \d+ signa(al|len)$/ })).toBeVisible();
    await shot(page, '31-admin-today-missing-start');
  } finally {
    // Back to the default, so nothing else is affected.
    signals = await openSignals();
    await signals.getByLabel('Geen start na', { exact: true }).fill('10:00');
    await signals.getByLabel('Marge op het verschil (minuten)', { exact: true }).fill('0');
    await signals.getByRole('button', { name: 'Bewaren' }).click();
    await expect(signals.getByRole('status').filter({ hasText: 'Bewaard' })).toBeVisible();
  }
});

/** Adds a manager of one school through the "Persoon toevoegen" form. */
async function addManager(page: Page, fullName: string, school: string) {
  await openPeople(page);
  await page.getByRole('button', { name: 'Persoon toevoegen' }).click();
  await page.getByLabel('Naam', { exact: true }).fill(fullName);
  await page.getByLabel('Vestiging', { exact: true }).selectOption({ label: school });
  await page.locator('label.st-seg', { hasText: 'Verantwoordelijke' }).click();
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
  await expect(row(page, fullName)).toContainText('Verantwoordelijke');
  // The new person's modal opens by itself: close it so the page behind it can be reached.
  await page.getByRole('dialog').getByRole('button', { name: 'Sluiten' }).click();
  await expect(page.getByRole('dialog')).toBeHidden();
}

test('7k. a manager can manage several schools and a school can have several managers', async () => {
  const { page } = admin;
  const first = 'Basisschool Voorbeeld';
  const second = 'Tweede School bis';
  const third = 'Derde School';
  await addManager(page, 'Mira Meester', first);
  await addManager(page, 'Marc Meester', first);

  // Mira also manages the second school: the school is added with her role, nothing is replaced.
  await row(page, 'Mira Meester').getByRole('button').click();
  const panel = page.getByRole('dialog');
  await expect(panel.getByRole('button', { name: first, exact: true })).toHaveAttribute('aria-pressed', 'true');
  await panel.getByRole('button', { name: second, exact: true }).click();
  await expect(panel.getByRole('button', { name: second, exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(panel.getByRole('button', { name: first, exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(panel.getByRole('button', { name: third, exact: true })).toHaveAttribute('aria-pressed', 'false');
  await expect(panel.getByRole('radio', { name: 'Verantwoordelijke' })).toBeChecked();
  await shot(page, '37-admin-manager-of-two-schools');

  // The filter on a school lists the managers of that school: both on the shared school, only Mira
  // on the second, nobody on the third.
  await openPeople(page);
  const filter = page.getByRole('group', { name: 'Filter op vestiging' });
  await filter.getByRole('button', { name: first, exact: true }).click();
  await expect(row(page, 'Mira Meester')).toBeVisible();
  await expect(row(page, 'Marc Meester')).toBeVisible();
  await shot(page, '38-admin-two-managers-of-one-school');
  await filter.getByRole('button', { name: second, exact: true }).click();
  await expect(row(page, 'Mira Meester')).toBeVisible();
  await expect(row(page, 'Marc Meester')).toHaveCount(0);
  await filter.getByRole('button', { name: third, exact: true }).click();
  await expect(row(page, 'Mira Meester')).toHaveCount(0);
  await expect(row(page, 'Marc Meester')).toHaveCount(0);

  // Taking the second school away leaves her the first, still as manager.
  await filter.getByRole('button', { name: 'Alle vestigingen', exact: true }).click();
  await row(page, 'Mira Meester').getByRole('button').click();
  await panel.getByRole('button', { name: second, exact: true }).click();
  // Removing a link asks first.
  await panel
    .getByRole('group')
    .filter({ hasText: `Koppeling met ${second} verwijderen?` })
    .getByRole('button', { name: 'Ja', exact: true })
    .click();
  await expect(panel.getByRole('button', { name: second, exact: true })).toHaveAttribute('aria-pressed', 'false');
  await expect(panel.getByRole('button', { name: first, exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(row(page, 'Mira Meester')).toContainText('Verantwoordelijke');
  await panel.getByRole('button', { name: 'Sluiten' }).click();
  await filter.getByRole('button', { name: second, exact: true }).click();
  await expect(row(page, 'Mira Meester')).toHaveCount(0);
});

test('7l. an early stop with contract time: the employee may say why, the manager sees the chip and the reason', async ({
  browser,
}) => {
  const { page } = admin;
  const lotte = await enrollEmployee(browser, 'Lotte Test', AT_SCHOOL);
  early.push(lotte);

  // Contract time on today's weekday, so that stopping right after the start is far too early.
  await openPeople(page);
  await row(page, 'Lotte Test').getByRole('button').click();
  const panel = page.getByRole('dialog');
  const weekday = await page.evaluate(() =>
    ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].indexOf(
      new Intl.DateTimeFormat('en-US', { timeZone: 'Europe/Brussels', weekday: 'short' }).format(new Date()),
    ),
  );
  await panel.locator(`#contract-day-${weekday}`).fill('7:36');
  await panel.getByRole('button', { name: 'Contract opslaan' }).click();
  await expect(panel.getByText('Opgeslagen')).toBeVisible();

  await lotte.page.getByRole('button', { name: 'Start je dag' }).click();
  await expect(lotte.page.getByText(/Gestart om \d{2}:\d{2}/)).toBeVisible();
  const before = await countEvents();
  await lotte.page.getByRole('button', { name: 'Stop je dag' }).click();
  // The stop is recorded first; then the screen asks for an optional reason.
  await expect(
    lotte.page.getByRole('heading', { name: /^Je stopt 7 u 3\d vroeger dan je contract$/ }),
  ).toBeVisible();
  expect(await countEvents()).toBe(before + 1);
  await expect(lotte.page.getByText('Je verantwoordelijke ziet dit.', { exact: true })).toBeVisible();
  await expect(lotte.page.getByLabel('Waarom? Dat hoeft niet.')).toHaveAttribute(
    'placeholder',
    'Bv. dokter, oudercontact',
  );
  await shot(lotte.page, '39-employee-early-stop');
  await lotte.page.getByLabel('Waarom? Dat hoeft niet.').fill('Dokter');
  await lotte.page.getByRole('button', { name: 'Reden bewaren' }).click();
  await expect(lotte.page.getByText('Je reden is bewaard.')).toBeVisible();
  await lotte.page.getByRole('button', { name: 'OK', exact: true }).click();
  await expect(lotte.page.getByRole('heading', { name: /Gestopt om \d{2}:\d{2}/ })).toBeVisible();
  expect(cspViolations(lotte)).toEqual([]);

  // The manager is told in the app: "Vandaag" and the day in "Uren".
  await openToday(page);
  const today = row(page, 'Lotte Test');
  await expect(today.getByText(/^7 u 3\d vroeger gestopt$/)).toBeVisible();
  await expect(today.getByText('Dokter')).toBeVisible();
  await shot(page, '40-admin-today-early-stop');

  await page.goto('/beheer/uren');
  await page
    .locator('section.st-hours-person')
    .filter({ hasText: 'Lotte Test' })
    .locator('button.st-link')
    .click();
  const day = page.getByRole('dialog');
  await expect(day.getByText(/^7 u 3\d vroeger gestopt$/)).toBeVisible();
  await expect(day.getByText('Dokter').first()).toBeVisible();
  await shot(page, '41-admin-hours-early-stop');
  await day.getByRole('button', { name: 'Sluiten' }).click();
});

test('7m. admin adds a day off for a school: no early stop and no contract for the people there, the day says so', async () => {
  const { page } = admin;
  const openDaysOff = async () => {
    await page.goto('/beheer/instellingen');
    await page.getByRole('button', { name: 'Vrije dagen', exact: true }).click();
    await expect(page.getByRole('heading', { name: 'Vrije dagen', exact: true })).toBeVisible();
  };
  const today = await page.evaluate(() =>
    new Intl.DateTimeFormat('en-CA', { timeZone: 'Europe/Brussels' }).format(new Date()),
  );
  const item = page.getByRole('listitem').filter({ hasText: 'Studiedag' });

  await openDaysOff();
  await page.getByRole('button', { name: 'Vrije dag toevoegen' }).click();
  // Nothing typed yet: the form says what is missing.
  await page.getByRole('button', { name: 'Opslaan', exact: true }).click();
  await expect(page.getByText('Kies een geldige datum.', { exact: false })).toBeVisible();
  await page.getByLabel('Van', { exact: true }).fill(today);
  await page.getByLabel('Omschrijving', { exact: true }).fill('Studiedag');
  await expect(page.getByLabel('Omschrijving', { exact: true })).toHaveAttribute('placeholder', 'Bv. kerstvakantie');
  await page.getByLabel('Geldt voor', { exact: true }).selectOption({ label: 'Basisschool Voorbeeld' });
  await page.getByRole('button', { name: 'Opslaan', exact: true }).click();
  await expect(item).toContainText('Basisschool Voorbeeld');
  await shot(page, '42-admin-days-off');

  try {
    // The early stop of Lotte (7l) does not count any more.
    await openToday(page);
    await expect(row(page, 'Lotte Test').getByText(/vroeger gestopt$/)).toHaveCount(0);

    // Her day in Uren is a day off: her hours stay, the contract does not count.
    await page.goto('/beheer/uren');
    const lotte = page.locator('section.st-hours-person').filter({ hasText: 'Lotte Test' });
    await expect(lotte.getByText('Vrije dag', { exact: true })).toBeVisible();
    await shot(page, '43-admin-hours-day-off');
  } finally {
    // Remove it again, so the other scenarios keep their signals.
    await openDaysOff();
    await item.getByRole('button', { name: 'Verwijderen' }).click();
    await item.getByRole('button', { name: 'Ja', exact: true }).click();
    await expect(item).toHaveCount(0);
  }
});

test('7n. admin follows up the last closed period and sets how often it closes', async () => {
  const { page } = admin;
  const openFollowUp = async () => {
    await page.goto('/beheer/uren');
    await page.getByRole('button', { name: 'Opvolging', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Vorige periode' })).toBeVisible();
  };

  // The week is the default; the last period is closed, so there is no next one.
  await openFollowUp();
  await expect(page.getByRole('heading', { level: 2, name: /^Week van (ma|di|wo|do|vr|za|zo) \d+ \w+ tot / })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Volgende periode' })).toBeDisabled();
  await shot(page, '44-admin-follow-up');
  // One period back: the next one is allowed again.
  await page.getByRole('button', { name: 'Vorige periode' }).click();
  await expect(page.getByRole('button', { name: 'Volgende periode' })).toBeEnabled();

  const openSignals = async () => {
    await page.goto('/beheer/instellingen');
    await page.getByRole('button', { name: 'Organisatie', exact: true }).click();
    return page.locator('section.st-signals');
  };
  let signals = await openSignals();
  try {
    await expect(signals.getByLabel('Opvolging', { exact: true })).toHaveValue('week');
    await signals.getByLabel('Opvolging', { exact: true }).selectOption({ label: 'Elke maand' });
    await signals.getByRole('button', { name: 'Bewaren' }).click();
    await expect(signals.getByRole('status').filter({ hasText: 'Bewaard' })).toBeVisible();
    signals = await openSignals();
    await expect(signals.getByLabel('Opvolging', { exact: true })).toHaveValue('month');
    await shot(page, '45-admin-settings-follow-up');

    await openFollowUp();
    await expect(page.getByRole('heading', { level: 2, name: /^Maand [a-z]+$/ })).toBeVisible();
  } finally {
    // Back to weekly, so the other scenarios keep their setup.
    signals = await openSignals();
    await signals.getByLabel('Opvolging', { exact: true }).selectOption({ label: 'Elke week' });
    await signals.getByRole('button', { name: 'Bewaren' }).click();
    await expect(signals.getByRole('status').filter({ hasText: 'Bewaard' })).toBeVisible();
  }
});

test('7o. employee switches on notifications: the card is offered and reports what the browser allows', async ({
  browser,
}) => {
  const ilse = await enrollEmployee(browser, 'Ilse Test', AT_SCHOOL);
  early.push(ilse);
  const { page, context } = ilse;
  const heading = page.getByRole('heading', { name: 'Meldingen', exact: true });
  const enable = page.getByRole('button', { name: 'Meldingen aanzetten' });
  const intro = page.getByText('Krijg een melding als je vergeet te stoppen.');
  const blocked = page.getByText(/^Je browser blokkeert meldingen\./);
  await expect(heading).toBeVisible();
  // Headless Chromium reports notifications as denied from the start; a browser that still has to
  // ask offers the button, and asking without the permission ends in the blocked text too.
  await expect(intro.or(blocked)).toBeVisible();
  if (await intro.isVisible()) {
    await enable.click();
    await expect(blocked.or(page.locator('button:enabled', { hasText: 'Meldingen aanzetten' }))).toBeVisible();
  }

  // With the permission, subscribing needs a real push service. Headless Chromium has none in CI, so
  // both outcomes are accepted: "Meldingen staan aan", or the clear error. Delivery is never tested.
  await context.grantPermissions(['notifications'], { origin: origin() });
  await page.reload();
  await expect(heading).toBeVisible();
  await expect(intro).toBeVisible();
  await enable.click();
  const on = page.getByText('Meldingen staan aan');
  const failed = page.getByText('Meldingen aanzetten is niet gelukt. Probeer het opnieuw.');
  await expect(on.or(failed)).toBeVisible({ timeout: 20_000 });
  await shot(page, '46-employee-notifications');
  if (await on.isVisible()) {
    await page.getByRole('button', { name: 'Uitzetten' }).click();
    await expect(enable).toBeVisible();
  }
  test.info().annotations.push({
    type: 'push',
    description: (await failed.isVisible()) ? 'subscribe not possible in this browser' : 'subscribed and unsubscribed',
  });
  expect(cspViolations(ilse)).toEqual([]);
});

test('7p. staff see the notifications card in Mijn toestellen, but an admin without notices does not', async ({
  browser,
}) => {
  // The admin of these scenarios is also manager of a school, so the card offers the notices for
  // managers. (An admin without a manager or HR role gets no card: covered by the server test of
  // the notice audience.)
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Mijn toestellen', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Mijn toestellen' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Meldingen', exact: true })).toBeVisible();

  // A manager links a phone and sees the card with the text for managers.
  await addManager(page, 'Nina Notitie', 'Basisschool Voorbeeld');
  await row(page, 'Nina Notitie').getByRole('button').click();
  await page.getByRole('button', { name: 'Toestel koppelen' }).click();
  const qr = page.getByRole('img', { name: 'QR-code om het toestel te koppelen' });
  const confirm = page.getByRole('button', { name: 'Bevestigen', exact: true });
  await expect(qr.or(confirm)).toBeVisible();
  if (await confirm.isVisible()) await confirm.click();
  await expect(qr).toBeVisible();
  const link = await readQrLink(qr);
  const manager = await newDevice(browser);
  early.push(manager);
  await manager.page.goto(link);
  await expect(manager.page.getByRole('heading', { name: 'Welkom Nina' })).toBeVisible({
    timeout: EMPLOYEE_PAGE_TIMEOUT,
  });
  await manager.page.getByRole('button', { name: 'Verder' }).click();
  await manager.page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(manager.page).toHaveURL(/\/beheer/, { timeout: EMPLOYEE_PAGE_TIMEOUT });
  await expect(page.getByText('Gekoppeld').first()).toBeVisible({ timeout: 15_000 });
  await page.getByRole('button', { name: 'Klaar' }).click();

  const mp = manager.page;
  await mp.goto('/beheer/instellingen');
  await mp.getByRole('button', { name: 'Mijn toestellen', exact: true }).click();
  await expect(mp.getByRole('heading', { name: 'Meldingen', exact: true })).toBeVisible();
  const intro = mp.getByText(
    'Krijg een melding als iemand van je vestiging vroeger of later stopt of vergeet te stoppen, en wanneer een opvolgingsperiode afloopt.',
  );
  const blocked = mp.getByText(/^Je browser blokkeert meldingen\./);
  // Headless Chromium reports notifications as denied; a browser that can still ask offers the button.
  await expect(intro.or(blocked)).toBeVisible();
  await shot(mp, '47-manager-notifications');
  // The link in a follow-up notice opens the tab straight away.
  await mp.goto('/beheer/uren?tab=opvolging');
  await expect(mp.getByRole('button', { name: 'Vorige periode' })).toBeVisible();
});

test('7q. admin looks along as an employee: banner, no clocking, every change refused, then stops', async () => {
  const { page } = admin;
  const events = await countEvents();
  await openPeople(page);
  await row(page, 'Ilse Test').getByRole('button').click();
  await page.getByRole('button', { name: 'Meekijken als Ilse' }).click();
  await page.getByLabel('Waarom kijk je mee?').fill('Hulp bij het aanmelden van haar toestel');
  await page.getByRole('button', { name: 'Starten', exact: true }).click();

  // Step-up: a passkey check, unless an earlier one is still fresh; the start goes on by itself.
  const banner = page.getByText(/^Beheerder kijkt mee als Ilse Test · loopt af om \d\d:\d\d$/);
  const confirm = page.getByRole('button', { name: 'Bevestigen', exact: true });
  await expect(banner.or(confirm)).toBeVisible({ timeout: EMPLOYEE_PAGE_TIMEOUT });
  if (await confirm.isVisible()) await confirm.click();

  // The employee home as Ilse sees it, with a banner and a clock button that cannot be used.
  await expect(banner).toBeVisible({ timeout: EMPLOYEE_PAGE_TIMEOUT });
  await expect(page.getByRole('button', { name: 'Start je dag' })).toBeDisabled();
  await expect(page.getByText('Meekijken: je kan niet starten of stoppen.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Stoppen met meekijken' })).toBeVisible();
  await shot(page, '48-admin-impersonating-employee');

  // The server refuses every change while looking along, whatever the screen shows.
  const refused = await page.evaluate(async () => {
    const res = await fetch('/api/clock', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ kind: 'start', fix: null, client_ts: null }),
    });
    return { status: res.status, body: await res.text() };
  });
  expect(refused.status).toBe(403);
  expect(refused.body).toContain('view-only');
  expect(await countEvents()).toBe(events);

  // Stopping brings the admin back to Mensen with Ilse's panel open.
  await page.getByRole('button', { name: 'Stoppen met meekijken' }).click();
  await expect(page).toHaveURL(/\/beheer\/mensen/);
  await expect(page.getByRole('heading', { name: 'Ilse Test' })).toBeVisible();
  await expect(page.getByText(/kijkt mee als/)).toHaveCount(0);

  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    const res = await db.query(
      `SELECT end_reason, encode(reason_enc, 'escape') NOT LIKE '%Hulp%' AS encrypted,
              (SELECT count(*) >= 1 FROM audit_log WHERE action = 'impersonation.refused') AS refused
       FROM impersonation`,
    );
    expect(res.rows).toEqual([{ end_reason: 'ended', encrypted: true, refused: true }]);
  } finally {
    await db.end();
  }
});

test('7r. admin groups two schools: the group lists them, cannot be deleted while filled, and filters Uren', async () => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Vestigingen', exact: true }).click();
  await page.getByRole('button', { name: 'Nieuwe groep' }).click();
  await page.getByLabel('Naam', { exact: true }).fill('Scholengroep Noord');
  await page.getByLabel('Kostenplaats (optioneel)').fill('SG-1');
  await page.getByRole('button', { name: 'Opslaan' }).click();
  const group = page.locator('li.st-row').filter({ hasText: 'Scholengroep Noord' });
  await expect(group).toContainText('Nog geen vestigingen');

  // A school gets its group in its own editor.
  for (const school of ['Basisschool Voorbeeld', 'Tweede School bis']) {
    await page.getByRole('button', { name: `Bewerken: ${school}` }).click();
    await page.getByLabel('Groep', { exact: true }).selectOption({ label: 'Scholengroep Noord' });
    await page.getByRole('button', { name: 'Opslaan' }).click();
    await expect(page.getByRole('status').filter({ hasText: 'Opgeslagen' })).toBeVisible();
  }
  await expect(group).toContainText('Basisschool Voorbeeld, Tweede School bis');

  // A group with schools is not deleted.
  await group.getByRole('button', { name: 'Verwijderen' }).click();
  await expect(page.getByText('Maak de groep eerst leeg.')).toBeVisible();
  await shot(page, '49-site-groups');

  // Uren can be filtered by the group.
  await page.goto('/beheer/uren');
  const chip = page.getByRole('button', { name: 'Groep: Scholengroep Noord', exact: true });
  await chip.click();
  await expect(chip).toHaveAttribute('aria-pressed', 'true');
  await expect(
    page.locator('section.st-hours-person').filter({ hasText: 'Fatima Test' }),
  ).toBeVisible();

  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    const res = await db.query(
      `SELECT action FROM audit_log WHERE action LIKE 'site_group.%' OR action = 'site.group_changed'
       ORDER BY at, id`,
    );
    expect(res.rows.map((r) => r.action)).toEqual([
      'site_group.created',
      'site.group_changed',
      'site.group_changed',
    ]);
  } finally {
    await db.end();
  }
});

test('7s. admin sets up the e-mail channel: the password is stored encrypted and never shown again', async () => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'E-mail', exact: true }).click();
  const card = page.locator('section.st-email');
  await expect(card.getByRole('heading', { name: 'Meldingen per e-mail' })).toBeVisible();
  await expect(card.getByLabel('Meldingen ook per e-mail versturen')).not.toBeChecked();

  // A wrong server name is reported next to the field, nothing is saved.
  await card.getByLabel('SMTP-server').fill('niet geldig');
  await card.getByRole('button', { name: 'Bewaren' }).click();
  await expect(card.getByText('Geef een geldige servernaam')).toBeVisible();

  // Filled in but left off: nothing is sent and no test mail is made here (there is no SMTP in CI).
  await card.getByLabel('SMTP-server').fill('smtp.example.org');
  await card.getByLabel('Gebruikersnaam (optioneel)').fill('smtp-gebruiker');
  await card.getByLabel('Wachtwoord', { exact: true }).fill('geheim-wachtwoord-123');
  await card.getByLabel('Afzenderadres').fill('tijd@example.org');
  await card.getByRole('button', { name: 'Bewaren' }).click();
  await expect(card.getByRole('status').filter({ hasText: 'Bewaard' })).toBeVisible();
  await expect(card.getByText('Wachtwoord ingesteld')).toBeVisible();
  await expect(card.getByLabel('Wachtwoord', { exact: true })).toHaveCount(0);
  await shot(page, '51-email-settings');

  // After a reload the password is not in the page either, only the fact that one is set.
  await page.reload();
  await page.getByRole('button', { name: 'E-mail', exact: true }).click();
  await expect(page.locator('section.st-email').getByText('Wachtwoord ingesteld')).toBeVisible();
  expect(await page.content()).not.toContain('geheim-wachtwoord-123');

  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    const res = await db.query(
      `SELECT smtp_enabled, smtp_host,
              smtp_password_enc IS NOT NULL AS has_password,
              encode(smtp_password_enc, 'escape') NOT LIKE '%geheim%' AS encrypted,
              encode(smtp_username_enc, 'escape') NOT LIKE '%smtp-gebruiker%' AS user_encrypted
       FROM organisation_settings`,
    );
    expect(res.rows).toEqual([
      {
        smtp_enabled: false,
        smtp_host: 'smtp.example.org',
        has_password: true,
        encrypted: true,
        user_encrypted: true,
      },
    ]);
  } finally {
    await db.end();
  }
});

test('7t. a new e-mail address is pending until its code is confirmed', async () => {
  // There is no SMTP server in CI: the channel is switched on in the database, the code mail
  // cannot be sent ("could not send") and the address must still wait for its code.
  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    await db.query('UPDATE organisation_settings SET smtp_enabled = true');
    const { page } = admin;
    await page.goto('/beheer/instellingen');
    await page.getByRole('button', { name: 'Mijn toestellen' }).click();
    const card = page.locator('#email-address');
    await expect(card.locator('#email-address-state')).toHaveText('Niet ingesteld');
    await card.getByLabel('E-mailadres').fill('admin@example.org');
    await card.getByRole('button', { name: 'Bewaren' }).click();
    await expect(card.getByText('De code kon niet verstuurd worden')).toBeVisible();
    await expect(card.locator('#email-address-state')).toHaveText(
      'Wacht op bevestiging: vul de code in',
    );
    await card.getByLabel('Code uit de e-mail').fill('000000');
    await card.getByRole('button', { name: 'Bevestigen' }).click();
    await expect(card.getByText('Deze code klopt niet.')).toBeVisible();
    const res = await db.query(
      `SELECT email_enc IS NULL AS no_confirmed, email_pending_enc IS NOT NULL AS pending,
              email_verified_at IS NULL AS unverified
       FROM person WHERE email_pending_enc IS NOT NULL`,
    );
    expect(res.rows).toEqual([{ no_confirmed: true, pending: true, unverified: true }]);
  } finally {
    await db.query('UPDATE organisation_settings SET smtp_enabled = false');
    await db.end();
  }
});

test('7u. admin removes a person added by mistake; one with registrations is kept', async () => {
  const { page } = admin;
  await openPeople(page);
  await page.getByRole('button', { name: 'Persoon toevoegen' }).click();
  await page.getByLabel('Naam', { exact: true }).fill('Fout Toegevoegd');
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
  await expect(row(page, 'Fout Toegevoegd')).toBeVisible();
  const panel = page.getByRole('dialog');
  await expect(panel.getByRole('heading', { name: 'Fout Toegevoegd' })).toBeVisible();

  // Removing a school link is asked first, naming the school; focus lands on "Nee". An employee
  // keeps at least one school, so a second one is linked first.
  const school = panel.getByRole('button', { name: 'Basisschool Voorbeeld', exact: true });
  const other = panel.getByRole('button', { name: 'Derde School', exact: true });
  await expect(school).toHaveAttribute('aria-pressed', 'true');
  await other.click();
  await expect(other).toHaveAttribute('aria-pressed', 'true');
  await school.click();
  const unlink = panel.getByRole('group').filter({ hasText: 'Koppeling met Basisschool Voorbeeld verwijderen?' });
  await expect(unlink).toContainText('Registraties blijven bewaard.');
  await expect(unlink.getByRole('button', { name: 'Nee', exact: true })).toBeFocused();
  await unlink.getByRole('button', { name: 'Nee', exact: true }).click();
  await expect(school).toHaveAttribute('aria-pressed', 'true');
  await school.click();
  await unlink.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(school).toHaveAttribute('aria-pressed', 'false');

  // Asked first, with what it means; "Nee" keeps the person.
  await panel.getByRole('button', { name: 'Verwijderen', exact: true }).click();
  await expect(panel).toContainText('voorgoed verwijderd');
  await shot(page, '52-admin-delete-person-confirm');
  await panel.getByRole('button', { name: 'Nee', exact: true }).click();
  await expect(row(page, 'Fout Toegevoegd')).toBeVisible();
  await panel.getByRole('button', { name: 'Verwijderen', exact: true }).click();
  await panel.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(row(page, 'Fout Toegevoegd')).toHaveCount(0);
  await expect(panel).toHaveCount(0);

  // Fatima has registrations: the removal is refused and she stays.
  await row(page, 'Fatima Test').getByRole('button').click();
  await panel.getByRole('button', { name: 'Verwijderen', exact: true }).click();
  await panel.getByRole('button', { name: 'Ja', exact: true }).click();
  // Fatima has a device: a passkey check first, unless an earlier one is still fresh.
  const refused = page.getByRole('alert').filter({ hasText: 'heeft al historiek in de app' });
  const confirm = page.getByRole('button', { name: 'Bevestigen', exact: true });
  await expect(refused.or(confirm)).toBeVisible();
  if (await confirm.isVisible()) await confirm.click();
  await expect(refused).toBeVisible();
  await expect(row(page, 'Fatima Test')).toBeVisible();
});

test('7v. unsaved input asks before it is lost: closing the modal, Escape, then the browser itself', async () => {
  const { page } = admin;
  await openPeople(page);
  await row(page, 'Fatima Test').getByRole('button').click();
  const panel = page.getByRole('dialog');
  const week = panel.locator('#contract-day-2');
  await expect(panel.getByRole('heading', { name: 'Contract' })).toBeVisible();
  const saved = await week.inputValue();
  const question = panel.getByText('Wijzigingen weggooien?');
  const keep = panel.getByRole('button', { name: 'Verder bewerken', exact: true });

  // Nothing typed yet: the modal closes without a question, and focus returns to the row.
  await panel.getByRole('button', { name: 'Sluiten' }).click();
  await expect(panel).toHaveCount(0);
  await expect(row(page, 'Fatima Test').getByRole('button')).toBeFocused();
  await row(page, 'Fatima Test').getByRole('button').click();

  // Typing in the contract and closing asks first, in the footer of the modal itself.
  await week.fill('1:23');
  await panel.getByRole('button', { name: 'Sluiten' }).click();
  await expect(question).toBeVisible();
  await shot(page, '53-admin-unsaved-changes');
  await keep.click();
  await expect(question).toHaveCount(0);
  await expect(week).toHaveValue('1:23');

  // Escape and a press on the backdrop ask too.
  await page.keyboard.press('Escape');
  await expect(question).toBeVisible();
  await keep.click();
  await page.mouse.click(5, 5);
  await expect(question).toBeVisible();
  await keep.click();
  await expect(week).toHaveValue('1:23');

  // The browser asks before the page goes away; staying keeps the input. (Playwright's
  // documented way: close with runBeforeUnload, then dismiss the prompt.)
  const native = page.waitForEvent('dialog');
  await page.close({ runBeforeUnload: true });
  const prompt = await native;
  expect(prompt.type()).toBe('beforeunload');
  await prompt.dismiss();
  await expect(week).toHaveValue('1:23');

  // "Weggooien" closes the modal; what was typed is gone when it opens again.
  await page.keyboard.press('Escape');
  await panel.getByRole('button', { name: 'Weggooien', exact: true }).click();
  await expect(panel).toHaveCount(0);
  await row(page, 'Fatima Test').getByRole('button').click();
  await expect(week).toHaveValue(saved);
});

test('7v2. a typed settings form asks before its modal closes', async () => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Sturingsgroepen', exact: true }).click();
  await page.getByRole('button', { name: 'Nieuwe sturingsgroep' }).click();
  const dialog = page.getByRole('dialog');
  const name = dialog.getByLabel('Naam', { exact: true });
  const question = dialog.getByText('Wijzigingen weggooien?');

  // Nothing typed yet: "Annuleren" closes it without a question.
  await dialog.getByRole('button', { name: 'Annuleren' }).click();
  await expect(dialog).toHaveCount(0);
  await page.getByRole('button', { name: 'Nieuwe sturingsgroep' }).click();

  // Typed: closing asks first; "Verder bewerken" keeps the text.
  await name.fill('Nog niet bewaard');
  await dialog.getByRole('button', { name: 'Annuleren' }).click();
  await expect(question).toBeVisible();
  await dialog.getByRole('button', { name: 'Verder bewerken', exact: true }).click();
  await expect(question).toHaveCount(0);
  await expect(name).toHaveValue('Nog niet bewaard');

  // Discarding closes the modal.
  await dialog.getByRole('button', { name: 'Annuleren' }).click();
  await dialog.getByRole('button', { name: 'Weggooien', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Sturingsgroepen', exact: true })).toBeVisible();
});

test('7v3. a newer server version shows one toast with Herladen, and Instellingen > Over shows the version', async ({
  browser,
}) => {
  const { page } = admin;
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Over', exact: true }).click();
  await expect(page.getByText('Versie', { exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Wijzigingen (changelog)' })).toHaveAttribute('href', /CHANGELOG\.md$/);
  await expect(page.getByRole('link', { name: 'Broncode' })).toHaveAttribute('href', /^https:\/\//);

  // Playwright cannot mock a request of a page that a service worker controls (the request hangs,
  // even with route.continue), so the "newer server" is watched from a context without service
  // worker, signed in with the admin's session. The service worker never handles /api/ anyway.
  const context = await browser.newContext({
    baseURL: origin(),
    locale: 'nl-BE',
    timezoneId: 'Europe/Brussels',
    serviceWorkers: 'block',
    storageState: await page.context().storageState(),
  });
  try {
    const watcher = await context.newPage();
    await watcher.goto('/beheer/instellingen');
    await expect(watcher.getByRole('heading', { name: 'Instellingen', exact: true })).toBeVisible();
    const toast = watcher.getByRole('status').filter({ hasText: 'Er is een nieuwe versie.' });
    await expect(toast).toHaveCount(0);

    // The server answers with another version: coming back to the app shows the toast, once.
    await watcher.route('**/api/version', (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: '"99.0.0"' }),
    );
    await watcher.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await expect(toast).toHaveCount(1);
    await watcher.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await expect(toast).toHaveCount(1);
    await expect(toast.getByRole('button', { name: 'Herladen', exact: true })).toBeVisible();

    // Herladen reloads the page; with the real version again there is no toast.
    await watcher.unroute('**/api/version');
    await toast.getByRole('button', { name: 'Herladen', exact: true }).click();
    await expect(watcher.getByRole('heading', { name: 'Instellingen', exact: true })).toBeVisible();
    await expect(toast).toHaveCount(0);
  } finally {
    await context.close();
  }
});

test('7w. admin sets up steering groups and links Fatima: a confirmation each time, the API shows the codes', async ({
  request,
}) => {
  const { page } = admin;
  const north = '1234 · Basisschool Noord';
  const south = '5678 · Basisschool Zuid';
  const second = 'Tweede School bis';

  // The groups: a code with a space is refused, a taken code is refused, then two are made.
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Sturingsgroepen', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Sturingsgroepen', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Nieuwe sturingsgroep' }).click();
  await page.getByLabel('Code', { exact: true }).fill('12 a');
  await page.getByLabel('Naam', { exact: true }).fill('Basisschool Noord');
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.getByText('Begin met een letter of cijfer; daarna letters, cijfers of streepjes, samen hoogstens 20.')).toBeVisible();
  await page.getByLabel('Code', { exact: true }).fill('1234');
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.locator('li.st-row').filter({ hasText: 'Basisschool Noord' })).toBeVisible();
  await page.getByRole('button', { name: 'Nieuwe sturingsgroep' }).click();
  await page.getByLabel('Code', { exact: true }).fill('1234');
  await page.getByLabel('Naam', { exact: true }).fill('Iets anders');
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.getByText('Deze code bestaat al.')).toBeVisible();
  await page.getByLabel('Code', { exact: true }).fill('5678');
  await page.getByLabel('Naam', { exact: true }).fill('Basisschool Zuid');
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.locator('li.st-row').filter({ hasText: 'Basisschool Zuid' })).toBeVisible();
  await shot(page, '56-admin-steering-groups');

  // Fatima works at two schools.
  await openPeople(page);
  await row(page, 'Fatima Test').getByRole('button').click();
  const panel = page.getByRole('dialog');
  await expect(panel.getByRole('heading', { name: 'Sturingsgroepen', exact: true })).toBeVisible();
  const secondSchool = panel.getByRole('button', { name: second, exact: true });
  // Start from a known state: Fatima works at the second school (linked here when she did not),
  // and the block lists that school as soon as the link exists.
  await expect(secondSchool).toHaveAttribute('aria-pressed', /^(true|false)$/);
  const addedSecond = (await secondSchool.getAttribute('aria-pressed')) === 'false';
  if (addedSecond) {
    await secondSchool.click();
  }
  await expect(secondSchool).toHaveAttribute('aria-pressed', 'true');
  const standard = panel.getByLabel('Standaard', { exact: true });
  const atSecond = panel.getByLabel(second, { exact: true });
  await expect(atSecond).toBeVisible();
  const chosen = (select: typeof standard) => select.locator('option:checked');
  const yes = panel.getByRole('button', { name: 'Ja', exact: true });

  // The default: asked first, then saved.
  await standard.selectOption({ label: north });
  await expect(panel.getByText(`naar ${north}, in plaats van geen sturingsgroep?`)).toBeVisible();
  await yes.click();
  await expect(chosen(standard)).toHaveText(north);

  // A different group for the second school; the question names the school.
  await atSecond.selectOption({ label: south });
  await expect(panel.getByText(`Uren op ${second} vanaf`)).toBeVisible();
  await expect(panel.getByText(`naar ${south}, in plaats van ${north}?`)).toBeVisible();
  await yes.click();
  await expect(chosen(atSecond)).toHaveText(south);
  await shot(page, '57-admin-person-steering-groups');

  // Taking it away asks first; "Nee" keeps it, "Ja" goes back to the default.
  await atSecond.selectOption({ label: `Zoals standaard (${north})` });
  await expect(panel.getByText(`Sturingsgroep 5678 weghalen bij ${second}?`)).toBeVisible();
  await panel.getByRole('button', { name: 'Nee', exact: true }).click();
  await expect(chosen(atSecond)).toHaveText(south);
  await atSecond.selectOption({ label: `Zoals standaard (${north})` });
  await yes.click();
  await expect(chosen(atSecond)).toHaveText(`Zoals standaard (${north})`);
  await atSecond.selectOption({ label: south });
  await yes.click();
  await expect(chosen(atSecond)).toHaveText(south);

  // The API shows the codes of today.
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Integraties', exact: true }).click();
  await page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await page.getByLabel('Naam', { exact: true }).fill('Sturing e2e');
  await page.getByRole('checkbox', { name: /Mensen lezen/ }).check();
  await page.getByRole('dialog').getByRole('button', { name: 'Sleutel aanmaken' }).click();
  const key = await page.locator('#new-api-key').inputValue();
  const auth = { Authorization: `Bearer ${key}` };
  const people = await (await request.get(origin() + '/api/v1/people', { headers: auth })).json();
  const fatimaDto = people.find((p: { name: string }) => p.name === 'Fatima Test');
  expect(fatimaDto.steering_groups.default).toBe('1234');
  expect(fatimaDto.steering_groups.sites.map((s: { code: string }) => s.code).sort()).toEqual(['1234', '5678']);
  const groups = await (await request.get(origin() + '/api/v1/steering-groups', { headers: auth })).json();
  expect(groups.map((g: { code: string }) => g.code)).toEqual(['1234', '5678']);
  await page.getByRole('button', { name: 'Ik heb de sleutel bewaard' }).click();
  const keyRow = page.locator('li.st-key').filter({ hasText: 'Sturing e2e' });
  await keyRow.getByRole('button', { name: 'Intrekken' }).click();
  await keyRow.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(keyRow).toContainText('Ingetrokken');

  // Leave Fatima at the schools she had.
  if (addedSecond) {
    await openPeople(page);
    await row(page, 'Fatima Test').getByRole('button').click();
    await panel.getByRole('button', { name: second, exact: true }).click();
    await panel
      .getByRole('group')
      .filter({ hasText: `Koppeling met ${second} verwijderen?` })
      .getByRole('button', { name: 'Ja', exact: true })
      .click();
    await expect(panel.getByRole('button', { name: second, exact: true })).toHaveAttribute('aria-pressed', 'false');
  }

  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    const res = await db.query(
      `SELECT action FROM audit_log
       WHERE action LIKE 'steering_group.%' OR action = 'person.steering_group_changed'
       ORDER BY at, id`,
    );
    expect(res.rows.map((r) => r.action)).toEqual([
      'steering_group.created',
      'steering_group.created',
      'person.steering_group_changed',
      'person.steering_group_changed',
      'person.steering_group_changed',
      'person.steering_group_changed',
    ]);
  } finally {
    await db.end();
  }
});

test('7x. admin exports per steering group: days without a link block, the chosen group previews and is recorded', async () => {
  const { page } = admin;
  const preview = page.getByRole('button', { name: 'Voorbeeld', exact: true });
  const download = page.getByRole('button', { name: 'Downloaden', exact: true });
  const problems = page.getByRole('alert').filter({ hasText: 'Dit moet eerst nog in orde' });
  const sql = async (statement: string) => {
    const db = new Client({ connectionString: process.env.E2E_DB_URL });
    await db.connect();
    try {
      await db.query(statement);
    } finally {
      await db.end();
    }
  };

  // The groups of 7w start today: yesterday is from before the organisation used them, so nothing
  // is missing there. HR back-dates the first link (here: the database does it) and yesterday
  // counts: everybody without any link now blocks an export that needs a group.
  await openExportForYesterday(page);
  await preview.click();
  await expect(page.getByRole('heading', { name: 'Voorbeeld', exact: true })).toBeVisible();
  await expect(problems).toHaveCount(0);
  await sql('UPDATE person_steering_group SET valid_from = valid_from - 10');
  await openExportForYesterday(page);
  const choice = page.getByRole('group', { name: 'Sturingsgroepen', exact: true });
  await expect(choice).toBeVisible();
  await preview.click();
  await expect(problems).toContainText('dagen zonder sturingsgroep');
  await expect(download).toBeDisabled();
  await shot(page, '58-admin-export-missing-steering-group');

  // Everybody gets the group (the people panel does this one by one); an export per group then
  // holds all of yesterday's days, and an export per school the same, with the group column.
  await sql(`INSERT INTO person_steering_group (person_id, site_id, steering_group_id, valid_from)
    SELECT p.id, NULL, g.id, current_date - 10 FROM person p, steering_group g
    WHERE g.code = '1234'
      AND NOT EXISTS (SELECT 1 FROM person_steering_group l WHERE l.person_id = p.id)`);
  await openExportForYesterday(page);
  await preview.click();
  await expect(page.getByRole('heading', { name: 'Voorbeeld', exact: true })).toBeVisible();
  await expect(problems).toHaveCount(0);
  await choice.getByRole('button', { name: /1234 · Basisschool Noord/ }).click();
  await expect(choice.getByRole('button', { name: /1234 · Basisschool Noord/ })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('button', { name: 'Alle vestigingen' })).toHaveAttribute('aria-pressed', 'false');
  await preview.click();
  await expect(page.getByRole('heading', { name: 'Voorbeeld', exact: true })).toBeVisible();
  await expect(problems).toHaveCount(0);
  await expect(page.locator('table.st-table-preview tbody tr').first()).toBeVisible();
  await expect(download).toBeEnabled();
  await shot(page, '59-admin-export-steering-group');

  const [file] = await Promise.all([page.waitForEvent('download'), download.click()]);
  expect(file.suggestedFilename()).toMatch(/^[^/\\]+\.(csv|xlsx)$/);
  const history = page.locator('table').last();
  await expect(history.locator('tbody tr').first()).toContainText('Sturingsgroepen: 1234');
  await shot(page, '60-admin-export-history-steering-group');

  // Choosing a school again leaves the steering group.
  await page.getByRole('button', { name: 'Alle vestigingen' }).click();
  await expect(choice.getByRole('button', { name: /1234 · Basisschool Noord/ })).toHaveAttribute('aria-pressed', 'false');

  // Uren shows the group on the days of that period.
  await page.goto('/beheer/uren');
  await page.getByRole('button', { name: 'Andere periode', exact: true }).click();
  const yesterday = await orgYesterday(page);
  await page.locator('#hours-from').fill(yesterday);
  await page.locator('#hours-to').fill(yesterday);
  await expect(page.locator('.st-chip', { hasText: '1234' }).first()).toBeVisible();
  await shot(page, '61-admin-hours-steering-group');
});

test('7y. admin makes a manager responsible for a steering group: asked before it is taken away, the group view has no validation', async () => {
  const { page } = admin;
  const group = '1234 · Basisschool Noord';
  await addManager(page, 'Gert Groepsbeheer', 'Basisschool Voorbeeld');
  await openPeople(page);
  await row(page, 'Gert Groepsbeheer').getByRole('button').click();
  const panel = page.getByRole('dialog');
  await expect(panel.getByRole('heading', { name: 'Verantwoordelijke van sturingsgroepen' })).toBeVisible();
  await expect(
    panel.getByText('Ziet en controleert de uren van iedereen in deze sturingsgroepen, ook op andere vestigingen.'),
  ).toBeVisible();
  const chip = panel.getByRole('button', { name: group, exact: true });
  await chip.click();
  await expect(chip).toHaveAttribute('aria-pressed', 'true');
  await shot(page, '62-admin-manager-steering-group');

  // Taking it away asks first; "Nee" keeps it.
  await chip.click();
  await expect(panel.getByText(`Gert Groepsbeheer is dan geen verantwoordelijke meer van ${group}. Zeker?`)).toBeVisible();
  await panel.getByRole('button', { name: 'Nee', exact: true }).click();
  await expect(chip).toHaveAttribute('aria-pressed', 'true');

  // The group view in Uren: a note instead of the validation bar.
  await page.goto('/beheer/uren');
  await page.getByRole('group', { name: 'Sturingsgroepen' }).getByRole('button', { name: group }).click();
  await expect(
    page.getByText('Je ziet alleen de dagen die bij deze sturingsgroep horen. Valideren doe je per vestiging.'),
  ).toBeVisible();
  await expect(page.getByRole('button', { name: 'Valideren' })).toHaveCount(0);
  await shot(page, '63-admin-hours-steering-group-view');

  // Leave the manager as found.
  await openPeople(page);
  await row(page, 'Gert Groepsbeheer').getByRole('button').click();
  await chip.click();
  await panel.getByRole('button', { name: 'Ja', exact: true }).click();
  await expect(chip).toHaveAttribute('aria-pressed', 'false');
  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    const res = await db.query(
      `SELECT count(*)::int AS n FROM audit_log WHERE action = 'person.steering_groups_managed_changed'`,
    );
    expect(res.rows[0].n).toBe(2);
  } finally {
    await db.end();
  }
});

test('8. security headers and no CSP violations', async ({ request }) => {
  const res = await request.get(origin() + '/');
  const h = res.headers();
  expect(h['content-security-policy'], 'Content-Security-Policy').toBeTruthy();
  expect(h['x-frame-options'], 'X-Frame-Options').toBeTruthy();
  expect(h['referrer-policy'], 'Referrer-Policy').toBeTruthy();
  expect(h['x-content-type-options']).toBe('nosniff');

  // List all console errors and warnings seen on every device, for the report.
  const all = [admin, fatima, ...early].flatMap((d) => d?.console ?? []);
  test.info().annotations.push({
    type: 'console',
    description: JSON.stringify([...new Set(all.map((m) => `${m.type}: ${m.text}`))], null, 1),
  });
  for (const d of [admin, fatima, ...early]) expect(cspViolations(d)).toEqual([]);
});

/**
 * CSP violations seen in the console. The `@import` of fonts.googleapis.com comes from the dx
 * debug-build toast template (dx dev tooling, not from the app) and is ignored here; it is still
 * listed in the console annotation of scenario 8.
 */
function cspViolations(d: Device): string[] {
  return d.console
    .filter((m) => !m.text.includes('fonts.googleapis.com'))
    .filter((m) => /Content Security Policy|Refused to (load|apply|execute|connect)/i.test(m.text))
    .map((m) => m.text);
}

// Kept last and separate so a layout bug does not block the functional scenarios above.
test('9. the enrollment QR code is not cropped by its container', async () => {
  expect(qrFits.length).toBeGreaterThan(0);
  expect(qrFits, 'QR svg must fit inside its container, otherwise it cannot be scanned').not.toContain(false);
});

test('10. /setup hands over to the home page once setup is completed', async () => {
  const { page } = admin;
  await page.goto('/setup');
  await expect(page).toHaveURL(/\/(beheer|aanmelden)$/);
  await expect(page.getByRole('heading', { name: 'Welkom', exact: true })).toHaveCount(0);
});
