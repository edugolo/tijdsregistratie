/**
 * Screens run, part 1: the employee, onboarding and system states that `e2e.spec.ts` does not
 * photograph. Runs only with SCREENS=1 (the manual CI run), after `e2e.spec.ts`, on the same
 * installation. Every test makes its own employee and does not depend on another test.
 */
import { expect, test } from '@playwright/test';
import { AT_SCHOOL, Device, FAR_AWAY, SCREENS, newDevice, shot } from '../harness/device';
import {
  ANDROID_CHROME,
  IOS_SAFARI,
  addPerson,
  capture,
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

/** The page of the newest phone of the running test, for the `-FAILED` photo of a state that broke. */
const lastPage = () => opened.at(-1)?.page;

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

test('03b, 03c: welcome and the three steps on an iPhone in Safari', async ({ browser }) => {
  await capture('03b, 03c', async () => {
    const { page } = await openWelcome(browser, 'Noor Scherm', IOS_SAFARI);
    await expect(page.getByRole('button', { name: 'Toon de stappen' })).toBeVisible();
    await shot(page, '03b-employee-welcome-ios');
    await page.getByRole('button', { name: 'Toon de stappen' }).click();
    await expect(page.getByRole('heading', { name: 'Zet de app op je iPhone' })).toBeVisible();
    await shot(page, '03c-employee-ios-steps');
  }, lastPage);
});

test('03d: welcome on Android Chrome with the install button', async ({ browser }) => {
  await capture('03d', async () => {
    const { page } = await openWelcome(browser, 'Saar Scherm', ANDROID_CHROME);
    await offerInstall(page, () => expect(page.getByRole('button', { name: 'Installeer de app' })).toBeVisible({ timeout: 1000 }));
    await shot(page, '03d-employee-welcome-android');
  }, lastPage);
});

test('03e, 03f: create the key, and a key that fails', async ({ browser }) => {
  await capture('03e, 03f', async () => {
    const phone = await openWelcome(browser, 'Tess Scherm');
    const { page, cdp, authenticatorId } = phone;
    await page.getByRole('button', { name: 'Verder' }).click();
    await expect(page.getByRole('heading', { name: 'Maak je sleutel aan' })).toBeVisible();
    await shot(page, '03e-employee-key');
    // The authenticator no longer verifies the person: the ceremony is refused.
    await cdp.send('WebAuthn.setUserVerified', { authenticatorId, isUserVerified: false });
    await page.getByRole('button', { name: 'Sleutel aanmaken' }).click();
    await expect(page.getByRole('button', { name: 'Probeer opnieuw' })).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '03f-employee-key-failed');
  }, lastPage);
});

test('03g, 03h: typing a code, and a wrong code', async ({ browser }) => {
  await capture('03g, 03h', async () => {
    const phone = track(await newDevice(browser, { mobile: true }));
    const { page } = phone;
    await page.goto('/koppel');
    await expect(page.getByRole('heading', { name: 'Heb je een code?' })).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '03g-employee-code');
    await page.getByLabel('Code', { exact: true }).fill('ABCD-EFGH-JKLM');
    await page.getByRole('button', { name: 'Verder' }).click();
    await expect(page.getByText(/Deze code klopt niet of werkt niet meer/)).toBeVisible();
    await shot(page, '03h-employee-code-wrong');
  }, lastPage);
});

test('03i: an enrollment link that has expired', async ({ browser }) => {
  await capture('03i', async () => {
    const admin = await getAdmin(browser);
    await addPerson(admin.page, 'Ugo Scherm');
    const link = await issueEnrollmentLink(admin.page, 'Ugo Scherm');
    await withDb((db) =>
      db.query(
        `UPDATE enrollment_token SET expires_at = now() - interval '1 minute'
         WHERE used_at IS NULL AND created_at = (SELECT max(created_at) FROM enrollment_token)`,
      ),
    );
    const { page } = track(await newDevice(browser, { mobile: true }));
    await page.goto(link);
    await expect(page.getByRole('heading', { name: 'Deze code werkt niet meer.' })).toBeVisible({
      timeout: PAGE_TIMEOUT,
    });
    await shot(page, '03i-employee-code-expired');
  }, lastPage);
});

