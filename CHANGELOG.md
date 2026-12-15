# Changelog

All notable changes to this project are documented in this file. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). How releases are made:
[docs/releasing.md](docs/releasing.md).

## [Unreleased]

## [0.4.1] - 2026-12-15

### Fixed

- The day detail names the site where a start or stop was recorded ("Op de vestiging · naam"),
  with an "Andere vestiging" mark when it is not one of the person's own sites, so it no longer
  seems to contradict the hours overview.
- A start that was never stopped no longer counts as worked time until the next day: on a past
  day it counts nothing and stays reported as a missing stop, to be corrected.

## [0.4.0] - 2026-12-10

### Upgrade notes

- One migration runs at startup (catalogues of time kinds and activities, two flags on contract
  types); it is quick and adds no data.
- New `admin` commands `import-config` and `export-config` read and write the organisation file
  (TOML, example in `config/example/organisation.toml`). `seed-sites` keeps working and now uses
  the same import.
- Installed apps notice the new version by themselves and offer to reload.

### Added

- A notice when a newer version is running on the server, with a "Herladen" button; it checks
  when the app comes back to the foreground and about once a minute. Instellingen › Over shows the
  running version with links to the changelog and the source code.
- Employees can start and stop at any site of the organisation, whatever their steering group.
  Vandaag and Uren show the site, marked when it is not the person's default site.
- A manager reaches the employees of the steering groups they are responsible for: the whole
  person when every link of that person lies in those groups, otherwise only the days worked in
  them. Never other managers, HR or admins, and never themselves.
- The organisation as a TOML file: sites, site groups, steering groups, contract types, time kinds
  and activities are imported (with a dry run and a report, matched on stable keys, never deleted)
  and exported again for review and version control.
- Catalogues of time kinds (absence, overtime taken or accrued, planned extra work) and activities,
  each with an optional payroll code, kept by admins; contract types get the flags "clocks" and
  "accrues overtime". The screens follow in 0.5.0; API: `GET /api/catalogues/time-kinds`,
  `GET /api/catalogues/activities` and the admin routes under `/api/admin/catalogues/`.

### Changed

- Editing happens in a dialog in the middle of the screen instead of a side panel: people, a day
  in Uren, adding a person, reopening an exported period, sites, site groups, contract types,
  steering groups, days off, export profiles and API keys. Escape and a click next to the dialog
  ask first when something is unsaved; on a phone the dialog fills the screen.

### Fixed

- Opvolging no longer counts contract days from before a person was added as missing hours.
- Making an HR member or an admin an employee or a manager asks for the site in the same step
  instead of failing with "invalid input".

## [0.3.3] - 2026-12-09

### Fixed

- A selected or hovered row in a list stays inside the card's rounded corners.
- The person panel lines up with the list next to it and has the same look as the other cards.
- Secondary lines in lists (addresses, details) are no longer bold.
- The manager label stays visible on a selected person.
- "Zeker?" is centred on its Ja and Nee buttons; the red confirm button has readable text in
  every theme.
- Typed input in Instellingen is no longer lost without a question: switching sections or the
  Mensen tabs asks first, for every settings form.

## [0.3.2] - 2026-12-09

### Fixed

- Dropdowns show a chevron icon again, in the theme's colour for light and dark, instead of the
  filled triangle 0.3.1 drew.

## [0.3.1] - 2026-12-09

### Fixed

- Dropdowns, time and date fields keep their arrow, clock or calendar icon as far from the right
  edge as from the top and bottom, instead of against the border or too far in.

## [0.3.0] - 2026-12-09

### Upgrade notes

- Four migrations run at startup (personal break, steering groups, steering group on export
  batches, steering group managers); all are quick.
- The shipped `generic-csv` and `generic-xlsx` export profiles end with two new columns
  (`steering_group_code`, `steering_group_name`). Payroll imports that read these files by column
  position should be checked; `verify` reports older batches of these profiles as changed.
- Installed apps load the new version on their next start; a staff screen left open from before
  the upgrade must be reloaded before saving a contract.

### Added

