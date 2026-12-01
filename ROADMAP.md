# Roadmap

The product is not finished yet; versions stay below 1.0 until it is. Items are not ordered by
priority. Details of what shipped live in `docs/plan.md`.

## Done in v0.0.1

- **Employee explanation for an out-of-zone start or stop.** Optional, encrypted, same day only, not
  after validation; shown to staff in scope on Vandaag and in the Uren day detail. Purged with the
  coordinates.
- **Automatic retention purge.** The server removes coordinates and clock notes after
  `location_retention_days` (default 31), daily, under an advisory lock; admins see the last run.
- **Typed enrollment code.** A 12-symbol code and a copy-link button next to the QR code, for devices
  that cannot scan it. Rate limited, stored as an HMAC, audited as link or code.
- **Clear export feedback.** Downloaden says why it is disabled, refuses zero-row exports and names
  the file and row count on success.

## Planned

### Acerta payroll profile

The shipped `acerta-kalender` profile is an inferred layout with a placeholder looncode. Needed from
Acerta or payroll: the import definition (separator, column order, date format) and the employer's
looncodes for presence and absences. Then add a custom profile through the app's profile screen.

### Map of the registration location

Show staff where a flagged registration happened, while the coordinates still exist (31 days).
Options, from most to least private:

1. Distance and direction only ("340 m north of the school"), drawn as SVG: no third parties, fits
   the current Content-Security-Policy (`img-src 'self'`).
2. Map tiles proxied and cached by the server, with OpenStreetMap attribution: a real map without the
   browser contacting a third party; respects the OSM tile usage policy only with caching.
3. A link that opens the coordinates on openstreetmap.org: cheapest, but sends the coordinates to a
   third party when used.

### To think through

The first organisation must be served well, but others must be able to adopt the app too. So
behaviour below is configurable per organisation, overridable per site where that makes sense, with
sensible defaults.

- **Correction history shows the original.** Time events are never changed or deleted (append-only
  triggers on `time_event`); a correction is a new row with a reason. The Uren day detail only says
  "tijd aangepast naar 08:00": it should say "08:12 aangepast naar 08:00", with the original visible
  next to the effective time and in the correction report. Small; may move into the core work.
- **Margin on start and stop.** Is 08:01-17:00 one minute short, or on time? The organisation picks
  a tolerance (for example 0, 1, 5 or 10 minutes), optionally per site, used for early/late signals
  and for day and week totals.
- **Reason for an early or late stop.** Outside the margin the employee gives a reason; the manager
  is told ("X left earlier/later, reason Y") in the app and through a second channel. Week and month
  totals must add up, and the manager can steer. Exceptions (school holidays, open days, individual
  agreements) are still to design.
- **Forgot to stop.** Notify the employee (and later the manager) when a day runs past the contract
  minutes (`work_schedule`) plus the margin. Web Push works for installed PWAs (Android; iOS 16.4+
  only when installed), otherwise e-mail.
- **Periodic follow-up.** An overview of too many and too few hours per person, weekly by default;
  frequency configurable per organisation, overridable per site.
- **Lock after export.** HR and admins can reopen a validated period even after it was exported
  (`reopen_period` in `crates/app/src/server/hours.rs` does not look at `export_batch`), which can
  leave payroll and the app disagreeing. Idea: an exported period is locked; unlocking is an
  exceptional admin action with a mandatory reason, audited, and marks the export as superseded.
- **Managers and sites.** No separate regional-manager role: a manager can already hold several
  sites, and a site several managers (`role_assignment` per person, role and site). Check the
  People screen and add browser tests for both cases.
- **Campuses.** A campus is a site with its own coordinates and radius, and a person can be linked
  to several sites; the clock check uses all of them. Missing: grouping sites under one unit for
  overviews and cost centres.
- **Impersonation.** An admin acts as a person to see what they see: a separate session that
  expires after 30 minutes, needs a reason, audits every request with both ids, shows a banner
  ("<beheerder> is aangemeld als <naam> · loopt af om 14:30"), cannot change passkeys or roles and
  cannot target admins or HR. Identity stays decided on the server.
- **Neutral terminology.** "School" appears throughout the UI strings
  (`crates/app/i18n/nl-BE/app.ftl`) and docs; companies need a neutral word or an organisation-chosen
  label for sites.
- **Employment declarations.** Some governments require the employer to declare the start and end of
  work, for example the Belgian Dimona (with its own type for flexi-jobs), usually filed by the
  payroll provider. Keep the core neutral (employment type per person, work periods, declaration
  status and reference) and add country-specific connectors behind the outbound-connector design
  (`docs/plan.md` §14). First: find out who files it today and what they need from us.
- **Install as an app.** We call `preventDefault()` on `beforeinstallprompt`
  (`crates/app/src/client/glue/platform.rs`), which hides Chrome's own install banner, and our
  install button only shows on the first welcome screen. Add a dismissible install hint while the app
  is not installed. Only Chrome on Android makes a real installed app (WebAPK); other Android
  browsers and every iPhone make a home-screen web app, which is all iOS allows.

### Open decisions

- Whether clock notes belong in the payroll export.
- Whether typed enrollment codes should be limited to staff devices.
- Which second notification channel: Web Push, e-mail, or both.
- Whether the site label becomes one neutral word or is chosen per organisation.