test('05b, 05c, 05d, 05j, 05k, 05l: locating, sending, no network, load failed, loading, appearance menu', async ({
  browser,
}) => {
  await capture('05b, 05c, 05d, 05j, 05k, 05l', async () => {
    const admin = await getAdmin(browser);
    const phone = track(await enrollEmployee(browser, admin.page, 'Lina Scherm', { geolocation: AT_SCHOOL }));
    const { page, context } = phone;
    // A flag in the page holds every location request back, so "Locatie zoeken…" stays on screen.
    await context.addInitScript(() => {
      const geo = navigator.geolocation;
      for (const method of ['getCurrentPosition', 'watchPosition'] as const) {
        const real = geo[method].bind(geo) as (...args: unknown[]) => unknown;
        (geo as unknown as Record<string, unknown>)[method] = (...args: unknown[]) =>
          (window as unknown as { __holdGeo?: boolean }).__holdGeo ? 0 : real(...args);
      }
    });
    const start = page.getByRole('button', { name: 'Start je dag' });
    const fresh = async () => {
      await page.reload();
      await expect(start).toBeVisible({ timeout: PAGE_TIMEOUT });
    };
    const failed = () => page;

    // The states that start no day come first: nothing here may depend on the day being open.
    await capture('05l', async () => {
      await page.locator('summary.header-menu-toggle').click();
      await expect(page.getByRole('radiogroup')).toBeVisible();
      await shot(page, '05l-employee-appearance-menu');
      await page.locator('summary.header-menu-toggle').click();
    }, failed);

    await capture('05b', async () => {
      await fresh();
      await page.evaluate(() => {
        (window as unknown as { __holdGeo: boolean }).__holdGeo = true;
      });
      await start.click();
      await expect(page.getByRole('status').filter({ hasText: 'Locatie zoeken…' })).toBeVisible();
      await shot(page, '05b-employee-locating');
    }, failed);

    await capture('05d', async () => {
      await fresh();
      await context.setOffline(true);
      try {
        await start.click();
        await expect(page.getByText('Het is niet gelukt. Controleer je internet.')).toBeVisible();
        await shot(page, '05d-employee-network-error');
      } finally {
        await context.setOffline(false);
      }
    }, failed);

    await capture('05j', async () => {
      // The day itself cannot be loaded.
      await page.route('**/api/clock/today', (route) => route.abort());
      try {
        await page.reload();
        await expect(page.getByRole('button', { name: 'Probeer opnieuw' })).toBeVisible({ timeout: PAGE_TIMEOUT });
        await shot(page, '05j-employee-load-failed');
      } finally {
        await page.unroute('**/api/clock/today');
      }
    }, failed);

    await capture('05k', async () => {
      // ... or is still on its way.
      await page.route('**/api/clock/today', () => undefined);
      try {
        await page.reload();
        await expect(page.getByText('Even laden...')).toBeVisible({ timeout: PAGE_TIMEOUT });
        await shot(page, '05k-employee-loading');
      } finally {
        await page.unroute('**/api/clock/today');
      }
    }, failed);

    // Last of them: if the stall does not hold the request back, the day is started and no other
    // state needs the start button any more.
    await capture('05c', async () => {
      await fresh();
      // The server never answers: "Registreren…". Nothing reaches it, so no event is made.
      await page.route('**/api/clock', () => undefined);
      await start.click();
      await expect(page.getByRole('status').filter({ hasText: 'Registreren…' })).toBeVisible();
      await shot(page, '05c-employee-sending');
    }, failed);
  }, lastPage);
});

test('05e: the install hint on Android Chrome', async ({ browser }) => {
  await capture('05e', async () => {
    const admin = await getAdmin(browser);
    const { page } = track(
      await enrollEmployee(browser, admin.page, 'Maud Scherm', { geolocation: AT_SCHOOL, userAgent: ANDROID_CHROME }),
    );
    await offerInstall(page, () => expect(page.getByText('Zet de app op je gsm')).toBeVisible({ timeout: 1000 }));
    await expect(page.getByRole('button', { name: 'Installeer de app' })).toBeVisible();
    await shot(page, '05e-employee-install-hint');
  }, lastPage);
});