- Managers per steering group: HR and admins make a manager responsible for steering groups in the
  person panel ("Verantwoordelijke van sturingsgroepen"). That manager sees and checks (with a
  reason, never their own hours) the days of those groups on every school, in Uren under the chip
  group "Sturingsgroepen" and in the day panel; validation stays per school. A school's manager
  also keeps the days that were worked at their school when the person's link with it ends. This
  never gives devices, deactivating, schools, contract, messages or Vandaag for those people.
  Mensen lists them read only and has a steering group filter. API: `POST
  /api/hours/overview/steering-group`, `/api/staff/people/managed-steering-groups` (and `/set`).

- Steering groups ("sturingsgroepen"): admins keep a list under Instellingen › Sturingsgroepen
  (code of 1 to 20 letters, digits or `-`, and a name), and HR and admins link a person to one in
  the person panel: a default and, per school, an own group. A link starts today or on a chosen
  date and never rewrites a past day; a change that reaches into validated days is refused. The
  links themselves change no access. The API shows them (`steering_groups` in
  `GET /api/v1/people`), sets them (`steering_group` and `site_steering_groups` in `PUT
  /api/v1/people/{external_id}`) and lists the groups (`GET /api/v1/steering-groups`).
- The steering group of each day: Uren shows a neutral chip with the code on every day (the
  name as its title). A day belongs to the group of the school where it started (a day without
  registrations to the person's default), whoever looks. Exports can have the columns
  `steering_group_code` and `steering_group_name` (also per period, then one line per person and
  group; the shipped `generic-csv` and `generic-xlsx` profiles end with them, so `verify` is false
  for their older batches), and HR and admins can export per steering group under Export ›
  Sturingsgroepen: only the days of those groups, each validated by every school worked at
  that day.
  From the day the organisation first links anybody, a day without any link blocks such an export
  and any export with a steering group column (a person put in no group on purpose does not); a
  preview of another profile only counts the days without group. An export per group without rows
  is refused (`409 empty_export` in the API). The
  history names the groups of a batch. API v1: `steering_group` on the days of `GET /hours` and
  `?steering_groups=1111,2222` on `GET /exports/{profile}` (not for keys restricted to sites).
- A personal fixed break per weekday: in the Contract block of a person, HR and admins can give
  each weekday its own break (for example 0:15 on Monday, none on Wednesday). A day left empty
  keeps following the break of the school, which also keeps deciding after how many hours a break
  is deducted. Vandaag, Uren, Mijn uren, the early and late stop, the forgotten stop and the export
  all use it.

### Changed

- CI tests the same code once: a push to `main` no longer runs the CI workflow next to the
  release workflow, and the release skips the gates when the merged code is exactly what its pull
  request already passed. Release pull requests use a `wip/release-X.Y.Z` branch, because a
  `release/...` branch starts the release workflow before the merge.

### Fixed

- Settings, E-mail: "Vervangen" and "Verwijderen" under the stored password sit on one line
  instead of two buttons stacked with a large gap.
- Clocking on a phone waits up to 10 seconds for an accurate location instead of taking the first,
  often coarse, reading (an iPhone with "Exacte locatie" off gave 1 to 9 km and a "Locatie
  onzeker" flag), and a reading that stays too coarse now says so, with how to switch on the exact
  location.

## [0.2.1] - 2026-12-08

### Added

- Managers get a notice "Nog niet gestopt" when somebody of their school is still at work 30
  minutes after that person's own "Nog aan het werk?" reminder went out (for somebody who cannot
  get notices: 30 minutes after it would have been due). It is sent once per open start to the
  managers of the school that decides the day, by Web Push or, without a subscription, by
  e-mail. A notice that would fall due after 23:30 is not sent.
- The manager screens warn before unsaved changes are lost: typing a correction or a reason on
  "Uren", or a contract or payroll number in the people panel, and then switching tab, person,
  day or closing the panel asks to discard or keep editing, and leaving or reloading the page
  shows the browser's own warning.
- A person that was added or linked by mistake can be removed ("Verwijderen" in the people panel),
  with their roles, school links and devices. This only works while the person has no history at
  all: no registrations, corrections, messages, exports or audit entries, and no exported or
  validated period of their school that covers them. Otherwise the panel says so and the person
  is deactivated instead; history is never wiped. Removing someone with a device or a staff role
  asks for a recent passkey check, and every removal is written to the audit log.

### Changed

- E-mail: the SMTP server is tried on every address its name resolves to (at most 4, 5 seconds
  each) when no connection can be made, never again once the server answered, so no duplicate
  mails. A refused recipient (RCPT TO, or a full mailbox after the message) now drops only that
  notice and a temporary answer about one recipient is tried again later without stopping the
  run, while a refused login, sender or policy stops it. The log warns when a run's recipients
  are all refused.
  The operator guide explains SMTP relays for providers that switch off password login.
- Settings, E-mail: the stored password shows on one line with its lock, the replace and
  remove buttons sit under it, and removing it can be undone with "Wachtwoord toch houden".
- Removing the link of a person with a school now asks for confirmation first, naming the school.
- Contract hours accept digits only: `0830` or `736` are read as 8:30 and 7:36, and the field
  shows them that way once it is left.
- The start/stop screen now shows what is happening after a tap ("Locatie zoeken…", then
  "Registreren…") instead of only a spinner.
- The employee screen fetches the day again when the app comes back to the foreground and every
  two minutes while it is open, so a start made on another device or while the phone was locked
  shows without reloading. The manager overview "Vandaag" and its signal badge refresh every
  minute and when the tab returns to the foreground, without a loading flash.

## [0.2.0] - 2026-12-08

### Upgrade notes

Twelve database migrations run by themselves at startup. Web Push is optional: to switch it on, set
`VAPID_KEY_FILE` and `VAPID_SUBJECT` (both or neither), with the key file made by
`admin generate-vapid-key` (mode 0600); see `docs/operations.md`. E-mail notices are optional and
configured by an admin in the app (Instellingen > E-mail), not through environment variables. After
`admin rotate-key`, the stored SMTP user name and password are re-encrypted with the new key.

### Added

- Optional e-mail channel for notifications: an admin switches it on in Instellingen > E-mail
  ("Meldingen ook per e-mail versturen", default off) and gives the SMTP server (host, port,
  STARTTLS, TLS or, for a server on the same machine only, none), user name, password, sender
  address and sender name. The password is stored encrypted and never shown again ("Wachtwoord
  ingesteld", with "Wachtwoord vervangen"); "Testmail sturen" sends to the admin's own address.
  The notices that already go by Web Push (forgot to stop, early or late stop, closed follow-up
  period) then also go, as a short plain-text mail with a link to the app, to people who have no
  Web Push subscription and an e-mail address, which everybody sets themselves under "Meldingen"
  (start screen, or Instellingen > Mijn toestellen). Each notice is still claimed first, so it goes
  at most once, by one channel. Without Web Push configured the e-mail channel works on its own.
  An address is only used once its owner confirmed it with a 6-digit code mailed to it (30
  minutes, 5 tries, 3 codes a day); the card shows "Niet ingesteld", "Wacht op bevestiging" or
  "Bevestigd". A mail the server refuses for good is not retried every run, a slow or dead mail
  server cannot hold up push notices, the test mail is limited to one per 30 seconds, and server
  names that lead to this machine or the metadata address are refused.
  Addresses stored before this are not confirmed: those people enter their address again.
  Only a rejection of the recipient (550, 551, 553) drops a notice; a refused login or sender, a
  TLS error or a wrong server name releases it for the next run and stops mail for that run. The
  connection goes to the address that was checked (no DNS rebinding), with the certificate checked
  against the server name.
  No choice per person yet (comes with the settings cascade). New migration `email_channel`;
  sending uses `lettre` over rustls.
- Where a flagged registration happened: in the Uren day panel, a start or stop outside the zone or
  with poor accuracy shows distance and direction from its site ("340 m ten noorden van ... (straal
  150 m, nauwkeurigheid 25 m)") with a small inline drawing. The server works it out from the
  encrypted coordinates and sends no coordinates; after the purge the panel says the location was
  erased.
- Groups of sites ("Groepen van vestigingen"): an admin can collect sites in a group, for example
  the campuses of one school or a region, in Instellingen > Vestigingen > Groepen (name, optional
  "Kostenplaats", rename, delete only when empty) and puts a site in a group in the site editor
  ("Groep"). Vandaag, Uren and Export can be filtered by "Groep: ..."; the filter only ever covers
  the sites in the caller's scope, so a manager of one campus sees only that campus. The export
  profiles get the fields `group_name` and `group_cost_centre`; the shipped `generic-csv` and
  `generic-xlsx` profiles end with these two columns (empty without a group), and API v1
  `GET /periods` returns them per site. Every change is in the audit log. New migration
  `site_group`.
- Impersonation (view-only): an admin can look along as an active employee or manager to help them,
  from the person's panel in Mensen ("Meekijken als ..."), after a reason (5 to 500 characters) and
  a passkey check. The app then shows what that person sees, with a banner ("... kijkt mee als ...
  · loopt af om ...") and a button "Stoppen met meekijken". It ends after 30 minutes, when the admin
  stops or signs out. Nothing can be changed meanwhile: the server refuses every call that is not a
  listed read with a 403, and the START/STOP button is disabled. HR, admins, the admin themselves and
  inactive people cannot be looked along as. Every start, end and request is in the audit log (ids
  and function names only); the reason is stored encrypted. New migration `impersonation`.
- Web Push, first use: "forgot to stop". An employee can switch on notifications on the start
  screen ("Meldingen aanzetten", on iPhone only after installing the app). Someone whose day is
  still open gets "Nog aan het werk?" once that day, when the worked time reaches the contract plus
  the margin plus 30 minutes, or when "Niet gestopt na" is reached (days off and no contract time
  only use the second). The channel is generic (subscriptions, sender, scheduler) for later
  notices. It stays off until `VAPID_KEY_FILE` and `VAPID_SUBJECT` are set; `admin
  generate-vapid-key` makes the key. Endpoint and keys are stored encrypted; see
  `docs/operations.md`. New migration `web_push`.
- Web Push for managers. Managers, HR and admins can switch on notifications in Instellingen, Mijn
  toestellen (same card, same subscription as an employee's). A manager gets "Vroeger gestopt" or
  "Later gestopt" about 10 minutes after somebody of the school that decides the day stopped outside
  the margin, with "Er is een reden." when the employee gave one (never the reason itself), and
  "Opvolging klaar" on the first morning after a follow-up period closed when people of their
  schools are outside the margin (HR: of all schools); the notice opens Uren, Opvolging
  (`/beheer/uren?tab=opvolging`). One switch per person; the card text follows the role, and an
  admin without manager or HR role gets no card. New migration `push_event_notice`.
- Periodic follow-up: under Uren a third tab "Opvolging" lists, for the last closed period, who
  worked too many ("Te veel") and too few ("Te weinig") hours against the contract (after the
  margin per day, days off count as 0), largest difference first, with buttons to go back one
  period at a time and the usual school filter. The frequency is weekly by default, every two
  weeks or monthly, set per organisation under Instellingen, Organisatie ("Opvolging") and
  overridable per school. No push or e-mail yet. New migration `follow_up`.
- Days off: under Instellingen, Vrije dagen, an admin adds school holidays, public holidays or
  closed days for the whole organisation or one school (dates, label). On such a day the contract
  counts as 0: no "Geen start", no negative difference and no early or late stop; worked hours stay
  exact and still show, and the payroll export has no scheduled minutes. Uren shows a "Vrije dag"
  chip, Vandaag no longer lists the people it covers as not started, Mijn uren marks the day. For a
  person at several schools the school of the day's first registration decides, otherwise the day
  is off only when it is off at all their schools. New migration `days_off`.
- Reason for an early or late stop: when an employee with contract time stops outside the margin
  on the daily difference (worked time so far, breaks deducted, against that weekday's contract),
  the stop is recorded as usual and the screen says "Je stopt 25 min vroeger dan je contract" (or
  later) with an optional "Waarom? Dat hoeft niet." field. The reason is stored like a clock note
  (encrypted, same day only, not after validation, purged with the coordinates); one note per
  event, so an early stop outside the zone shows one combined screen. Managers in scope see a chip
  ("25 min vroeger gestopt") and the reason on Vandaag and in the day detail of Uren. No new
  migration.
- Margin on the daily difference: the organisation sets a tolerance in minutes (0 to 60, default
  0) under Instellingen, Organisatie, and a school may override it ("Zoals de organisatie" when
  empty). A day that deviates from the contract by that many minutes or fewer counts as on time in
  the "Verschil" of Uren and Mijn uren, including the person, week and period totals. Gewerkte
  uren, registered times and the payroll export stay exact. For a person at several schools the
  school of the day's first registration applies, otherwise the largest margin of their schools.
  New migration `difference_margin`.
- Lock after export: a period that was exported can no longer be reopened by HR. An admin can still
  do it ("Toch heropenen" in Uren), with a mandatory reason. The overlapping exports are marked as
  superseded, shown as "Vervangen" with the time and the reason in the export history. The reason
  is stored encrypted; the audit log records `export_batch.superseded` without it. New migration
  `export_batch_supersession`.
- Settings, Export: admins can start a new export profile from scratch and load its TOML from a
  file, next to copying a shipped profile.
- API: `GET`, `POST` and `PUT /api/v1/export-profiles` to list, create and update export profiles,
  with the new key scope `export-profiles:write`.

### Changed

- The install hint on the employee home is hidden while an admin looks along.
- Reopening an exported period through `POST /api/hours/reopen` now answers `409 period exported`
  (details: the exports); `POST /api/hours/reopen-exported` is the admin-only way.
- An export now takes the validation lock of every site while it renders, so a batch never records
  a period that was reopened a moment before; validating or reopening hours waits for a running
  export. A reopen also checks the exports of the whole validation it reopens, and of the sites
  outside an export's selection whose days it used.
- Settings, Export and the export screen show the shipped export profiles, and the problems found
  in a profile, in Flemish.
- The UI says "vestiging" instead of "school", so organisations other than schools can use the app.

## [0.1.0] - 2026-12-07

### Upgrade notes

Three database migrations (messages, contract types, signal settings) run by themselves at startup;
no new environment variables. Message texts are kept for 365 days by default
(`message_retention_days`) and removed by the same daily purge as the coordinates.

The shipped `acerta-kalender` export profile is removed: define a payroll provider's layout as a
custom export profile. API callers that used `acerta-kalender` switch to that profile's uuid.

### Added

- Messages from staff to employees: managers write to people or a school of their own, HR and
  admins to anyone. Employees see unread messages as cards on their day screen and mark them read;
  the text is encrypted.
- Contract types per person, configured per organisation under Instellingen, available as the
  `contract_type` field in export profiles and in `GET /api/v1/people`.
- "Mijn uren": every signed-in person sees their own hours of this week and the three weeks before.
- Signals for missing registrations ("Geen start sinds", "Niet gestopt") on Vandaag and in Uren,
  with a count on the Vandaag tab. Set per organisation, overridable or switched off per school.
- The correction history shows the original time next to the corrected one.
- The app install is offered again on the employee's home screen after onboarding.
- `blank` export column: always empty, for fixed-position layouts.
- Continuous integration on GitHub Actions (formatting, lints, tests and browser tests on every
  pull request), and container images on `ghcr.io/edugolo/tijdsregistratie` for every release tag.

### Removed

- The shipped `acerta-kalender` export profile; payroll provider layouts are custom profiles.

### Fixed

- HR can change contract minutes and payroll numbers only of people they manage.
- A correction to the minute the event already has is refused with a clear reason, and corrections
  made at the same time are ordered reliably.
- A newly added school can be chosen right away when adding a person.

## [0.0.1] - 2026-11-25

First tagged version. The core it builds on (clocking with a location check, enrollment with
passkeys, roles, hours, corrections, period validation, payroll export and the API) is described in
[docs/plan.md](docs/plan.md).

### Added

- Employees can explain a start or stop outside the zone. The note is optional, encrypted, only
  possible on the same day and before validation, and removed together with the coordinates.
- Automatic retention purge: coordinates and clock notes are removed after
  `location_retention_days` (default 31); admins see when it last ran.
- Typed enrollment code and a copy-link button next to the QR code, for devices that cannot scan it.
- Clearer export feedback: why downloading is disabled, no empty exports, and the file name and
  row count after a download.

[Unreleased]: https://github.com/edugolo/tijdsregistratie/compare/v0.3.3...HEAD
[0.3.3]: https://github.com/edugolo/tijdsregistratie/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/edugolo/tijdsregistratie/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/edugolo/tijdsregistratie/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/edugolo/tijdsregistratie/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/edugolo/tijdsregistratie/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/edugolo/tijdsregistratie/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/edugolo/tijdsregistratie/compare/v0.0.1...v0.1.0
[0.0.1]: https://github.com/edugolo/tijdsregistratie/releases/tag/v0.0.1
