# Roadmap

The product is not finished yet; versions stay below 1.0 until it is. Items are not ordered by
priority. Design details live in `docs/plan.md`.

What shipped, per release, is in `CHANGELOG.md`.

## Planned

### Map of the registration location

Show staff where a flagged registration happened, while the coordinates still exist (31 days).
Options, from most to least private:

1. Distance and direction only ("340 m north of the site"), drawn as SVG: no third parties, fits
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
- **Campuses.** A campus is a site with its own coordinates and radius, and a person can be linked
  to several sites; the clock check uses all of them. Missing: grouping sites under one unit for
  overviews and cost centres.
- **Impersonation.** An admin acts as a person to see what they see: a separate session that
  expires after 30 minutes, needs a reason, audits every request with both ids, shows a banner
  ("<beheerder> is aangemeld als <naam> · loopt af om 14:30"), cannot change passkeys or roles and
  cannot target admins or HR. Identity stays decided on the server.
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

### Decided

- Clock notes stay out of the payroll export.
- Typed enrollment codes work for every device, as today.
- The second notification channel is Web Push (for installed apps).
- Sites are called "vestiging" everywhere; the word is fixed, not chosen per organisation.
- No regional-manager role: a site can have several managers and a manager several sites.