test('05e, 05h, 08c: on an iPhone the install hint with its steps, notifications and the summary', async ({
  browser,
}) => {
  await capture('05e, 05h, 08c', async () => {
    const admin = await getAdmin(browser);
    const phone = track(
      await enrollEmployee(browser, admin.page, 'Iris Scherm', { geolocation: AT_SCHOOL, userAgent: IOS_SAFARI }),
    );
    const { page, context } = phone;
    await expect(page.getByText('Zet de app op je gsm')).toBeVisible();
    await shot(page, '05e-employee-install-hint-ios');
    await page.getByRole('button', { name: 'Toon hoe' }).click();
    await expect(page.getByRole('heading', { name: 'Zet de app op je iPhone' })).toBeVisible();
    await shot(page, '05e-employee-install-hint-ios-steps');
    await page.getByRole('button', { name: 'Klaar' }).click();

    // Safari on the iPhone has no Push API outside the installed app: "Installeer de app eerst".
    await context.addInitScript(() => {
      delete (window as unknown as Record<string, unknown>).PushManager;
    });
    await page.reload();
    await expect(page.getByText('Installeer de app eerst op je beginscherm om meldingen te krijgen.')).toBeVisible({
      timeout: PAGE_TIMEOUT,
    });
    await shot(page, '05h-employee-notifications-ios');

    await startAndStop(page);
    await expect(page.getByText('Zet de app op je gsm')).toBeVisible();
    await shot(page, '08c-employee-summary-install-ios');
  }, lastPage);
});

test('05f, 05g: five unread messages, and a "Gelezen" that fails', async ({ browser }) => {
  await capture('05f, 05g', async () => {
    const admin = await getAdmin(browser);
    const { page } = track(await enrollEmployee(browser, admin.page, 'Femke Scherm', { geolocation: AT_SCHOOL }));
    for (let n = 1; n <= 5; n++) {
      await openPeople(admin.page);
      await row(admin.page, 'Femke Scherm').getByRole('button').click();
      await admin.page.getByRole('link', { name: 'Bericht sturen', exact: true }).click();
      await admin.page.getByLabel('Bericht', { exact: true }).fill(`Bericht ${n} van het team.`);
      await admin.page.getByRole('button', { name: 'Versturen', exact: true }).click();
      await expect(admin.page.getByRole('status').filter({ hasText: 'Verstuurd.' })).toBeVisible();
    }
    await page.reload();
    await expect(page.getByText('Je hebt 5 nieuwe berichten')).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '05f-employee-messages-many');
    await page.route('**/api/messages/read', (route) => route.abort());
    await page.getByRole('button', { name: /Gelezen/ }).first().click();
    await expect(page.getByRole('alert').filter({ hasText: 'Er ging iets mis. Probeer opnieuw.' })).toBeVisible();
    await shot(page, '05g-employee-message-read-failed');
  }, lastPage);
});

test('05h: notifications blocked, offered and on', async ({ browser }) => {
  await capture('05h', async () => {
    const admin = await getAdmin(browser);
    const phone = track(await enrollEmployee(browser, admin.page, 'Pien Scherm', { geolocation: AT_SCHOOL }));
    const { page, context } = phone;
    // Headless Chromium starts with notifications denied.
    await expect(page.getByText(/^Je browser blokkeert meldingen\./)).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '05h-employee-notifications-blocked');

    await context.grantPermissions(['geolocation', 'notifications'], { origin: new URL(page.url()).origin });
    await page.reload();
    await expect(page.getByText('Krijg een melding als je vergeet te stoppen.')).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '05h-employee-notifications-offer');

    // There is no push service in a headless run: the browser's subscription is a stand-in, with
    // the generator point of P-256 as its key, so the server accepts it.
    await context.addInitScript(() => {
      const subscription = {
        endpoint: 'https://push.example.org/send/screens',
        toJSON() {
          return {
            endpoint: this.endpoint,
            keys: {
              p256dh: 'BGsX0fLhLEJH-Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU',
              auth: '_ordMnz7uTCmrpBTeUV4Bw',
            },
          };
        },
        unsubscribe: async () => true,
      };
      PushManager.prototype.subscribe = async () => subscription as unknown as PushSubscription;
    });
    await page.reload();
    await page.getByRole('button', { name: 'Meldingen aanzetten' }).click();
    await expect(page.getByText('Meldingen staan aan')).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '05h-employee-notifications-on');
  }, lastPage);
});

