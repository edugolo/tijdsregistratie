/**
 * Screens run, part 2: every staff screen and state for the design file (manager, group manager,
 * HR and admin views, the Instellingen sections, dialogs and error states).
 *
 * Only runs with SCREENS=1, after e2e.spec.ts and screens-1-employee.spec.ts, on the same server and
 * database. The admin of e2e.spec.ts lives only in that file's memory (its virtual authenticator is
 * gone), so this file gets a new passkey for the same admin through an enrollment token it puts in
 * the database itself (the token is only a SHA-256 hash there). Everything else is made through
 * the UI, except registrations, which are inserted as rows (a person's name is encrypted, so ids are
 * read back as "the newest person"). All names are fictional; every name below is created here, and
 * a school or steering group that already exists is reused.
 */
import { expect, test, Browser, Locator, Page } from '@playwright/test';
import { Client } from 'pg';
import { AT_SCHOOL, Device, SCREENS, newDevice, readQrLink, shot } from '../harness/device';
import { capture, getAdmin, newAdminDevice } from '../harness/screens';

test.skip(!SCREENS, 'screens run only');
test.describe.configure({ mode: 'default' });

const PAGE_TIMEOUT = 20_000;
const SCHOOL_A = 'Basisschool Voorbeeld';
const SCHOOL_B = 'Zuidschool Voorbeeld';
const NORTH = { code: '1234', name: 'Basisschool Noord' };
const SOUTH = { code: '5678', name: 'Basisschool Zuid' };
const label = (g: { code: string; name: string }) => `${g.code} · ${g.name}`;
const ELS = 'Els Voorbeeld';
const BRAM = 'Bram Voorbeeld';
const TESS = 'Tess Voorbeeld';
const NELE = 'Nele Nieuw';
const MAAIKE = 'Maaike Manager';
const GREET = 'Greet Groep';
const HILDE = 'Hilde Personeel';

let adm: Device;
/** The signed-in computers of the staff, by who they are; see `staffNow`. */
const STAFF = { mgr: MAAIKE, grp: GREET, hr: HILDE } as const;
type StaffKey = keyof typeof STAFF;
const staff: Partial<Record<StaffKey, Device>> = {};
const others: Device[] = [];
const ids: Record<string, string> = {};

// A click or navigation that hangs must fail inside its capture(), before the test times out:
// a timed-out test restarts the worker, which loses every signed-in device below.
test.use({ actionTimeout: 15_000, navigationTimeout: 20_000 });
test.beforeEach(async ({ browser }, info) => {
  test.setTimeout(240_000);
  // After a restart anyway, sign the administrator in again so later states still get their shots.
  if (!info.title.startsWith('s')) await adminNow(browser);
});

test.afterAll(async () => {
  for (const d of [adm, ...Object.values(staff), ...others]) await d?.context.close().catch(() => undefined);
});

// ---------------------------------------------------------------- database helpers

async function sql<T = Record<string, unknown>>(text: string, params: unknown[] = []): Promise<T[]> {
  const db = new Client({ connectionString: process.env.E2E_DB_URL });
  await db.connect();
  try {
    return (await db.query(text, params)).rows as T[];
  } finally {
    await db.end();
  }
}

async function newestPersonId(): Promise<string> {
  const rows = await sql<{ id: string }>('SELECT id FROM person ORDER BY created_at DESC LIMIT 1');
  return rows[0].id;
}

async function siteId(name: string): Promise<string> {
  const rows = await sql<{ id: string }>('SELECT id FROM site WHERE name = $1', [name]);
  return rows[0].id;
}

/** A registration with a fixed time on a day, in the organisation time zone (offset 0 is today). */
const dayAt = (offset: number, hhmm: string) =>
  `((now() AT TIME ZONE 'Europe/Brussels')::date + ${offset} + time '${hhmm}') AT TIME ZONE 'Europe/Brussels'`;
/** A registration some minutes ago, so that "today" works at any time of the day. */
const minutesAgo = (m: number) => `now() - interval '${m} minutes'`;

async function addEvent(
  person: string,
  site: string,
  kind: 'start' | 'stop',
  zone: 'in_zone' | 'out_of_zone' | 'no_location',
  at: string,
) {
  await sql(
    `INSERT INTO time_event (person_id, kind, server_ts, site_id, zone_status, source)
     VALUES ($1, $2, ${at}, $3, $4, 'personal')`,
    [person, kind, site, zone],
  );
}

// ---------------------------------------------------------------- UI helpers

/** The page of the administrator, for the photo of a state that failed. */
const admPage = () => adm?.page;

/** Fails fast: the timeouts of the test config do not reach a context that is made by hand. */
function armed(device: Device): Device {
  device.page.setDefaultTimeout(15_000);
  device.page.setDefaultNavigationTimeout(20_000);
  device.page.on('dialog', (d) => void d.accept().catch(() => undefined));
  return device;
}

/** The administrator's computer; a new one when the page was lost (a restarted worker or a hung state). */
async function adminNow(browser: Browser): Promise<Device> {
  if (!adm || adm.page.isClosed()) adm = await adminDevice(browser);
  return adm;
}

/**
 * The computer of a manager, group manager or HR, signed in; when it was lost (a restarted worker
 * or a hung state) the person gets a new one through the administrator's QR code.
 */