test('05i: the e-mail address card: empty, invalid, waiting for the code, wrong code', async ({ browser }) => {
  await capture('05i', async () => {
    const admin = await getAdmin(browser);
    const { page } = track(await enrollEmployee(browser, admin.page, 'Rita Scherm', { geolocation: AT_SCHOOL }));
    // There is no SMTP server in CI: the channel is switched on in the database, the mail cannot be sent.
    await withDb((db) => db.query('UPDATE organisation_settings SET smtp_enabled = true'));
    try {
      await page.reload();
      const card = page.locator('#email-address');
      await expect(card.locator('#email-address-state')).toHaveText('Niet ingesteld', { timeout: PAGE_TIMEOUT });
      await shot(page, '05i-employee-email-none');
      await card.getByLabel('E-mailadres').fill('geen-adres');
      await card.getByRole('button', { name: 'Bewaren' }).click();
      await expect(card.getByText('Dit is geen geldig e-mailadres.')).toBeVisible();
      await shot(page, '05i-employee-email-invalid');
      await card.getByLabel('E-mailadres').fill('rita@example.org');
      await card.getByRole('button', { name: 'Bewaren' }).click();
      await expect(card.locator('#email-address-state')).toHaveText('Wacht op bevestiging: vul de code in');
      await shot(page, '05i-employee-email-pending');
      await card.getByLabel('Code uit de e-mail').fill('000000');
      await card.getByRole('button', { name: 'Bevestigen' }).click();
      await expect(card.getByText('Deze code klopt niet.')).toBeVisible();
      await shot(page, '05i-employee-email-wrong-code');
    } finally {
      await withDb((db) => db.query('UPDATE organisation_settings SET smtp_enabled = false'));
    }
  }, lastPage);
});

test('09b, 09c, 09d: a stop outside the zone, a too short explanation, a saved one', async ({ browser }) => {
  await capture('09b, 09c, 09d', async () => {
    const admin = await getAdmin(browser);
    const phone = track(await enrollEmployee(browser, admin.page, 'Karel Scherm', { geolocation: AT_SCHOOL }));
    const { page, context } = phone;
    await page.getByRole('button', { name: 'Start je dag' }).click();
    await expect(page.getByText(/Gestart om \d{2}:\d{2}/)).toBeVisible({ timeout: PAGE_TIMEOUT });
    await context.setGeolocation(FAR_AWAY);
    await page.getByRole('button', { name: 'Stop je dag' }).click();
    await expect(page.getByRole('heading', { name: 'Je bent niet op de vestiging' })).toBeVisible({
      timeout: PAGE_TIMEOUT,
    });
    await expect(page.getByText(/We hebben je stop toch bewaard om/)).toBeVisible();
    await shot(page, '09b-employee-out-of-zone-stop');
    await page.getByLabel('Wil je dit uitleggen? Dat hoeft niet.').fill('ok');
    await expect(page.getByText('Schrijf minstens 3 tekens.')).toBeVisible();
    await shot(page, '09d-employee-note-too-short');
    await page.getByLabel('Wil je dit uitleggen? Dat hoeft niet.').fill('Uitstap met de klas');
    await page.getByRole('button', { name: 'Uitleg bewaren' }).click();
    await expect(page.getByText('Je uitleg is bewaard.')).toBeVisible();
    await shot(page, '09c-employee-note-saved');
  }, lastPage);
});

test('39b: a stop later than the contract', async ({ browser }) => {
  await capture('39b', async () => {
    const admin = await getAdmin(browser);
    const name = 'Lars Scherm';
    const phone = track(await enrollEmployee(browser, admin.page, name, { geolocation: AT_SCHOOL }));
    await setTodayContract(admin.page, name, '0:30');
    // The day started three hours ago (not before midnight), in the zone.
    await withDb(async (db) => {
      const person = await lastEnrolledPerson(db);
      await db.query(
        `INSERT INTO time_event (person_id, kind, server_ts, site_id, zone_status, source)
         SELECT $1, 'start',
                GREATEST((date_trunc('day', now() AT TIME ZONE 'Europe/Brussels') AT TIME ZONE 'Europe/Brussels') + interval '1 minute',
                         now() - interval '3 hours'),
                site_id, 'in_zone', 'personal'
         FROM role_assignment WHERE person_id = $1 AND site_id IS NOT NULL LIMIT 1`,
        [person],
      );
    });
    const { page } = phone;
    await page.reload();
    await expect(page.getByRole('button', { name: 'Stop je dag' })).toBeVisible({ timeout: PAGE_TIMEOUT });
    await page.getByRole('button', { name: 'Stop je dag' }).click();
    await expect(page.getByRole('heading', { name: /^Je stopt .* later dan je contract$/ })).toBeVisible({
      timeout: PAGE_TIMEOUT,
    });
    await shot(page, '39b-employee-late-stop');
  }, lastPage);
});

test('39c: an early stop with its reason saved', async ({ browser }) => {
  await capture('39c', async () => {
    const admin = await getAdmin(browser);
    const name = 'Mona Scherm';
    const { page } = track(await enrollEmployee(browser, admin.page, name, { geolocation: AT_SCHOOL }));
    await setTodayContract(admin.page, name, '7:36');
    await page.reload();
    await startAndStopEarly(page);
    await page.getByLabel('Waarom? Dat hoeft niet.').fill('Dokter');
    await page.getByRole('button', { name: 'Reden bewaren' }).click();
    await expect(page.getByText('Je reden is bewaard.')).toBeVisible();
    await shot(page, '39c-employee-early-stop-saved');
  }, lastPage);
});

test('39d: out of the zone and early on one screen', async ({ browser }) => {
  await capture('39d', async () => {
    const admin = await getAdmin(browser);
    const name = 'Nele Scherm';
    const { page, context } = track(await enrollEmployee(browser, admin.page, name, { geolocation: FAR_AWAY }));
    await setTodayContract(admin.page, name, '7:36');
    await page.reload();
    await page.getByRole('button', { name: 'Start je dag' }).click();
    await expect(page.getByRole('heading', { name: 'Je bent niet op de vestiging' })).toBeVisible({
      timeout: PAGE_TIMEOUT,
    });
    await page.getByRole('button', { name: 'OK', exact: true }).click();
    await context.setGeolocation(FAR_AWAY);
    await page.getByRole('button', { name: 'Stop je dag' }).click();
    await expect(page.getByText(/^Je stopt .* vroeger dan je contract\.$/)).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '39d-employee-out-of-zone-and-early');
  }, lastPage);
});

async function startAndStopEarly(page: Device['page']) {
  await page.getByRole('button', { name: 'Start je dag' }).click();
  await expect(page.getByText(/Gestart om \d{2}:\d{2}/)).toBeVisible({ timeout: PAGE_TIMEOUT });
  await page.getByRole('button', { name: 'Stop je dag' }).click();
  await expect(page.getByRole('heading', { name: /^Je stopt .* vroeger dan je contract$/ })).toBeVisible({
    timeout: PAGE_TIMEOUT,
  });
}