async function staffNow(browser: Browser, who: StaffKey): Promise<Device> {
  const known = staff[who];
  if (known && !known.page.isClosed()) return known;
  const device = await linkDevice(browser, (await adminNow(browser)).page, STAFF[who], 'staff');
  staff[who] = device;
  return device;
}

const row = (page: Page, name: string) => page.getByRole('listitem').filter({ hasText: name });
const panelOf = (page: Page) => page.locator('aside.st-panel');
const yes = (scope: Page | Locator) => scope.getByRole('button', { name: 'Ja', exact: true });
const no = (scope: Page | Locator) => scope.getByRole('button', { name: 'Nee', exact: true });

async function openPeople(page: Page) {
  await page.goto('/beheer/mensen');
  await expect(page.getByRole('heading', { name: 'Mensen', exact: true })).toBeVisible();
}

async function openSettings(page: Page, section: string) {
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: section, exact: true }).click();
  await page.waitForLoadState('networkidle');
}

async function openHours(page: Page) {
  await page.goto('/beheer/uren');
  await expect(page.getByRole('heading', { name: 'Uren', exact: true })).toBeVisible();
}

async function openMessages(page: Page) {
  await openPeople(page);
  await page.getByRole('link', { name: 'Berichten', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Nieuw bericht' })).toBeVisible();
}

/** A date in the organisation time zone as `<input type="date">` writes it (offset in days from today). */
async function orgDay(page: Page, offset: number): Promise<string> {
  return page.evaluate(
    (days) =>
      new Intl.DateTimeFormat('en-CA', { timeZone: 'Europe/Brussels', year: 'numeric', month: '2-digit', day: '2-digit' }).format(
        new Date(Date.now() + days * 24 * 60 * 60 * 1000),
      ),
    offset,
  );
}

async function setPeriod(page: Page, from: string, to: string) {
  const custom = page.getByRole('button', { name: 'Andere periode', exact: true });
  if ((await custom.getAttribute('aria-pressed')) !== 'true') await custom.click();
  await page.locator('#hours-from').fill(from);
  await page.locator('#hours-to').fill(to);
}

/** Clicks through the passkey check when one is asked; `done` is what shows when it was not needed. */
async function stepUp(page: Page, done: Locator) {
  const confirm = page.getByRole('button', { name: 'Bevestigen', exact: true });
  await expect(done.or(confirm)).toBeVisible({ timeout: PAGE_TIMEOUT });
  if (await confirm.isVisible()) await confirm.click();
  await expect(done).toBeVisible({ timeout: PAGE_TIMEOUT });
}

const QR = (page: Page) => page.getByRole('img', { name: 'QR-code om het toestel te koppelen' });

async function signInAgain(d: Device) {
  await d.context.clearCookies();
  await d.page.goto('/');
  await expect(d.page).toHaveURL(/\/aanmelden$/);
  await d.page.getByRole('button', { name: 'Aanmelden' }).click();
  await expect(d.page).toHaveURL(/\/beheer/, { timeout: PAGE_TIMEOUT });
}

/** First-run setup, only when this file runs on an empty installation. */
async function runSetup(page: Page) {
  await page.goto('/');
  await expect(page).toHaveURL(/\/setup$/);
  await page.getByLabel('Installatiecode').fill(process.env.E2E_SETUP_CODE!);
  await page.getByRole('button', { name: 'Volgende' }).click();
  await page.getByLabel('Naam van de organisatie').fill('Voorbeeldschool Test');
  await page.getByLabel('Korte naam').fill('Voorbeeld');
  await page.getByRole('button', { name: 'Volgende' }).click();
  await page.getByLabel('Naam van de vestiging', { exact: true }).fill(SCHOOL_A);
  await page.getByLabel('Breedtegraad').fill('50.85');
  await page.getByLabel('Lengtegraad').fill('4.35');
  await page.getByLabel('Straal in meter').fill('150');
  await page.getByRole('button', { name: 'Volgende' }).click();
  await page.getByLabel('Je naam').fill('Beheerder Test');
  await page.getByRole('button', { name: 'Volgende' }).click();
  await page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  await expect(page.getByRole('heading', { name: 'Klaar' })).toBeVisible();
  await page.getByRole('link', { name: 'Naar het overzicht' }).click();
  await expect(page).toHaveURL(/\/beheer$/);
}

/**
 * A desktop device that is signed in as the administrator: the first-run setup on an empty
 * installation, otherwise a new passkey of the existing administrator (`newAdminDevice`, or the
 * shared `getAdmin` when `own` is not asked for).
 */
async function adminDevice(browser: Browser, own = false): Promise<Device> {
  const [{ n }] = await sql<{ n: string }>('SELECT count(*) AS n FROM person');
  let device: Device;
  if (Number(n) === 0) {
    device = await newDevice(browser);
    await runSetup(device.page);
  } else {
    device = own ? await newAdminDevice(browser) : await getAdmin(browser);
  }
  return armed(device);
}

async function ensureSite(page: Page, name: string, lat: string, lng: string) {
  await openSettings(page, 'Vestigingen');
  if ((await page.locator('li.st-row').filter({ hasText: name }).count()) > 0) return;
  await page.getByRole('button', { name: 'Vestiging toevoegen' }).click();
  await page.getByLabel('Naam', { exact: true }).fill(name);
  await page.getByLabel('Adres').fill('Voorbeeldlaan 1');
  await page.getByLabel('Breedtegraad').fill(lat);
  await page.getByLabel('Lengtegraad').fill(lng);
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.locator('li.st-row').filter({ hasText: name })).toBeVisible();
}

async function ensureSteeringGroup(page: Page, g: { code: string; name: string }) {
  await openSettings(page, 'Sturingsgroepen');
  if ((await page.locator('li.st-row').filter({ hasText: g.name }).count()) > 0) return;
  await page.getByRole('button', { name: 'Nieuwe sturingsgroep' }).click();
  await page.getByLabel('Code', { exact: true }).fill(g.code);
  await page.getByLabel('Naam', { exact: true }).fill(g.name);
  await page.getByRole('button', { name: 'Opslaan' }).click();
  await expect(page.locator('li.st-row').filter({ hasText: g.name })).toBeVisible();
}

/** Adds a person through the form and returns the id. `role` is the label of the role choice. */
async function addPerson(page: Page, name: string, role: string | null, school: string | null): Promise<string> {
  await openPeople(page);
  await page.getByRole('button', { name: 'Persoon toevoegen' }).click();
  await page.getByLabel('Naam', { exact: true }).fill(name);
  if (role) await page.locator('label.st-seg', { hasText: role }).click();
  if (school) await page.getByLabel('Vestiging', { exact: true }).selectOption({ label: school });
  await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
  await expect(row(page, name)).toBeVisible();
  return newestPersonId();
}

/**
 * Links a device for a person through the QR code on the admin page. `kind` is the device that
 * scans it: the phone of an employee (with location) or the computer of a staff member.
 */
async function linkDevice(
  browser: Browser,
  page: Page,
  name: string,
  kind: 'employee' | 'staff',
  onLinked?: () => Promise<void>,
): Promise<Device> {
  await openPeople(page);
  await row(page, name).getByRole('button').click();
  await page.getByRole('button', { name: 'Toestel koppelen' }).click();
  await stepUp(page, QR(page));
  const link = await readQrLink(QR(page));

  const device = armed(await newDevice(browser, kind === 'employee' ? { mobile: true } : {}));
  await device.page.goto(link);
  await device.page.getByRole('button', { name: 'Verder' }).click();
  await device.page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
  if (kind === 'employee') {
    await expect(device.page.getByRole('heading', { name: 'Waarom je locatie?' })).toBeVisible();
    await device.context.grantPermissions(['geolocation']);
    await device.context.setGeolocation(AT_SCHOOL);
    await device.page.getByRole('button', { name: 'Ik begrijp het' }).click();
    await expect(device.page.getByRole('button', { name: 'Start je dag' })).toBeVisible({ timeout: PAGE_TIMEOUT });
  } else {
    await expect(device.page).toHaveURL(/\/beheer/, { timeout: PAGE_TIMEOUT });
  }
  await expect(page.getByText('Het toestel is gekoppeld.')).toBeVisible({ timeout: 15_000 });
  if (onLinked) await onLinked();
  await page.getByRole('button', { name: 'Klaar' }).click();
  return device;
}

// ---------------------------------------------------------------- the screens

test('s0. the administrator signs in with a fresh passkey: own device list, QR and the passkey check', async ({
  browser,
}) => {
  test.setTimeout(120_000);
  adm = await adminDevice(browser);
  const { page } = adm;
  // A new sign-in: the first sensitive action asks for the passkey again (L3).
  await signInAgain(adm);
  await page.goto('/beheer/instellingen');
  await page.getByRole('button', { name: 'Mijn toestellen', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Mijn toestellen' })).toBeVisible();
  await page.getByRole('button', { name: 'Nog een toestel koppelen', exact: true }).click();
  const confirm = page.getByRole('button', { name: 'Bevestigen', exact: true });
  await expect(QR(page).or(confirm)).toBeVisible();
  if (await confirm.isVisible()) {
    await shot(page, '16c-reauth');
    await confirm.click();
  }
  await expect(QR(page)).toBeVisible();
  await shot(page, '16b-admin-own-device-qr');
  await page.getByRole('button', { name: 'Annuleren' }).click();
});

test('s1. schools, steering groups and people are there', async () => {
  test.setTimeout(180_000);
  const { page } = adm;
  await ensureSite(page, SCHOOL_B, '50,86', '4.36');
  await ensureSteeringGroup(page, NORTH);
  await ensureSteeringGroup(page, SOUTH);

  ids.els = await addPerson(page, ELS, null, SCHOOL_A);
  ids.bram = await addPerson(page, BRAM, null, SCHOOL_A);
  ids.tess = await addPerson(page, TESS, null, SCHOOL_B);
  ids.nele = await addPerson(page, NELE, null, SCHOOL_A);
  ids.maaike = await addPerson(page, MAAIKE, 'Verantwoordelijke', SCHOOL_A);
  ids.greet = await addPerson(page, GREET, 'Verantwoordelijke', SCHOOL_B);
  ids.hilde = await addPerson(page, HILDE, 'Personeelsdienst', null);
});

test('s2. devices are linked: the admin sees "Gekoppeld", an employee phone, a manager, a group manager and HR', async ({
  browser,
}) => {
  test.setTimeout(240_000);
  const { page } = adm;
  const els = await linkDevice(browser, page, ELS, 'employee', async () => {
    await shot(page, '02b-admin-enroll-linked');
  });
  others.push(els);
  for (const who of Object.keys(STAFF) as StaffKey[]) {
    staff[who] = await linkDevice(browser, page, STAFF[who], 'staff');
  }
});

test('s3. registrations for today and the days before', async () => {
  const a = await siteId(SCHOOL_A);
  const b = await siteId(SCHOOL_B);
  // Today: Els works in the zone, Bram started outside it (no coordinates kept), Tess works at the other school.
  await addEvent(ids.els, a, 'start', 'in_zone', minutesAgo(90));
  await addEvent(ids.bram, a, 'start', 'out_of_zone', minutesAgo(60));
  await addEvent(ids.tess, b, 'start', 'in_zone', minutesAgo(45));
  // Yesterday: a complete day, and a day that was never stopped and started outside the zone.
  await addEvent(ids.els, a, 'start', 'in_zone', dayAt(-1, '08:00'));
  await addEvent(ids.els, a, 'stop', 'in_zone', dayAt(-1, '16:30'));
  await addEvent(ids.bram, a, 'start', 'out_of_zone', dayAt(-1, '08:15'));
});

test('02c. an enrollment code that has expired', async ({ browser }) => {
  await capture('02c', async () => {
    test.setTimeout(120_000);
    // Its own device: the clock of the page jumps ahead, which must not touch the other tests.
    const clocked = await adminDevice(browser, true);
    others.push(clocked);
    const { page } = clocked;
    await page.clock.install();
    await openPeople(page);
    // The list may still be filling up when the row is clicked: click until the panel is Nele's.
    await expect(async () => {
      await row(page, NELE).getByRole('button').click();
      await expect(panelOf(page).getByText(NELE).first()).toBeVisible({ timeout: 2000 });
    }).toPass({ timeout: PAGE_TIMEOUT });
    await page.getByRole('button', { name: 'Toestel koppelen' }).click();
    await stepUp(page, QR(page));
    await shot(page, '02a-admin-enroll-code');
    // A code lives 15 minutes; the countdown of the page notices it on its next tick.
    await page.clock.fastForward('16:00');
    await expect(page.getByText('Deze code werkt niet meer.')).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '02c-admin-enroll-expired');
  }, () => others.at(-1)?.page);
});

test('06b. manager: Vandaag, Mensen and a person panel', async ({ browser }) => {
  await capture('06b', async () => {
    const { page } = await staffNow(browser, 'mgr');
    await page.goto('/beheer');
    await expect(page.getByRole('heading', { name: 'Vandaag', exact: true })).toBeVisible();
    await expect(row(page, ELS)).toBeVisible();
    await expect(row(page, BRAM).getByText(/Niet op de vestiging/)).toBeVisible();
    // Only the own school: nobody of the other school.
    await expect(row(page, TESS)).toHaveCount(0);
    await shot(page, '06b-manager-today');

    await openPeople(page);
    await expect(row(page, ELS)).toBeVisible();
    await shot(page, '06c-manager-people');
    await row(page, ELS).getByRole('button').click();
    await expect(panelOf(page).getByRole('heading', { name: ELS })).toBeVisible();
    await shot(page, '06d-manager-person-panel');
  }, () => staff.mgr?.page);
});

test('57b. steering groups of a person: the question before a change, and another start date', async ({ browser }) => {
  await capture('57b', async () => {
    const { page } = await adminNow(browser);
    await openPeople(page);
    await row(page, ELS).getByRole('button').click();
    const panel = panelOf(page);
    await expect(panel.getByRole('heading', { name: 'Sturingsgroepen', exact: true })).toBeVisible();
    const standard = panel.getByLabel('Standaard', { exact: true });
    await standard.selectOption({ label: label(NORTH) });
    await expect(panel.getByText(`naar ${label(NORTH)}, in plaats van geen sturingsgroep?`)).toBeVisible();
    await shot(page, '57b-person-steering-confirm');
    await yes(panel).click();
    await expect(standard.locator('option:checked')).toHaveText(label(NORTH));

    // Another group asks again, and can start on another date.
    await standard.selectOption({ label: label(SOUTH) });
    await expect(panel.getByText(`naar ${label(SOUTH)}, in plaats van ${label(NORTH)}?`)).toBeVisible();
    await panel.getByRole('button', { name: 'Ander begin kiezen' }).click();
    await expect(panel.getByLabel('Begindatum')).toBeVisible();
    await shot(page, '57c-steering-other-start');
    await no(panel).click();
    await expect(standard.locator('option:checked')).toHaveText(label(NORTH));

    // A group manager of the north group: the second school's manager.
    await openPeople(page);
    await row(page, GREET).getByRole('button').click();
    const chip = panel.getByRole('button', { name: label(NORTH), exact: true });
    await chip.click();
    await expect(chip).toHaveAttribute('aria-pressed', 'true');
  }, admPage);
});

test('06e. group manager: a person of another school, read only, and the hours of the group', async ({ browser }) => {
  await capture('06e', async () => {
    const { page } = await staffNow(browser, 'grp');
    await page.goto(`/beheer/mensen?open=${ids.els}`);
    await expect(panelOf(page).getByRole('heading', { name: ELS })).toBeVisible();
    await shot(page, '06e-groupmanager-person-readonly');

    await openHours(page);
    await page.getByRole('group', { name: 'Sturingsgroepen' }).getByRole('button', { name: label(NORTH) }).click();
    await expect(page.getByText('Je ziet alleen de dagen die bij deze sturingsgroep horen.')).toBeVisible();
    await expect(page.locator('section.st-hours-person').filter({ hasText: ELS })).toBeVisible();
    await shot(page, '06f-groupmanager-hours');
  }, () => staff.grp?.page);
});

test('06g. HR: settings with two sections, a person panel, and the notifications card', async ({ browser }) => {
  await capture('06g', async () => {
    const { page } = await staffNow(browser, 'hr');
    await page.goto('/beheer/instellingen');
    await expect(page.getByRole('heading', { name: 'Instellingen', exact: true })).toBeVisible();
    await page.waitForLoadState('networkidle');
    await shot(page, '06g-hr-settings-nav');

    await openPeople(page);
    await row(page, ELS).getByRole('button').click();
    await expect(panelOf(page).getByRole('heading', { name: ELS })).toBeVisible();
    await shot(page, '06h-hr-person-panel');

    await page.goto('/beheer/instellingen');
    await page.getByRole('button', { name: 'Mijn toestellen', exact: true }).click();
    await expect(page.getByRole('heading', { name: 'Meldingen', exact: true })).toBeVisible();
    await shot(page, '06i-hr-notifications');
  }, () => staff.hr?.page);
});

test('18. hours: all schools, empty period, a wrong period, the day panel forms, the dialog, a partly validated period', async ({
  browser,
}) => {
  test.setTimeout(240_000);

  await capture('18a', async () => {
    const { page } = await adminNow(browser);
    await openHours(page);
    await expect(page.getByText('Kies een vestiging om de periode te valideren.')).toBeVisible();
    await shot(page, '18e-hours-all-schools');

    // A period in the future: no registrations, and (unlike a past one) no contract days either.
    const later = await orgDay(page, 7);
    await setPeriod(page, later, later);
    await expect(page.getByText('Geen uren in deze periode.')).toBeVisible();
    await shot(page, '18f-hours-empty');

    await setPeriod(page, await orgDay(page, -100), await orgDay(page, 0));
    await expect(page.getByText(/hoogstens 62 dagen/)).toBeVisible();
    await shot(page, '18d-hours-custom-range-error');
  }, admPage);

  await capture('18b', async () => {
    const { page } = await adminNow(browser);
    const card = (name: string) => page.locator('section.st-hours-person').filter({ hasText: name });
    const panel = panelOf(page);
    const yesterday = await orgDay(page, -1);
    await openHours(page);
    await setPeriod(page, yesterday, yesterday);
    await expect(card(ELS).locator('tbody tr')).toHaveCount(1);

    // Bram: started outside the zone, never stopped; the location was not kept.
    await card(BRAM).locator('button.st-link').click();
    await expect(panel.getByRole('heading', { name: BRAM })).toBeVisible();
    await expect(panel.getByText(/De locatie is na \d+ dagen gewist\./).first()).toBeVisible();
    await shot(page, '50b-location-purged');
    await panel.getByRole('button', { name: 'Ontbrekende start/stop toevoegen' }).click();
    await expect(panel.getByLabel('Tijdstip')).toBeVisible();
    await shot(page, '19b-day-add-form');
    await panel.getByRole('button', { name: 'Opslaan' }).click();
    await expect(panel.getByText('Geef een reden van 3 tot 500 tekens.')).toBeVisible();
    await shot(page, '19e-day-form-errors');
    await panel.getByRole('button', { name: 'Annuleren' }).click();
    await panel.getByRole('button', { name: 'Sluiten' }).click();

    // Els: a complete day; the form to replace a time, and the question before a registration is voided.
    await card(ELS).locator('button.st-link').click();
    await expect(panel.getByRole('heading', { name: ELS })).toBeVisible();
    await panel.getByRole('button', { name: 'Tijd aanpassen' }).first().click();
    await expect(panel.getByLabel('Reden')).toBeVisible();
    await shot(page, '19c-day-replace-form');
    await panel.getByRole('button', { name: 'Annuleren' }).click();
    await panel.getByRole('button', { name: 'Registratie ongeldig maken' }).first().click();
    await expect(panel.getByText(/blijft bewaard in de geschiedenis/)).toBeVisible();
    await shot(page, '19d-day-void-confirm');
    await panel.getByRole('button', { name: 'Annuleren' }).click();
    await panel.getByRole('button', { name: 'Sluiten' }).click();
  }, admPage);

  await capture('18c', async () => {
    const { page } = await adminNow(browser);
    const card = (name: string) => page.locator('section.st-hours-person').filter({ hasText: name });
    const panel = panelOf(page);
    const yesterday = await orgDay(page, -1);
    await openHours(page);
    await setPeriod(page, yesterday, yesterday);
    await expect(card(ELS).locator('tbody tr')).toHaveCount(1);

    // The dialog before the period is validated, then the period that is validated partly.
    await page.getByRole('button', { name: SCHOOL_A, exact: true }).click();
    const bar = page.getByRole('group', { name: /Validatie van/ });
    await bar.getByRole('button', { name: 'Periode valideren' }).click();
    await expect(bar.getByRole('button', { name: 'Valideren', exact: true })).toBeVisible();
    await shot(page, '18b-hours-validate-dialog');
    await bar.getByRole('button', { name: 'Valideren', exact: true }).click();
    await expect(bar).toContainText('Gevalideerd door');

    // The day panel of a validated day is locked.
    await card(ELS).locator('button.st-link').click();
    await expect(panel.getByText('Deze periode is gevalideerd. Heropen ze eerst.')).toBeVisible();
    await shot(page, '19f-day-locked');
    await panel.getByRole('button', { name: 'Sluiten' }).click();

    await setPeriod(page, await orgDay(page, -2), yesterday);
    await expect(bar).toContainText('Deels gevalideerd door');
    await shot(page, '18c-hours-partly-validated');
  }, admPage);
});

test('57d. steering group: a start date in a validated period is refused', async ({ browser }) => {
  await capture('57d', async () => {
    const { page } = await adminNow(browser);
    await openPeople(page);
    await row(page, ELS).getByRole('button').click();
    const panel = panelOf(page);
    await expect(panel.getByRole('heading', { name: 'Sturingsgroepen', exact: true })).toBeVisible();
    await panel.getByLabel('Standaard', { exact: true }).selectOption({ label: label(SOUTH) });
    await panel.getByRole('button', { name: 'Ander begin kiezen' }).click();
    await panel.getByLabel('Begindatum').fill(await orgDay(page, -1));
    await yes(panel).click();
    await expect(panel.getByText(/Er zijn al gevalideerde dagen vanaf die datum/)).toBeVisible();
    await shot(page, '57d-steering-409');
    // The question is gone after "Ja": the refusal is a message, so there is no "Nee" to answer.
  }, admPage);
});

test('44. follow-up: nobody outside the margin, and a monthly period', async ({ browser }) => {
  await capture('44', async () => {
    const { page } = await adminNow(browser);
    await openHours(page);
    await page.getByRole('button', { name: 'Opvolging', exact: true }).click();
    const previous = page.getByRole('button', { name: 'Vorige periode' });
    await expect(previous).toBeVisible();
    // Step back until a period has nobody outside the margin; each step waits for its own title.
    const title = page.getByRole('heading', { level: 2 }).first();
    const empty = page.getByText('Iedereen zit binnen de marge.');
    await expect(title).toBeVisible();
    for (let step = 0; step < 30 && !(await empty.isVisible()); step++) {
      const before = await title.innerText();
      await previous.click();
      await expect(title).not.toHaveText(before);
      await expect(empty.or(page.locator('#follow-up-over-title, #follow-up-under-title').first())).toBeVisible();
    }
    await expect(empty).toBeVisible();
    await shot(page, '44b-follow-up-empty');

    await openSettings(page, 'Organisatie');
    const signals = page.locator('section.st-signals');
    try {
      await signals.getByLabel('Opvolging', { exact: true }).selectOption({ label: 'Elke maand' });
      await signals.getByRole('button', { name: 'Bewaren' }).click();
      await expect(signals.getByRole('status').filter({ hasText: 'Bewaard' })).toBeVisible();
      await openHours(page);
      await page.getByRole('button', { name: 'Opvolging', exact: true }).click();
      await expect(page.getByRole('heading', { level: 2, name: /^Maand [a-z]+$/ })).toBeVisible();
      await shot(page, '44c-follow-up-month');
    } finally {
      await openSettings(page, 'Organisatie');
      await signals.getByLabel('Opvolging', { exact: true }).selectOption({ label: 'Elke week' });
      await signals.getByRole('button', { name: 'Bewaren' }).click();
      await expect(signals.getByRole('status').filter({ hasText: 'Bewaard' })).toBeVisible();
    }
  }, admPage);
});

test('31b. messages: person picker, errors, the question before withdrawing, and the manager view', async ({
  browser,
}) => {
  await capture('31b', async () => {
    const { page } = await adminNow(browser);
    await openMessages(page);
    await page.locator('label.st-seg', { hasText: 'Eén persoon' }).click();
    await page.getByLabel('Persoon', { exact: true }).fill('Els');
    await expect(page.getByRole('button', { name: ELS })).toBeVisible();
    await shot(page, '31b-messages-person-picker');

    await page.locator('label.st-seg', { hasText: 'Eén vestiging' }).click();
    await page.getByRole('button', { name: 'Versturen', exact: true }).click();
    await expect(page.getByText('Kies een vestiging.')).toBeVisible();
    await expect(page.getByText('Schrijf een bericht.')).toBeVisible();
    await shot(page, '31c-messages-errors');

    await page.getByLabel('Vestiging', { exact: true }).selectOption({ label: SCHOOL_A });
    await page.getByLabel('Bericht', { exact: true }).fill('De speelplaats is morgen gesloten.');
    await page.getByRole('button', { name: 'Versturen', exact: true }).click();
    await expect(page.getByRole('status').filter({ hasText: 'Verstuurd.' })).toBeVisible();
    const sent = page.locator('li.st-sent').first();
    await sent.getByRole('button', { name: 'Intrekken', exact: true }).click();
    await expect(yes(sent)).toBeVisible();
    await shot(page, '33b-withdraw-confirm');
    await no(sent).click();
  }, admPage);

  await capture('31d', async () => {
    const { page } = await staffNow(browser, 'mgr');
    await openMessages(page);
    await expect(page.locator('label.st-seg', { hasText: 'Iedereen' })).toHaveCount(0);
    await shot(page, '31d-messages-manager');
  }, () => staff.mgr?.page);
});

test('52. people: add form, errors, unlinking, revoking, deleting and deactivating', async ({ browser }) => {
  await capture('52', async () => {
    test.setTimeout(120_000);
    const { page } = await adminNow(browser);
    const panel = panelOf(page);
    await openPeople(page);
    await page.getByRole('button', { name: 'Persoon toevoegen' }).click();
    await expect(page.getByLabel('Naam', { exact: true })).toBeVisible();
    await shot(page, '52b-admin-add-person-form');
    await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
    await expect(page.getByRole('alert').filter({ hasText: 'Vul een naam in.' })).toBeVisible();
    await shot(page, '52b-admin-add-person-errors');
    await page.getByRole('button', { name: 'Annuleren' }).click();

    // Nele, without a device or history: a second school, then the question before one is unlinked.
    await row(page, NELE).getByRole('button').click();
    await panel.getByRole('button', { name: SCHOOL_B, exact: true }).click();
    await expect(panel.getByRole('button', { name: SCHOOL_B, exact: true })).toHaveAttribute('aria-pressed', 'true');
    await panel.getByRole('button', { name: SCHOOL_A, exact: true }).click();
    await expect(panel.getByText(`Koppeling met ${SCHOOL_A} verwijderen?`)).toBeVisible();
    await shot(page, '52c-unlink-confirm');
    await no(panel).click();

    // Els has a device and registrations: the question before a device is revoked, and the refused removal.
    await row(page, ELS).getByRole('button').click();
    await panel.getByRole('button', { name: 'Toestel intrekken' }).click();
    await expect(yes(panel)).toBeVisible();
    await shot(page, '52d-revoke-confirm');
    await no(panel).click();
    await panel.getByRole('button', { name: 'Verwijderen', exact: true }).click();
    await yes(panel).click();
    const refused = page.getByRole('alert').filter({ hasText: 'heeft al historiek in de app' });
    await stepUp(page, refused);
    await shot(page, '52e-delete-refused');

    // Nele is deactivated, and activated again.
    await openPeople(page);
    await row(page, NELE).getByRole('button').click();
    await panel.getByRole('button', { name: 'Deactiveren' }).click();
    await yes(panel).click();
    await expect(panel.getByRole('button', { name: 'Activeren' })).toBeVisible();
    await expect(row(page, NELE)).toContainText('Niet actief');
    await shot(page, '52f-person-inactive');
    await panel.getByRole('button', { name: 'Activeren' }).click();
    await expect(row(page, NELE)).not.toContainText('Niet actief');
  }, admPage);
});

test('48. looking along: the form, and looking along as a manager', async ({ browser }) => {
  await capture('48', async () => {
    test.setTimeout(120_000);
    const { page } = await adminNow(browser);
    const panel = panelOf(page);
    await openPeople(page);
    await row(page, ELS).getByRole('button').click();
    await panel.getByRole('button', { name: 'Meekijken als Els' }).click();
    await expect(page.getByLabel('Waarom kijk je mee?')).toBeVisible();
    await shot(page, '48b-admin-looking-along-form');

    await openPeople(page);
    await row(page, MAAIKE).getByRole('button').click();
    await panel.getByRole('button', { name: 'Meekijken als Maaike' }).click();
    await page.getByLabel('Waarom kijk je mee?').fill('Hulp bij het nakijken van de uren');
    await page.getByRole('button', { name: 'Starten', exact: true }).click();
    const banner = page.getByText(/kijkt mee als Maaike Manager · loopt af om \d\d:\d\d/);
    await stepUp(page, banner);
    await page.waitForLoadState('networkidle');
    await shot(page, '48c-admin-looking-along-manager');
    await page.getByRole('button', { name: 'Stoppen met meekijken' }).click();
    await expect(page.getByText(/kijkt mee als/)).toHaveCount(0);
  }, admPage);
});

test('81. settings: every section as a list and with its form open', async ({ browser }) => {
  test.setTimeout(420_000);
  // Each section is a state of its own: one that breaks must not take the later ones along.
  const section = (label: string, work: (page: Page) => Promise<void>) =>
    capture(label, async () => work((await adminNow(browser)).page), admPage);
  const heading = (page: Page, name: string) => page.getByRole('heading', { name, exact: true });

  await section('81a', async (page) => {
    // Organisatie (the form is the page itself).
    await openSettings(page, 'Organisatie');
    await shot(page, '31e-settings-organisation');
  });

  await section('81b', async (page) => {
    // Vestigingen, with the groups below.
    await openSettings(page, 'Vestigingen');
    await shot(page, '81-settings-sites');
    await page.getByRole('button', { name: 'Vestiging toevoegen' }).click();
    await expect(heading(page, 'Nieuwe vestiging')).toBeVisible();
    await shot(page, '14b-site-editor');
    await page.getByRole('button', { name: 'Opslaan' }).click();
    await expect(page.getByText('Vul een naam in.')).toBeVisible();
    await shot(page, '14c-site-editor-errors');
    await openSettings(page, 'Vestigingen');
    await page.getByRole('button', { name: `Bewerken: ${SCHOOL_A}` }).click();
    await page.getByLabel('Geen start na', { exact: true }).selectOption({ label: 'Zelf instellen' });
    await shot(page, '14d-site-editor-own-signals');
    await openSettings(page, 'Vestigingen');
    await page.getByRole('button', { name: 'Nieuwe groep' }).click();
    await page.getByRole('button', { name: 'Opslaan' }).click();
    await expect(page.getByText(/Geef de groep een naam/)).toBeVisible();
    await shot(page, '49b-group-errors');
  });

  await section('81c', async (page) => {
    // Vrije dagen.
    await openSettings(page, 'Vrije dagen');
    await shot(page, '81-settings-days-off');
    await page.getByRole('button', { name: 'Vrije dag toevoegen' }).click();
    await shot(page, '81-settings-days-off-form');
    await page.getByRole('button', { name: 'Opslaan', exact: true }).click();
    await expect(page.getByText('Kies een geldige datum.', { exact: false })).toBeVisible();
    await shot(page, '42b-day-off-form-errors');
  });

  await section('81d', async (page) => {
    // Contracttypes.
    await openSettings(page, 'Contracttypes');
    await shot(page, '81-settings-contract-types');
    await page.getByRole('button', { name: 'Toevoegen', exact: true }).click();
    await expect(page.getByLabel('Code', { exact: true })).toBeVisible();
    await shot(page, '23c-contract-type-form');
  });

  await section('81e', async (page) => {
    // Sturingsgroepen: form errors, and one that is in use.
    await openSettings(page, 'Sturingsgroepen');
    await shot(page, '81-settings-steering-groups');
    await page.getByRole('button', { name: 'Nieuwe sturingsgroep' }).click();
    await page.getByLabel('Code', { exact: true }).fill('12 a');
    await page.getByRole('button', { name: 'Opslaan' }).click();
    await expect(page.getByText(/Begin met een letter of cijfer/)).toBeVisible();
    await shot(page, '56b-steering-form-errors');
    await openSettings(page, 'Sturingsgroepen');
    // A group that people use has no "Verwijderen": the row says "In gebruik" instead.
    const inUse = page.locator('li.st-row').filter({ hasText: /In gebruik: zet de sturingsgroep uit/ }).first();
    await expect(inUse).toBeVisible();
    await shot(page, '56c-steering-in-use');
  });

  await section('81f', async (page) => {
    // Export: profiles.
    await openSettings(page, 'Export');
    await expect(heading(page, 'Exportprofielen')).toBeVisible();
    await shot(page, '27b-profiles-list');
    await page.getByRole('button', { name: 'Nieuw profiel', exact: true }).click();
    await expect(page.getByLabel('Instellingen van het profiel')).toBeVisible();
    await shot(page, '27c-profile-editor');
  });

  await section('81g', async (page) => {
    // Integraties.
    await openSettings(page, 'Integraties');
    await expect(heading(page, 'Integraties')).toBeVisible();
    if (await page.getByText('Je hebt nog geen API-sleutels.').isVisible()) await shot(page, '28c-integrations-empty');
    await shot(page, '81-settings-integrations');
    await page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
    await expect(page.getByLabel('Naam', { exact: true })).toBeVisible();
    await shot(page, '28b-integrations-new-key');
  });

  await section('81h', async (page) => {
    // E-mail: wrong values, then the test mail.
    await openSettings(page, 'E-mail');
    const email = page.locator('section.st-email');
    await shot(page, '81-settings-email');
    await email.getByLabel('SMTP-server').fill('niet geldig');
    await email.getByLabel('Poort').fill('0');
    await email.getByLabel('Afzenderadres').fill('geen adres');
    await email.getByRole('button', { name: 'Bewaren' }).click();
    await expect(email.getByText('Geef een geldige servernaam')).toBeVisible();
    await shot(page, '51b-email-errors');
    await openSettings(page, 'E-mail');
    const testMail = page.locator('section.st-email').getByRole('button', { name: 'Testmail sturen' });
    await testMail.click();
    await expect(
      page.getByText(/Testmail verstuurd|Vul de server|Zet de e-mailmeldingen aan|Wacht even|niet aangekomen/),
    ).toBeVisible({ timeout: 40_000 });
    await shot(page, '51c-email-test-result');
  });

  await section('81i', async (page) => {
    // Weergave and Mijn toestellen.
    await openSettings(page, 'Weergave');
    await shot(page, '81-settings-appearance');
    await openSettings(page, 'Mijn toestellen');
    await shot(page, '81-settings-devices');
  });
});

test('25b. export: a period without rows', async ({ browser }) => {
  await capture('25b', async () => {
    const { page } = await adminNow(browser);
    await page.goto('/beheer/uren');
    await page.getByRole('button', { name: 'Export', exact: true }).click();
    await expect(page.getByRole('heading', { name: 'Export voor de loonadministratie' })).toBeVisible();
    await page.getByRole('button', { name: 'Andere periode', exact: true }).click();
    // A period that has not started: the export only takes finished days, so it holds no rows and
    // no problems (a past one would list the contract days of people without a registration).
    const later = await orgDay(page, 7);
    await page.locator('#export-from').fill(later);
    await page.locator('#export-to').fill(later);
    await page.getByRole('button', { name: 'Voorbeeld', exact: true }).click();
    await expect(page.getByText('Er zijn geen rijen in deze periode.')).toBeVisible();
    await shot(page, '25b-export-empty');
  }, admPage);
});

test('53. unsaved changes: the question before a person is left', async ({ browser }) => {
  await capture('53', async () => {
    const { page } = await adminNow(browser);
    await openPeople(page);
    await row(page, ELS).getByRole('button').click();
    const week = panelOf(page).locator('#contract-day-2');
    await expect(week).toBeVisible();
    const saved = await week.inputValue();
    await week.fill('1:23');
    await page.getByRole('link', { name: 'Uren', exact: true }).click();
    await expect(page.getByRole('alertdialog')).toBeVisible();
    await shot(page, '53-admin-unsaved-changes');
    await page.getByRole('alertdialog').getByRole('button', { name: 'Verder bewerken', exact: true }).click();
    await week.fill(saved);
  }, admPage);
});