test('54b: a coarse location on an iPhone', async ({ browser }) => {
  await capture('54b', async () => {
    const admin = await getAdmin(browser);
    const { page } = track(
      await enrollEmployee(browser, admin.page, 'Odette Scherm', {
        geolocation: { ...AT_SCHOOL, accuracy: 3000 },
        userAgent: IOS_SAFARI,
      }),
    );
    await page.getByRole('button', { name: 'Start je dag' }).click();
    await expect(page.getByRole('heading', { name: 'We weten niet waar je bent' })).toBeVisible({ timeout: 40_000 });
    await expect(page.getByText('Je locatie is maar tot op 3,0 km nauwkeurig.')).toBeVisible();
    await expect(page.getByText(/Exacte locatie/)).toBeVisible();
    await shot(page, '54b-employee-coarse-ios');
  }, lastPage);
});

test('08d, 08e, 08f, 08g: Mijn uren with a day off, last week and an empty week', async ({ browser }) => {
  await capture('08d, 08e, 08f, 08g', async () => {
    const admin = await getAdmin(browser);
    const { page } = track(await enrollEmployee(browser, admin.page, 'Piet Scherm', { geolocation: AT_SCHOOL }));
    await page.getByRole('button', { name: 'Start je dag' }).click();
    await expect(page.getByText(/Gestart om \d{2}:\d{2}/)).toBeVisible({ timeout: PAGE_TIMEOUT });
    await withDb(async (db) => {
      const person = await lastEnrolledPerson(db);
      // A finished day exactly a week ago, 08:00 to 16:00 in the organisation time zone.
      await db.query(
        `INSERT INTO time_event (person_id, kind, server_ts, site_id, zone_status, source)
         SELECT $1, e.kind,
                ((date_trunc('day', now() AT TIME ZONE 'Europe/Brussels') - interval '7 days') + e.at) AT TIME ZONE 'Europe/Brussels',
                r.site_id, 'in_zone', 'personal'
         FROM role_assignment r,
              (VALUES ('start', interval '8 hours'), ('stop', interval '16 hours')) AS e(kind, at)
         WHERE r.person_id = $1 AND r.site_id IS NOT NULL`,
        [person],
      );
    });
    await page.goto('/mijn-uren');
    await expect(page.getByRole('heading', { name: 'Deze week' })).toBeVisible({ timeout: PAGE_TIMEOUT });
    await shot(page, '08g-my-hours-running');

    // Today is a day off of the school.
    const dayOff = await withDb(async (db) => {
      const res = await db.query(
        `INSERT INTO day_off (site_id, first_day, last_day, label, created_by)
         SELECT r.site_id, (now() AT TIME ZONE 'Europe/Brussels')::date, (now() AT TIME ZONE 'Europe/Brussels')::date,
                'Studiedag', (SELECT person_id FROM role_assignment WHERE role = 'admin' LIMIT 1)
         FROM role_assignment r WHERE r.person_id = $1 AND r.site_id IS NOT NULL
         RETURNING id`,
        [await lastEnrolledPerson(db)],
      );
      return res.rows[0].id as string;
    });
    try {
      await page.reload();
      await expect(page.getByText('vrije dag')).toBeVisible({ timeout: PAGE_TIMEOUT });
      await shot(page, '08f-my-hours-day-off');
    } finally {
      await withDb((db) => db.query('DELETE FROM day_off WHERE id = $1', [dayOff]));
    }

    await page.getByRole('button', { name: 'Week ervoor' }).click();
    await expect(page.getByRole('heading', { name: 'Vorige week', exact: true })).toBeVisible();
    await expect(page.getByText(/08:00 – 16:00/)).toBeVisible();
    await shot(page, '08d-my-hours-previous-week');
    await page.getByRole('button', { name: 'Week ervoor' }).click();
    await expect(page.getByText('Geen uren in deze week.')).toBeVisible();
    await shot(page, '08e-my-hours-empty');
  }, lastPage);
});

test('64: an unknown address', async ({ browser }) => {
  await capture('64', async () => {
    const { page } = track(await newDevice(browser, { mobile: true }));
    await page.goto('/bestaat-niet');
    await page.waitForLoadState('networkidle');
    await shot(page, '64-not-found');
  }, lastPage);
});

// Last: it locks the code entry of this client for ten minutes.
