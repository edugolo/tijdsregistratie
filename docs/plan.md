# Tijdsregistratie — plan (v0.4)

Open-source time registration for organisations with multiple sites (built for schools and school groups, usable by any organisation; the UI says "vestiging"). Built for the Belgian
obligation of objective, reliable and accessible working-time registration (expected from
1 January 2027, transition until 1 April 2027). Designs: `docs/design/`.

## 1. Principles

- **Super simple for the employee.** Start or stop in at most 2–3 taps, under 10 seconds. Big
  buttons, very simple language, no technical words. Many users have low digital skills or another
  home language.
- **Self-hosted, one deployment per organisation.** Data stays with the organisation; each deployment has
  its own domain. Shipped as a container image plus a compose file (app + PostgreSQL).
- **Everything organisation-specific is configuration**: name, logo, colours, sites, break rules,
  retention periods, zone policy. No organisation names or ids in code.
- **No external identity provider required.** Everyone (employees, managers, admins) logs in with
  a passkey. Roles live in the app.
- **A stolen database is useless.** Personal data is encrypted at the application level with a key
  that never lives in the database (§6).
- **Modular.** Core (time registration, location, roles) stays stable; later modules (corrections,
  validation, payroll export, absence, training) are added without rebuilding the core.
- **Licence:** MIT (`LICENSE`). Repository: GitHub `edugolo/tijdsregistratie`.

## 2. Scope

### Version 1

Employee:
1. One-time enrollment in person with their manager (QR code), install the PWA, create a passkey.
2. Log in with the passkey (face, fingerprint or device PIN).
3. Accept location once.
4. Start / stop with one big button. Fixed breaks are deducted automatically, not clocked.

Manager (scoped to their own site or sites):
1. "Mijn team": add / deactivate employees, link a device (QR), revoke a device.
2. Today's status per employee: started, stopped, not started, out of zone.

Admin (whole organisation):
1. Sites: name, address, coordinates, radius, break rule.
2. People and roles: make someone manager of one or more sites, or admin.
3. Same team screens as a manager, for every site.

First-run setup (onboarding) in the web app, see §2.1. The admin CLI `bootstrap-admin` stays as a
fallback (lost admin passkeys, headless installs).

### 2.1 First-run setup

When the database has no active admin, the app is in **setup mode**: every route redirects to
`/setup`. Nobody else can use the app until setup is finished.

- **Protection:** at startup in setup mode the server generates a one-time setup code (random,
  stored hashed, valid until setup completes or the server restarts) and writes it to the server log
  (`Setup code: …`); `admin setup-code` prints a fresh one. The first step asks for this code, so a
  stranger who reaches the URL first cannot claim the installation.
- **Steps** (one question per screen, can go back):
  1. S1 Welkom + setup code.
  2. S2 Organisatie: name (e.g. a group or a single organisation), short name for the app header, brand colour
     (preset swatches + custom), optional logo upload (PNG/SVG, max 512 KB), time zone
     (default Europe/Brussels).
  3. S3 Eerste vestiging (site): name, address, location by "Gebruik mijn huidige locatie" (stand at the
     vestiging) or entering coordinates, radius (default 150 m), fixed break (default 30 min after 6 h).
     More sites later in A1.
  4. S4 Jij: your name. You become admin (and optionally manager of the first site).
  5. S5 Maak je sleutel aan: passkey registration on this device; the setup code is consumed in the
     same transaction that creates the admin, so setup can only complete once.
  6. S6 Klaar: next steps (add managers, add employees, link devices) with links to A2 / M1.
- Afterwards, admins edit the same organisation fields in **A0 Organisatie** (settings screen).
- Address search is optional: the server queries a Nominatim-compatible geocoder (`GEOCODER_URL`, default the public OpenStreetMap instance, `off` disables it), admin-only (and during setup after a valid setup code), globally limited to 1 request/s with a 24 h cache. A school address is not personal data; no API keys. See `docs/operations.md`.

### Next (needed for legal compliance, after version 1)

Corrections with a mandatory reason and audit trail, validation by the manager before export,
payroll export (registered time or contract time; generic CSV/Excel exporters), contract hours per
employee, contract types, internal messages visible on login, signals for missing registrations.

### Later

Absence, leave and attests; replacement signals; training counters; kiosk mode (shared tablet per
site); optional OIDC login for managers (identity only, roles stay in the app).

## 3. Stack

| Concern | Choice |
|---|---|
| App | Rust, Dioxus fullstack (web target: WASM client + axum server, server functions), `dioxus` 0.7.x stable |
| DB | PostgreSQL + `sqlx`, migrations in `migrations/`, offline query metadata committed |
| Passkeys | `webauthn-rs` 0.6.x on the server; `navigator.credentials` via `web-sys` / small JS glue |
| Sessions | `tower-sessions` with a PostgreSQL store; HTTP-only, Secure, SameSite=Lax cookies |
| Encryption | RustCrypto `chacha20poly1305` (XChaCha20-Poly1305) + `hmac`/`sha2` for blind indexes |
| Location | browser Geolocation API via `web-sys`; zone check on the server |
| PWA | hand-written `manifest.webmanifest` + service worker in `public/` |
| Theme | Material 3 `SchemeFidelity` from the brand colour (`crates/theme`, crate `material-colors`), served as `/theme.css`; light/dark/system per device (DESIGN.md section 4) |

Exact versions are pinned in `Cargo.toml`.

i18n: i18n-embed + `fl!`. Messages live in `crates/app/i18n/<locale>/app.ftl`; add a language by adding `i18n/<locale>/app.ftl`. nl-BE is the fallback.

## 4. Identity and roles

### 4.1 One login method for everyone: passkeys

- A person is enrolled **once, in person**, by someone who knows them: a manager for employees, an
  admin for managers, the CLI for the first admin.
- The enroller taps "Koppel toestel" → the server creates an enrollment token: 256-bit random,
  stored hashed, **15 minutes valid, single use, bound to one person**, `issued_by` recorded.
- The enroller's screen shows a QR code with `https://<domain>/koppel#<token>` (fragment: never sent to servers or proxies). The person scans it
  with their own phone, installs the PWA and registers a passkey (user verification required,
  resident key preferred so login is discoverable).
- The enroller's screen polls and switches to "Gekoppeld".
- Login: discoverable passkey authentication, one tap.
- Sessions: employees 90 days sliding; managers and admins one working day (max 12 h).
- New or lost phone: same flow; managers and admins can revoke passkeys.
- Devices: employees have exactly one device (a new enrollment revokes the previous passkey in the
  same transaction). Managers, HR and admins may link several (phone and desktop): enrolling adds a
  passkey, each can be revoked on its own (only its sessions end; the last working admin passkey
  stays), and staff link another device for themselves under Instellingen, "Mijn toestellen".
- WebAuthn user handle is a random id, never the name. The display name is sent to the
  authenticator (it lives on the person's own device) but never stored in plaintext on the server.

### 4.2 Roles

- `role_assignment(person_id, role, site_id)`: `employee` at a site, `manager` of a site,
  `hr` (personeelsdienst) and `admin` of the organisation (site null).
- A person can have several roles (a manager who also clocks their own time).
- There is no regional-manager role (decided 2026-12-07): a site can have several managers and a
  manager can manage several sites. The scope is rebuilt from `role_assignment` on every request,
  so removing a site takes effect at once.
- Employee: own events only. Manager: people and events of their own sites only. Admin: everything.
- HR (personeelsdienst), decided 2026-11-24: sees Vandaag and Mensen for all sites, and (when built)
  views, corrects and exports hours for all sites; adds people and links devices for employees and
  managers at any site; cannot grant the admin or HR role, cannot change settings, sites or branding.
  Only admins grant admin/HR.
  Implementation: HR may set a person's role between employee and manager and their sites, link and
  revoke devices and deactivate, but not for people who hold the admin or HR role (those are
  view-only for HR). Settings, sites, branding and geocoding stay admin only; HR only gets
  "Weergave" under Instellingen. HR does not count as a working admin for the lockout protection.
  The scope is `StaffScope { kind: Admin | Hr | Manager, site_ids, steering_group_ids }` with `can_view_all_sites()`,
  `can_manage_settings()` and `can_grant_role(role)`; future hour views and exports for all sites
  check `can_view_all_sites()`.
- Removing a person (decided 2026-12-08): `delete_person` deletes a person that was added or linked
  by mistake, with their setup rows only (role assignments and site links, enrollment tokens and
  codes, passkeys, push subscriptions, work schedule, e-mail check), in one transaction under the
  admin-change lock, with the same scope checks as deactivating, plus a recent passkey check when
  the person is staff or has a device; not yourself, not the last working admin. Everything else that refers to a person is history (time events, notes,
  corrections, validations, messages, exports, API keys, days off, impersonation, event notices):
  the foreign key refuses the delete and the answer is 409, so a table added later can never be
  wiped by accident. Two kinds of history have no foreign key and are checked explicitly: audit
  rows with the person as actor, and an exported batch or active validation of one of their
  schools that ends on or after the day they were created (such a period lists them). The
  person is then deactivated instead. The audit row `person.deleted`
  holds ids only (audit_log has no foreign key to person). Unlinking a school asks first.
- Every server function checks scope on the server.
- Every manager/admin mutation writes an audit row (who, what, when; ids only, no plaintext personal data).
  Role and site changes record the new role (`role:<name>`) and the added/removed site ids
  (`added:<id>`, `removed:<id>`) in `changed_fields`.
- Role and site changes re-read the target and re-check the permission inside the transaction,
  under the admin-change lock; nobody is left without a role (employee and manager need a site);
  people are only added to active sites.

## 5. Location control

- Read at start/stop: `watchPosition({ enableHighAccuracy: true, timeout: 10000, maximumAge: 0 })`
  for at most 10 s. The reading with the smallest accuracy radius is kept; the wait ends at once
  at an accuracy of 100 m or better, or when permission is refused, and otherwise sends the best
  reading seen at 10 s. The first reading on a phone is often coarse (an iPhone with "Exacte
  locatie" off reports 1 to 9 km), so one reading is not enough. The watch is always cleared
  and nothing runs in between: no tracking.
- When the zone status is `uncertain` the employee sees the accuracy ("Je locatie is maar tot op
  3,0 km nauwkeurig.") and how to fix it: on an iPhone "Zet ‘Exacte locatie’ aan" under
  Instellingen > Privacy en beveiliging > Locatievoorzieningen > Safari-websites (the app on the
  home screen uses the same entry), elsewhere "Geef je browser toegang tot je exacte locatie".
  The `block` policy refusal (`clock-uncertain`) carries the same guidance. The zone rule and its
  thresholds are unchanged.
- The server computes the haversine distance to each site the person is linked to and sets
  `zone_status`: `in_zone` | `out_of_zone` | `uncertain` (accuracy worse than threshold) |
  `no_location` (denied or timeout).
- Default policy is **flag, not block**: the event is always stored, the employee sees a
  plain-language warning, the manager sees the flag. A `block` policy per site is possible later.
- The server timestamp is authoritative; the client timestamp is kept to detect offline delay.
- Known limit: browser location can be spoofed. Combined with manager review, clocking from home does
  not go unnoticed, which is the goal.
- GDPR: one explanation screen before the browser prompt; coordinates are encrypted (§6) and purged
  after a configurable period (default 31 days), keeping only `site_id` + `zone_status`.

## 6. Encryption of personal data

Goal: a leaked database dump or backup, or an SQL-injection read, yields no usable personal data.

- **What is encrypted:** names, e-mail (if any), free-text notes, coordinates (lat/lng/accuracy),
  and any future personal field (correction reasons, messages, attests).
- **What stays plaintext:** random ids, timestamps, enum values (`kind`, `zone_status`), site ids.
  Without the key these only say "some id started at 07:42 at site 3".
- **Algorithm:** XChaCha20-Poly1305 per field. Stored as `bytea`:
  `key_version (1 byte) || nonce (24 bytes) || ciphertext+tag`.
  Associated data = `table || column || row id`, so a ciphertext cannot be moved to another row or column.
- **Key:** 256-bit data key loaded at startup from a file or environment variable, never stored in the
  database or in the same backup as the database. Multiple key versions are supported for rotation
  (`admin rotate-key` re-encrypts in batches).
- **Lookups:** names are never queried in SQL. Lists are decrypted in the app and sorted in memory
  (fine for hundreds of people). If an exact lookup is ever needed, a blind index
  (HMAC-SHA256 with a separate key) is added for that field.
- **Type safety:** an `Encrypted<T>` wrapper type; repository functions only accept or return
  decrypted values through a `Crypto` service, so plaintext cannot be written by accident.
- **Honest limits (document in README):** this protects against database and backup leaks, not
  against a full compromise of the running app server (the key is in its memory). Losing the key
  means losing the data: operators must back up the key separately.
- Logs never contain decrypted personal data.

## 7. PWA ("real app" install)

- `manifest.webmanifest`: `id`, `name`, `short_name`, `start_url`, `scope`, `display: "standalone"`,
  192/512 px icons + `maskable`, `theme_color`, `background_color`, `lang`.
- Service worker: cache app shell + WASM; network-first for server functions.
- Android: Chrome installs a WebAPK; capture `beforeinstallprompt` → own "Installeer de app" button.
- iOS: no install prompt; detect Safari + not standalone → 3-step "Deel → Zet op beginscherm" screen.
- After enrollment the offer returns on E4 and E7 as a dismissible hint when the app is not installed
  and the browser can install (captured prompt, or iOS Safari); "Niet nu" hides it for 30 days per device.
- Offline clocking: action queued in IndexedDB with client timestamp + location, sent on reconnect;
  UI shows "Bewaard, wordt verstuurd".
- **Passkeys are bound to the domain (RP ID).** The domain must be final before real enrollment;
  changing it invalidates all passkeys. Documented prominently for operators.

## 8. Screens

Employee: E1 welcome/install, E1b iPhone steps, E2 create passkey, E3 location explanation, E4 START,
E5 started/STOP, E6 out of zone, E7 day summary, E8 passkey login, E9 own hours ("Mijn uren").
Manager: M1 Mijn team (add employee, link device, status today), M2 QR code (countdown, switches to
"Gekoppeld").
Admin: A0 organisation settings (name, short name, colour, logo, time zone), A1 sites, A2 people
and roles (assign manager to sites).
Setup: S1–S6 first-run wizard (§2.1).
UI strings in one i18n module: nl-BE first, fr-BE and en next.

## 9. Data model (version 1)

Encrypted columns marked 🔒.

- `organisation_settings` — single row: display name, short name, brand colour, logo (bytea, nullable),
  time zone, retention days (`location_retention_days` for coordinates and clock notes,
  `message_retention_days` for message bodies), zone defaults, setup_completed_at, signal settings
  (`missing_start_after` time of day, NULL = off; `missing_stop_after_minutes`), and
  `difference_margin_minutes` (0 to 60, default 0), and `follow_up_period` (`week` default,
  `two_weeks`, `month`)
- `setup_code` — code_hash, created_at, used_at (only while in setup mode)
- `site` — id, name, address 🔒, lat, lng, radius_m, break_minutes, zone_policy, active, cost_centre (plain text),
  optional signal overrides `missing_start_after` and `missing_stop_after_minutes`, and an optional
  `difference_margin_minutes` (0 to 60) and `follow_up_period`; NULL = as the organisation
  *(site location is not personal data and is needed in plaintext for the zone check)*;
  `group_id` (nullable, references `site_group`, `ON DELETE RESTRICT`): a site is in at most one group
- `site_group` — id, name (unique without regard to case), cost_centre (plain text, optional),
  created_at. Organisation configuration, plaintext like a site name; see "Groups of sites".
- `person` — id, webauthn_user_handle, display_name 🔒, email 🔒, payroll_number 🔒 (+ blind index
  `payroll_number_index`, unique when present, for API lookups), contract_type_id (an id, plain), active,
  created_by, created_at
- `role_assignment` — person_id, role, site_id (nullable), created_by, created_at (for a site role: when
  and by whom the person joined the site; a change between employee and manager at the same site keeps
  both, and when someone holds both roles there the row that stays takes the earlier start and by whom
  the person was added then, so site messages from before a promotion still reach them; the role change
  itself is only in `audit_log`)
- `enrollment_token` — token_hash, person_id, issued_by, expires_at, used_at
- `passkey` — id, person_id, credential (JSONB), label (coarse device description from the User-Agent, max 60 chars), created_at, last_used_at, revoked_at, revoked_by
- `session` — managed by the `tower-sessions` store
- `time_event` — id, person_id, kind (start|stop), server_ts, client_ts, site_id, location 🔒
  (lat, lng, accuracy as one encrypted blob, nullable after purge), zone_status, source, created_at
  — **append-only**
- `message` — id, author_id → person, audience (`person` | `site` | `organisation`; the database checks
  that exactly the matching one of person_id → person, site_id → site is set), body 🔒 (NULL after the
  retention purge), created_at, withdrawn_at, withdrawn_by → person (both NULL or both set). Rows are
  never deleted: a trigger only allows withdrawing once and the purge (see "v0.0.1: internal messages").
- `message_receipt` — message_id → message, person_id → person, read_at; primary key (message_id,
  person_id); append-only.
- `audit_log` — id, actor_id, action, entity, entity_id, changed_fields, at (no plaintext personal data)
- `work_schedule` — person_id, weekday (1 = Monday .. 7), minutes: contract minutes per weekday;
  break_minutes (0 to 600, NULL = the break of the site): the person's own fixed break on that
  weekday. A day's break rule is the site's rule (`break_minutes` after `break_after_minutes`,
  default 30 after 6 h) with the personal minutes in place of the site's when given; the threshold
  always stays the site's, so the personal break is deducted from that threshold (a site with
  threshold 0 deducts it from the first minute), and 0 means no break that day
  (`domain::BreakRule::with_personal`; the maximum is `domain::MAX_BREAK_MINUTES`). In the
  Contract block a break of one or two digits without a colon reads as minutes (`45` is 0:45).
  Contract types carry no per-weekday data, so personal breaks are kept per person only. Day totals
  (Vandaag, Uren, Mijn uren, Opvolging, the export) and the early/late stop and forgot-to-stop
  signals all use this one rule.
- `day_off` — id, site_id (NULL = the whole organisation), first_day, last_day (inclusive local dates,
  last >= first, at most 366 days), label (2 to 80 characters, plaintext configuration like a site
  name), created_at, created_by; index on (first_day, last_day). Deletable (configuration, not a time
  event); creation and deletion are audited with ids and field names only. See "Days off" below.
- `correction` — id, time_event_id | target_correction_id | neither, person_id, kind, corrected_ts,
  reason 🔒, created_by, created_at, voids_event — **append-only**. A correction replaces the time of an
  event, voids it, or (no target) adds a missing event; an addition can itself be replaced or voided
  through `target_correction_id`. The latest correction per target wins; `time_event` is never touched.
  A correction keeps its target on the same local day. Audit rows never contain the reason.
  A replacement in the minute its target already has changes nothing and is refused with an
  error of its own (400 `same-time`): staff see and enter times as `HH:MM`, so a raw event with
  seconds (08:12:34) and its replacement on 08:12 are the same time to them. `created_at` is the time of the insert, taken under the person lock, so concurrent
  corrections are ordered as they were applied. The day detail also says what each replacement
  replaced (`previous_at`: the time its target had just before, as recorded, set by an earlier
  correction or added with) and shows the recorded time of a moved event next to its effective
  time (`original_at`); both come from `domain::correction_history`, which walks the corrections
  of a day in the order they win.
- `period_validation` — id, site_id, period_start, period_end (inclusive), validated_by, validated_at,
  reopened_by, reopened_at. Rows are never deleted; reopening only fills the `reopened_*` columns
  (trigger). The repository refuses overlapping active validations of a site (per-site advisory lock).
  Only finished days (strictly before today in the organisation time zone) can be validated. A day
  is closed when ANY site that can lock it is validated for it: the sites of that day's events plus
  the person's current employee sites, so moving a person to another school (API, role change)
  never reopens a validated day. Corrections on a closed day, and clock taps (defence in depth),
  are refused until HR or an admin reopens it. `correct()` takes the same per-site advisory locks
  as `validate_period` (in site order) before checking, in one transaction, so a correction cannot
  commit into a period validated at the same moment. A database trigger also refuses a new active
  validation that overlaps an active one of the same site. A manager cannot correct their own
  hours (HR and admins can). Night shifts crossing midnight are split per local day (known
  limitation): each day is computed, corrected and validated on its own.
- `contract_type` — id, code (1 to 20 chars `A-Za-z0-9_-`, the first a letter or digit; unique
  without regard to case), label (1 to 60 chars on one line, free-text character rule), active,
  created_at. What kind of contract a person has (lastenboek 6.7): organisation configuration in
  plaintext, not personal data. `person.contract_type_id` points at it. Admins manage the list
  under Instellingen › Contracttypes; HR and admins set a person's type, contract minutes and
  payroll number only on people they may manage (not admins, HR members or themselves), each
  change under the admin-change lock. Deactivating a type keeps every assignment; only active
  types can be assigned. The code is exported (`contract_type` export field) and returned by the
  API (`GET /people`). Since v0.4.0 two flags: `clocks` (people of this type clock in and out) and
  `accrues_overtime` (their extra hours count as overtime), both default true; set with the same
  create and update functions and audited by field name.
- `time_kind` — id, key (stable, `^[a-z0-9][a-z0-9_-]{0,39}$`, unique), label (1 to 60 chars), colour
  (`#rrggbb`), category (`absence`, `overtime_take`, `overtime_accrue`, `planned_extra`), export_code
  (optional, `^[A-Za-z0-9][A-Za-z0-9_.-]{0,19}$`, the organisation's code for its payroll or accounting
  system; the code knows no provider), pay (`paid`, `leave`, `unpaid`) and entered_by (`manager`,
  `employee`) (both only meaningful for `absence` and `overtime_take`; other categories store the
  defaults), exported (false: the payroll provider fills it itself), sort_order, active, created_at,
  updated_at. Plain configuration, no seed rows. At most one active `overtime_accrue` kind (partial
  unique index): it codes the overtime part of worked minutes. A kind that is in use is deactivated,
  never deleted (foreign keys), and its category cannot change (409 `in_use`).
- `activity` — id, key (as for `time_kind`, unique), label, colour, cost_centre (optional, 1 to 50
  chars), sort_order, active, created_at. Plain configuration, no seed rows.
- `day_off.time_kind_id` (nullable, references `time_kind`): a day off may carry a kind. `site.key` and
  `site_group.key` (nullable, unique, same shape as the kind key) are the stable keys for the
  configuration import.
- Catalogue server functions (`server::catalogues`): `list_time_kinds`/`list_activities` for all staff;
  `create/update/set_active` for time kinds and activities for admins only (`can_manage_settings`),
  audit actions `time_kind.created/.updated/.activated/.deactivated` and the same for `activity.*`, field
  names only. A 409 names what clashed in `details`: `key`, `in_use` or `one_accrue`. Pure rules for
  key, colour, export code, label and cost centre, and the enums `KindCategory`, `Pay` and `EnteredBy`,
  are in `domain::catalogue`.
- Organisation file (TOML, import and export; the database stays live): crate `crates/orgconfig` (serde
  and toml, no IO) parses and validates a file, reporting every problem together, and writes it with
  fixed section order and entries sorted by key. `store::repo::org_config` has `snapshot` (current state,
  keys derived from the name for rows without one) and `apply` (idempotent, one transaction or savepoint,
  `dry_run` rolls back, never deletes, `deactivate_missing` optional, absent sections untouched, audit
  rows with field `source:toml` plus one `org_config.imported` row). Sections: `site_group`, `site`,
  `steering_group`, `contract_type`, `time_kind`, `activity`; matching on `key` (sites and groups with a
  one-time fallback on the name for a row without a key), on `code` without regard to case (steering
  groups, contract types) or on `key`. People, roles, schedules and agreements never go into the file.
  The `[organisation]`, `[overtime]` and `[export]` tables of the design follow with the settings they
  describe. CLI: `admin import-config`, `admin export-config`; `seed-sites` wraps `apply`. Server
  functions `import_org_config(toml, dry_run)` and `export_org_config(sections)`, admin only, 256 KiB.
- `steering_group` — id, code (1 to 20 chars `A-Za-z0-9-`, the first a letter or digit, unique without regard to case), name (1 to
  100 chars on one line, unique without regard to case), active, created_at. Organisation
  configuration in plaintext, not personal data; separate from the cost centre of a site or a
  group of sites. See "Steering groups".
- `person_steering_group` — id, person_id, site_id (nullable: NULL is the person's default),
  steering_group_id (nullable: "as the default" on a site row, "none" on a default row; the foreign
  key refuses deleting a group in use), valid_from (date), created_by (nullable: NULL for an API key), created_at;
  `UNIQUE NULLS NOT DISTINCT (person_id, site_id, valid_from)` (PostgreSQL 15 or later). Ids and
  dates only. The links of a person without history go with them (`SETUP_DELETES`).
- `export_batch.steering_group_ids` — uuid[], NULL for an export per site; a batch per steering
  group has an empty `site_ids` (the check is `cardinality(site_ids) > 0 OR steering_group_ids`
  non-empty) and keeps the sites it relied on in `validated_site_ids`, so a reopen of such a
  site supersedes it like any other batch.
- `export_batch_supersession` — id, batch_id (unique, references `export_batch`), superseded_at,
  superseded_by, reason_enc 🔒 (`Encrypted<String>`, associated data `export_batch_supersession ||
  reason || id`); **append-only**, no `TRUNCATE`. A period that was exported is locked: HR's reopen
  answers `409 period exported`; only an admin reopens it (`reopen_exported_period`, mandatory
  reason 3 to 500 characters), and in the same transaction every overlapping export (same site in
  `site_ids`, overlapping dates, not yet superseded) gets a row here. Audit: `period.reopened` and
  `export_batch.superseded` (ids and field names, never the reason). The reason is decrypted only
  for the export history (HR and admins). Exports and reopens of a site serialise on the site's
  validation advisory lock. A superseded export no longer blocks a later reopen; a new export of
  the re-validated period locks it again.

## 10. Repository layout

```
Cargo.toml            workspace
crates/domain/        pure logic: zone calc, day totals, break deduction (no IO)
crates/crypto/        field encryption, Encrypted<T>, key loading and rotation
crates/theme/         Material 3 colour roles and CSS from a seed colour (no IO)
crates/push/          Web Push: VAPID key, subscription validation, delivery (no database)
crates/app/           Dioxus fullstack app (features: web, server)
  src/client/         screens, components, PWA glue, geolocation, WebAuthn glue
  src/server/         server functions, passkey auth, sessions, roles, repository (sqlx), audit
crates/orgconfig/     organisation file (TOML): parse, validate, write (no IO)
crates/admin/         CLI: bootstrap first admin, import/export the organisation file, purge coordinates, rotate key
migrations/           sqlx migrations
config/example/       example settings, organisation.toml and sites.toml
public/               manifest, icons, service worker
tests/e2e/            browser tests (virtual WebAuthn authenticator, geolocation override)
deploy/               Dockerfile, compose file, operator docs
```

## 11. Testing

- `domain` and `crypto`: unit tests (zone edges, accuracy threshold, day totals, break deduction,
  encrypt/decrypt round trip, wrong associated data fails, key rotation).
- Server: integration tests against a throwaway PostgreSQL database (`sqlx::test`), including
  "no plaintext personal data in any table" checks.
- Passkeys: server tests with a software authenticator; browser tests with Chromium's virtual
  authenticator.
- Location: browser tests with geolocation override (in zone, out of zone, denied).
- Manual device test on a real iPhone and an older Android, installed as PWA, before a pilot.
- TDD: every change starts with a failing test.

## 12. Build tasks

| # | Task | Depends on |
|---|---|---|
| T0 | Scaffold workspace (domain, crypto, app, admin), Dioxus fullstack hello world | — |
| T1 | `domain`: haversine, zone status, day totals with break deduction | T0 |
| T2 | `crypto`: XChaCha20-Poly1305 field encryption, `Encrypted<T>`, key loading, key versions | T0 |
| T3 | DB schema + migrations (§9) | T0 |
| T4 | Sessions, auth extractors, role/scope checks | T3 |
| T5 | Enrollment tokens + passkey registration and login | T2, T4 |
| T6 | WebAuthn + geolocation browser glue | T0 |
| T7 | `admin` CLI: bootstrap first admin (prints QR), seed sites, purge coordinates, rotate key | T2, T3, T5 |
| T8 | Clock server function: auth, zone check, encrypted location, append event, audit | T1, T2, T4 |
| T9 | Employee screens E1–E8 | T5, T6, T8 |
| T10 | Manager screens M1–M2 (team, add/deactivate, QR enrollment with polling, revoke, today status) | T5 |
| T11 | Admin screens A1–A2 (sites, people and roles) | T4 |
| T12 | PWA: manifest, icons, service worker, install flow, offline queue | T9 |
| T13 | Browser tests | T9–T12 |
| T14 | Container image, compose file, operator docs (domain, key backup, database backups) | T12 |
| T15 | First-run setup: setup mode + setup code, wizard S1–S6, A0 organisation settings, branding (name, colour, logo) applied in header, manifest and theme colour | T5, T9 |

Security-relevant tasks (T2, T4, T5, T8) get an independent review before merge.

## 13. Open points

| # | Item | Needed for |
|---|---|---|
| 1 | Final domain with HTTPS for the first deployment (passkey RP ID) | real enrollment |
| 2 | Site list for the first deployment (name, address, coordinates, radius, break length) | pilot |
| 3 | Hosting and backup responsibility for the first deployment | pilot |
| 4 | Permission to publish, if the work is done for an employer | first public push |
| 5 | Project name and branding | first public push |
| 6 | People without a smartphone: kiosk mode later or out of scope | later |

## 14. Payroll export and integrations (decided 2026-11-24; server side and screens built, connectors to do)

Depends on Uren (hours overview), corrections and validation. The backend of these exists
(`server::hours`, `api::hours`: overview, day detail, corrections, period validation, contract
minutes, payroll number, site cost centre; schema in §9); the screens and the export are still to do.

- **Built (server)**: `server::export` + `api::export` (HR/admin only; custom profiles admin only; managers
  have no export for now), tables `export_profile` and `export_batch` (append-only, no file and no
  personal data stored; regenerating from the same inputs gives the same checksum, `export_verify`),
  API v1 `GET /hours`, `GET /periods`, `GET /exports/{profile}`, `PUT /people/{external_id}`
  (see `docs/api.md`). Rules: only days covered by an active period validation of the person's site
  are exported (otherwise `Blocked` with the unvalidated stretches per site, no partial export);
  people with hours but no payroll number block the export and are listed by name in the staff UI
  (the API only answers `409`); the person key is the payroll number, `site_code` the cost centre of
  the site where the day was worked (site of the day's first event; contract days without events
  fall under the person's first selected site), and that site must have validated the day; the time
  basis can override the profile's. Security hardening (2026-11-24): only days before today are
  exported (a period ending today or later is cut at yesterday and recorded so; never an
  "unvalidated" problem); CSV text cells and headers starting with `= + - @ TAB CR` get a leading
  `'` (plain numbers excepted; XLSX writes strings); unencodable windows-1252 values are a
  problem naming the persons, not a failed export; limits: 200 000 rows per export, two exports
  generated at a time, 10 API exports per minute per key (`docs/export-profiles.md`).
- **Neutral export model**: per person per day from validated periods: payroll/contract number
  (encrypted), site code (cost centre), date, start, stop, break, worked minutes, contract minutes,
  registered-vs-contract mode, later absence codes.
- **Export profiles** (declarative TOML, no code): format (CSV/XLSX), separator, encoding, decimal sign,
  columns and headers, date/duration formats, code mapping, per-day vs per-period. Shipped: generic CSV,
  generic Excel. Payroll provider layouts are custom profiles that admins define by copying and adapting one. An
  `Exporter` trait covers formats a profile cannot express and outbound connectors.
- **Export batches** are recorded (who, when, period, profile, checksum); only validated periods export.
- **Public REST API v1** under `/api/v1`, separate from the browser server functions:
  - API keys managed in Instellingen › Integraties: name, scopes (`people:read`, `people:write`,
    `hours:read`, `export:read`, `export-profiles:write`), optional site restriction, expiry; shown once, stored hashed,
    last-used, revocable; `Authorization: Bearer`; per-key rate limit; every call audited; optional IP
    allowlist. Keys grant access to decrypted personal data and are treated accordingly.
  - `people:write` only creates and changes **employees** (never manager, HR or admin), only
    people who already have role assignments at the key's sites (no claiming of role-less people);
    answers for people it may not touch are identical (`409`); the Integraties page warns when the
    scope is chosen. Restricted keys see only roles, sites, days and events of their own sites.
    Mutating calls write their `api.call` audit row in the same transaction; failed
    authentications are audited with a keyed client hash under a per-client rate limit.
  - Endpoints: `GET /people`, `PUT /people/{external_id}` (HR sync upsert), `GET /hours`,
    `GET /exports/{profile}`, `GET /periods`, `GET /export-profiles`, `POST /export-profiles` and
    `PUT /export-profiles/{id}` (custom payroll profiles; scope `export-profiles:write`, unrestricted
    keys only, same validation and audit as the admin screen). Webhooks later (e.g. period validated).
  - **OpenAPI** generated from code with `utoipa` (+ `utoipa-axum`), served at `/api/v1/openapi.json`;
    interactive docs with **Scalar** via `utoipa-scalar` at `/api/v1/docs` (owner's choice over
    RapiDoc). The Scalar script is vendored in `crates/app/vendor/scalar/` and embedded in the binary (no CDN) so the strict CSP stays intact; the
    docs page is **off by default** (`API_DOCS=on`), has its own CSP (no inline script) and Scalar is
    configured without agent, MCP, developer tools, client button, telemetry, fonts and proxy.
- **Outbound connectors**: "send directly" next to "download" (e.g. a payroll provider's REST API if
  access is granted); connector credentials stored encrypted with the data key.

- **Built (screens)**: Uren › Export (HR/admin: profile, period up to 366 days, vestigingen, basis, preview with
  plain-language problems, download from base64 via Blob, history with verify), Instellingen › Export
  (admin: copy shipped profile, TOML editor with server-side validation, deactivate) and
  Instellingen › Integraties (admin: API keys shown once, revoke, links to `/api/v1/docs`). Staff
  pages show all times in the organisation time zone (`StaffContext.timezone`), not the browser's.

## v0.0.1: automatic coordinate purge

The server removes coordinates (and clock notes, see below) itself, so retention no longer depends on
an operator's cron job. A background task starts about a minute after boot and then runs every 24
hours: `store::repo::location_purge::run_location_purge` takes a Postgres advisory lock (a second
instance skips the run), reads `location_retention_days`, nulls `time_event.location_enc` and
`clock_note.note_enc` of events before the cutoff and records the run in `organisation_settings`
(`last_location_purge_at`, `last_location_purge_count`, `last_note_purge_count`) in one transaction.
Logs hold only the counts and the cutoff. A failed run is logged and retried at the next interval.
Admins see the last run on the organisation settings screen. `admin purge-locations` stays for manual
use and runs the same function (with an optional `--before` cutoff for coordinates and clock notes;
message texts always follow `message_retention_days`).

## v0.0.1: where a flagged registration happened

In the Uren day detail, a registration flagged `out_of_zone` or `uncertain` whose coordinates still
exist shows distance and direction relative to a site ("340 m ten noorden van Basisschool
Voorbeeld (straal 150 m, nauwkeurigheid 25 m)") with a small inline SVG (zone circle, dot, accuracy
halo, north marker). The site is the one recorded at clock time (`time_event.site_id`), else the
nearest linked site. Privacy reasoning: this is the least revealing option. The server decrypts the
coordinates, computes the rounded distance (10 m below 1 km, 0.1 km above) and an eight-point
compass direction (`domain::bearing_and_distance`) and sends only that (`LocationHintDto`): no raw
coordinates reach the browser, no third party is contacted and the CSP stays `img-src 'self'`.
Scope is the existing check of `day_detail` (a manager sees only their own sites). After the purge
the day detail says "De locatie is na N dagen gewist." (N is the configured retention). Employees do not see this for
themselves. Map tiles or a link to an external map remain possible later (see `ROADMAP.md`).

## v0.0.1: clock note

After a start or stop that was not in the zone (`out_of_zone`, `uncertain`, `no_location`), the
employee may add one short explanation (e.g. “uitstap met de klas”). It is optional and never
blocks or delays clocking: the event is already stored when the warning screen shows the field,
and "OK" skips it.

- **Data model**: `clock_note` (`id`, `event_id` unique → `time_event`, `person_id` → `person`,
  `note_enc`, `created_at`). The note is free text, so it is encrypted with associated data
  `clock_note || note || id`. A composite foreign key `(event_id, person_id)` → `time_event (id,
  person_id)` ties the note to the person of the event. Insert-only: triggers refuse update,
  delete and truncate, except setting `note_enc` to NULL with every other column unchanged.
  Like correction reasons and locations, notes are not part of key rotation (append-only); keep
  older key versions until the notes written with them are purged.
- **Retention**: notes are personal free text, so they follow the coordinates: the daily retention
  purge nulls `note_enc` of notes whose event's `server_ts` is older than
  `location_retention_days`, in the same transaction as the coordinates. The event time (not the
  note's `created_at`) is the clock: a note explains that event's location and can only be added on
  the event's own day, so both disappear together and one cutoff covers both. The emptied row stays,
  so the event cannot get a new note. Readers treat a NULL note as no note; a note that cannot be
  decrypted (retired key) is skipped with a warning that holds only the note id.
- **Rules (server)**: one note per event, no edits; only the event's own person; only when the
  event's zone status is not `in_zone`; only on the same local day in the organisation time
  zone; not on a day a manager validated (any of the person's sites or the event's site; refused
  as a conflict); 3 to 500 characters once trimmed, without control characters other than a
  newline and without format characters (Unicode `Cc`/`Cf`: zero-width and bidi controls), the same
  rule as correction reasons (`domain::free_text`, which the client uses too).
  `ClockResult.event_id` names the new event; `add_clock_note(event_id, text)` adds the note. No audit row: it is the employee's own action, not a manager mutation.
- **Staff**: the note shows under the zone flag in the Uren day detail and under the name of a
  flagged start on "Vandaag", decrypted only for staff whose scope covers that person (the same
  checks as the rest of those pages). Not in the payroll export.

## v0.0.1: typed enrollment code

A device without a usable camera (a laptop) cannot scan the enrollment QR code. Next to the QR code
the staff screen now shows a short code to type on `/koppel`, and a "Link kopiëren" button for the
same link.

- **Data model**: `enrollment_token.code_hash` (`bytea`, nullable, unique, 32 bytes):
  HMAC-SHA256 of the normalised code (with a fixed domain prefix), keyed with the blind-index key
  (`BLIND_INDEX_KEY_FILE`), so a database dump alone does not allow testing guesses offline.
  `issue_token` and `peek_code` take that key; staff enrollment and the admin CLI pass the key they
  already load. A plain SHA-256 was stored in the first version of this change; no data migration is
  needed (live codes expire within 15 minutes, a stale hash then just never matches, and `NULL` rows
  stay `NULL`), and the 32-byte `CHECK` holds for the HMAC too. The code is 12 symbols from the
  setup-code alphabet (`ABCDEFGHJKLMNPQRSTUVWXYZ23456789`, unbiased, 60 bits), shown as
  `XXXX-XXXX-XXXX`; input is case-insensitive and ignores spaces and dashes. `issue_token` issues it
  with the token, on the same row, so it shares the token's person, expiry and single use; a newer
  token invalidates it. The first-admin token from setup has no code (`NULL`).
- **Flow**: `/koppel` without a fragment asks "Heb je een code?". `POST /api/auth/code/info` returns
  the same `EnrollmentInfo` as the link, `POST /api/auth/code/register/begin` starts the same
  registration ceremony, which keeps only the token's hash in the session; the unchanged
  `register/finish` consumes the token. The audit row `passkey.registered` records how the token was
  redeemed: changed fields `["enrollment_token", "link"]` or `["enrollment_token", "code"]`. The raw
  token never reaches the browser that typed the code.
- **Threat model**: every typed-code attempt is charged up front and refunded only on success, against
  50 per client and 10 000 for the whole installation per 10 minutes. For these buckets a client is
  an IPv4 address or an IPv6 /48 (the general auth limiter keeps grouping IPv6 by /64): one VPS
  with a /48 holds thousands of /64s, so with /64 grouping a single host could keep the global
  bucket dry. 60 bits is 32^12 = 2^60 ≈ 1.15 × 10^18 codes: even at the global cap around the clock
  (about 5.3 × 10^8 guesses a year) the chance of hitting a live code is about 4.6 × 10^-10 per year
  per live code, so the caps exist to stop automated guessing, not to make it hopeless. They are
  wide on purpose: the global cap stands on its own (all clients without a known address, or behind
  a proxy without trusted headers, share it), and a tight one let anyone disable typed codes for
  everybody with a few wrong guesses a minute. Residual risk: an attacker who controls about 200
  distinct /48s or IPv4 addresses can still run the global bucket dry and so switch off typed codes
  for everyone while the attack lasts. A whole /48 (a school or company network) also shares one
  per-client bucket of 50, so one bad actor on such a network can block typed codes for everyone on
  it for up to 10 minutes. The QR link keeps working, and the first dry bucket of every
  10-minute window is recorded as an actor-less `audit_log` row `enrollment_code.rate_limited` (no
  client data, written in the background so it never delays the refusal), which makes the attack
  visible. Behind a reverse proxy that overwrites
  `X-Forwarded-For`, set `TRUST_PROXY_HEADERS=true`, or every client shares one per-client bucket of
  50. Every failure is one generic `token-invalid`, and the database holds only a keyed hash of the
  short-lived code.

## v0.0.1: internal messages

A manager, HR member or admin sends a short text to one person, one site or the whole organisation
(lastenboek 6.6); the recipients see the unread messages the next time they open the app. Version 1
is one-way (staff to employees); replies, push and e-mail are later roadmap items.

- **Data model**: `message` (`id`, `author_id`, `audience`, `person_id` | `site_id`, `body_enc`,
  `created_at`, `withdrawn_at`, `withdrawn_by`) and `message_receipt` (`message_id`, `person_id`,
  `read_at`, primary key over both). The body is free text, so it is encrypted with associated data
  `message || body || id`. Rows are never deleted: the trigger `message_guard` only allows setting
  `withdrawn_at`/`withdrawn_by` together once, and setting `body_enc` to NULL with every other column
  unchanged; `TRUNCATE` is refused and receipts are append-only. Like locations and clock notes,
  message bodies are not part of key rotation; keep older key versions until the messages written
  with them are purged.
- **Recipients are resolved at read time** (SQL function `message_reaches`): only active people
  are recipients. A person message reaches that person; a site message reaches everyone whose
  earliest employee or manager role at the site existed when the message was sent (so nobody gets
  messages from before they joined the site, and a promotion at the same site keeps the older
  ones); an organisation message reaches every active person who existed when it was sent. The author never receives their own message. The same rule decides
  the inbox (`/api/messages/inbox`: after an indexable prefilter on the audience, unread, not
  withdrawn, not purged, oldest first, at most 20), what `mark_messages_read` may mark (ids
  outside the caller's inbox change nothing; idempotent; at most 100 ids per call) and the
  recipient and read counts of the "sent" list.
- **Retention**: the daily retention purge also nulls `body_enc` of messages older than
  `message_retention_days` (default 365), in its own statement and with its own cutoff, in the same
  transaction and recorded run (`last_message_purge_count`). An explicit cutoff (`admin
  purge-locations --before`) applies to coordinates and clock notes only; messages always use
  `message_retention_days`. Purged messages stay listed without their text and leave the inbox.
- **Rules (server)**: a body is 1 to 1000 characters once trimmed, with the character rules of
  correction reasons and clock notes (`domain::check_message`; the client uses
  `domain::MESSAGE_MAX_CHARS`). A manager sends to one person or one site only when that person has
  a role at one of their sites, or the site is one of theirs; never to `organisation`. HR and admins
  reach any person, any active site and the organisation. Nobody sends to an inactive person or
  site, or to themselves. Withdrawing (`message.withdrawn`) is for the author, HR and admins; a
  withdrawn message is no longer shown and a second withdrawal changes nothing. `message.sent`
  records the audience kind (`changed_fields` `["audience:site"]`); the body never reaches the audit
  log. The "sent" list shows managers the site messages to their sites (of any author) and the
  person messages they wrote themselves, HR and admins everything, newest first (at most 100);
  names and bodies are decrypted only there and in the inbox of the recipient.
- **Screens**: on the employee day screens (E4, E5, E7) the unread messages stand under the START
  or STOP button as notice cards, oldest first, at most three; "Je hebt N nieuwe berichten" only
  when more are waiting. A card shows the author's first name, the date and time in the
  organisation time zone (`Me.timezone`), the text as it was typed (never HTML, line breaks kept)
  and "Gelezen", which removes the card once the server confirmed (the focus then moves to the
  button of the card that takes its place, to the card before it when it was the last one shown,
  or else to the main button, on the day summary to the heading; decided from the cards as they
  are when the server confirms, and only when the focus went with the card, so it is never taken
  from wherever the person moved on meanwhile); a failed "Gelezen" keeps the card and says so.
  The cards sit in a polite live region, so cards that arrive are announced. The messages load
  after the day state and never delay a registration, again after every registration and
  whenever the app returns to the foreground (`visibilitychange`).
  On Mensen, a second view `?view=berichten` holds the compose card (Eén persoon via the name
  search, Eén vestiging, Iedereen for HR and admins only; 1 to 1000 characters with a live counter
  and the server's rule checked client-side; submitting shows every problem at once, and
  "Verstuurd." is a status region that is always in the page) and the sent list (audience, author,
  date and time, "x van y gelezen", the text or "Deze tekst is niet meer bewaard.", "Ingetrokken
  op" and "Intrekken" for the author, HR and admins). "Bericht sturen" in the person panel opens that
  view with the person chosen (`&to=<id>`).

## v0.0.1: own hours ("Mijn uren")

Employees consult their own history (lastenboek 6.5) on `/mijn-uren`: a quiet text link at the
bottom of E4 and E7 opens a screen with this week and the three weeks before it, one week at a
time ("Week ervoor" / "Week erna", no date pickers). One row per day with events or contract
time (`ma 24 nov · 07:42 – 15:30 · 7 u 18`) with the marks "aangepast", "geen start", "niet
gestopt", "bezig" (today, started and not stopped) and "buiten de vestiging", and the totals of the
week (worked, contract, difference; the current week says "(tot vandaag)").

- **Server**: `POST /api/hours/my` (`my_hours(from, to)`) is for any signed-in person and reads
  only that person: the person comes from the session, no request can name another one. It reuses
  the day computation of the Uren overview (`server::hours`: effective events after corrections,
  the break rule of the site of the day's first event, contract minutes per weekday) over at most
  62 asked days. The screen asks for the four weeks around the date of the device up to the day
  after, so the end is usually cut at today in the organisation time zone; only a start after
  today is refused. The answer names that today and
  holds no coordinates, no correction reasons or authors (only that a day was corrected) and
  nothing of other people; start and stop are `HH:MM` on the wall clock of the organisation time
  zone. "Buiten de vestiging" is only for a registration strictly outside the zone; an inaccurate
  location reading is not flagged here (the staff overview keeps counting it). Reading writes no
  audit row.
- **Days and weeks**: a day is listed when it has events or corrections, or (up to and including
  today) contract minutes, exactly as in Uren. So the contract of today already counts in the
  totals of the running week, and a start on a past day without a stop counts minutes until now
  (marked "niet gestopt") until a manager corrects it. Every week (Monday to Sunday) of the period
  has its totals. The weeks on screen follow the organisation's today, not the date of the device.

## Margin on the daily difference

Is 08:01-17:00 one minute short, or on time? The organisation sets a tolerance in minutes
(`organisation_settings.difference_margin_minutes`, 0 to 60, default 0); a school may override it
(`site.difference_margin_minutes`, NULL = as the organisation). Both live next to the signal
settings (Instellingen › Organisatie and › Vestigingen) and are audited like them (field names only).

- **Semantics** (`domain::margined_deviation`, pure): the margin applies to the difference of one day
  only. A day with contract minutes whose |worked - contract| is at most the margin counts as 0;
  one minute over, the full difference counts (the margin is not subtracted). A day without
  contract minutes is unaffected. The person, week and period totals of "Verschil" are the sums of
  the days' margined differences (Uren and Mijn uren).
- **Never margined**: worked minutes ("Gewerkt"), registered start and stop times, and the payroll
  export, which keeps exact minutes.
- **Which margin**: resolved with the signal settings (`domain::settings_at`, `most_lenient`): the
  school of the day's first recorded effective event; without a recorded event, the largest margin
  of the person's employee schools; without schools, the organisation's.

## Groups of sites

A group ("Groep") collects sites: the campuses of one school, or a region (table `site_group`,
`site.group_id`; migration `site_group`). A site is in at most one group; the clock check is
unchanged (a group has no coordinates). The UI word for a site stays "vestiging".

- **Admins only** (server side, `server::site_groups`): Instellingen › Vestigingen has a section
  "Groepen" with every group and its sites, "Nieuwe groep" (name, "Kostenplaats (optioneel)"),
  rename and change of the cost centre, and "Verwijderen" only for an empty group (409, "Maak de
  groep eerst leeg."; the foreign key is `RESTRICT` as a second guard). A site gets its group in its
  own editor (select "Groep", "Geen groep"; `set_site_group`). Every mutation writes an `audit_log`
  row with ids only: `site_group.created`, `site_group.updated` (fields `name`, `cost_centre`),
  `site_group.deleted`, `site.group_changed` (field `group_id`).
- **Filter rule** (`site_groups::sites_in_scope`, the one place a group becomes sites): the active
  sites of the group intersected with the caller's scope. Admins and HR get all of them, a manager
  only the sites they manage, so a group never shows a site outside the scope; a manager who has no
  site in a group does not see the group in the filters at all (`site_groups::options`, sent as
  `StaffContext.groups` with only the caller's sites). An unknown group is a 404.
- **Screens**: Vandaag (the school select gets an optgroup "Groepen", entries "Groep: {naam}",
  `/api/staff/today/group`) and Uren, Overzicht (a chip "Groep: {naam}" after the school chips,
  `/api/hours/overview/group`). Opvolging keeps the school chips only: it follows one period per
  school. Export (HR and admins) has a chip "Groep: {naam}" that selects or clears all sites of the
  group in the selection (the sites come from `StaffContext.groups`; the export itself still checks
  the chosen sites on the server).
- **Export**: `ExportRow` has `group_name` and `group_cost_centre` of the site where the day was
  worked (empty without a group). Profile fields `group_name` and `group_cost_centre` (per day only);
  the shipped profiles `generic-csv` and `generic-xlsx` end with these two columns. API v1
  `GET /periods` returns them per site next to `cost_centre`.

## Steering groups

A steering group ("sturingsgroep") says to which school the hours of a day belong for the payroll
processing, for example the code of the social secretariat (tables `steering_group` and
`person_steering_group`; migration `steering_group`). It is separate from `site.cost_centre` and
`site_group.cost_centre`, which belong to a place and keep their export fields. Built in three
steps; the first is the configuration and the links of people, the second the group per day in
hours, export and API (below). Validation stays per site; manager scope is step 3 (below).

Decisions:

- The code is organisation configuration, not fixed to 4 digits: 1 to 20 letters, digits or `-` (the first a
  letter or digit), unique without regard to case, no encryption (like contract types). Name: 1 to 100 characters,
  unique without regard to case.
- Person links are versioned with `valid_from`, so a change never rewrites a past day. The rule
  for day D at site S (`domain::steering_group_on`): the latest link of (person, S) valid on D;
  a site link without group means "as the default"; otherwise the latest default link valid on D;
  a default link without group means none. `domain::day_steering_group` adds the day's site
  (`signals::day_site`, the first effective event) and for a day without registrations the
  default, else the group all the person's sites agree on, else none. The employee chooses
  nothing when clocking. A day with work at two schools goes wholly to the first site's group.
- A code cannot change once a link uses it (409 `code_in_use`); deactivating keeps every link and
  only active groups can be newly assigned; delete is only possible while unused (409 `in_use`;
  the foreign key is a second guard).
- Validation stays per site. Managers stay site based; only HR and admins set links (the same
  person rules as payroll number and contract type: not admins, HR members or themselves),
  managers see them read only on people at their sites, and only the schools they manage (the
  default row is always shown, `person_links`).

Server (`server::steering_groups`): admins manage the groups (`steering_group.created`,
`.updated` with the changed fields `code` and `name`, `.activated`, `.deactivated`, `.deleted`).
`set_person_steering_group` (HR and admins) runs under the admin-change lock with
`roles_for_change`; a site row needs an employee link at that site; the group must be active;
`valid_from` defaults to today and may be at most 366 days ahead or back. A date up to
today takes the person lock and the validation lock of every site where the person works or worked
in `[valid_from, today]` (site order, like a correction; today is included so a validation that
commits right after midnight is seen) and is refused with 409 `period_validated` when any of those
sites has an active validation in that range. The API v1 path (a link that starts today) takes the
same locks and runs the same check. The same (person, site, date)
replaces the earlier link, only after that check. Audit `person.steering_group_changed` with the
fields `default` or `site:<id>`, `steering_group_id` and `valid_from`, ids only. A staff 409 now
carries a fixed word in the `details` of the answer (`code`, `name`, `code_in_use`, `in_use`,
`period_validated`, `inactive`) so a form can name what clashed.

Screens: Instellingen › Sturingsgroepen (admins) and the block "Sturingsgroepen" in the person
panel after "Vestigingen", with a "Ja"/"Nee" question (focus on "Nee") before every change and
"Ander begin kiezen" for another start date. API v1: `PersonDto.steering_groups` (codes as of
today, a restricted key only its own sites), optional `steering_group` and `site_steering_groups`
in the `PUT /people` body (changes start today, an unknown or deactivated code is 400) and
`GET /steering-groups` (`people:read`).

The group per day (step 2). `hours::day_facts` computes, once per person and day, the day's site
(`signals::day_site` of the FULL bucket, before an API key's site restriction hides events) and
`domain::day_steering_group`; `DayFacts.day_site` and `.steering_group_id` carry them, so the group
of a day never depends on who asks. `DayHoursDto.steering_group_code`/`_name` feed the neutral chip
on the Uren day rows; API v1 `HoursDayDto.steering_group` is the code.

Export. The fields `steering_group_code` and `steering_group_name` (allowed per period; the per-day
merge splits by group when such a column exists, the per-period merge makes one line per person,
kind and group) end the shipped `generic-csv`/`generic-xlsx` profiles. `Selection.steering_group_ids`
selects an export per steering group (400 together with sites; the API takes codes, unrestricted
keys only).

When groups apply (R0): the organisation uses steering groups from the earliest `valid_from` of
any link (`steering_group::first_link_date`). Days before it never block, are never counted and
are in no group export, so creating groups does not block the export of older history, and a group
without links blocks nothing. From that day a day "misses a group" only when no link is in force
at all (`domain::has_link_in_force`: no row of the day's site, no default; for a day without
registrations no default and no row of any employee site). A day put in no group on purpose (a
default link without group) does not miss one: it is exported without group, it is in no group
export, and the preview counts it in `unassigned_count` (a note, not a problem). `DayFacts` carries
`steering_applies` and `steering_missing`.

Per steering group (`export_rows`, `Target::SteeringGroups`): the candidates are everybody with a
listed day in the period, because a day without any link might have belonged to the group. Anyone
with a missing day is listed in `ExportProblemsDto.missing_steering_group`, which blocks (per
site it only blocks when the profile has a steering group column). Only days whose group is a
chosen one are exported. A day is exported under the site that decides it (`DayFacts.day_site`;
without events the person's first employee site; a contract day of a person without employee
site cannot be validated anywhere and is left out). Every site with an event on an exported day
must be validated for it (the same `outside` bookkeeping as for sites outside a selection; gaps are
`UnvalidatedPeriodDto`), and all of them are recorded in `validated_site_ids`. An export per
steering group with no row at all is refused (`ExportError::Empty`: 409 in the app, `409
empty_export` in API v1; the preview shows 0 rows and the download is disabled). The batch stores
`steering_group_ids` (migration `export_batch_steering_group`); `verify` regenerates with them;
the history shows their codes ("en N verwijderde" for deleted groups); `HAS_UNLINKED_HISTORY`
treats a batch of a group the person is linked to like one of a site they are linked to.

Known limits. The group of a day without registrations is computed, not stored: changing the
employee sites of a person can move the group of past days without registrations (the group all
their sites agree on), also in validated periods. Renaming a group changes the output of profiles
that include `steering_group_name`, so `verify` of older batches is then false.

### Scope: managers per steering group and work-site reach (step 3)

A manager reaches day (P, D) of a person P in three ways (`hours::check_day`, `hours::Reach`):

- R1 (as before): P has an employee link at a site the manager manages: all of P's days.
- R2: an event recorded that day (voided or not) is at a site the manager manages: that day only.
  So when P's link with the school ends, the old school keeps the days worked there.
- R3: the steering group of that day (`domain::day_steering_group`) is one the manager is
  responsible for (table `steering_group_manager(person_id, steering_group_id, created_by,
  created_at)`, migration `steering_group_manager`; a group with such a row counts as in use):
  that day only, on every site.

R2 and R3 give the right to check: see the day, open the day detail, correct with a reason
(audited, never one's own hours). Never identity actions (devices, deactivating, sites, role),
contract or payroll data, steering links, messages or notices; those stay on `may_manage` /
`scope_allows_sites` (R1 only) or HR and admins. A manager role still needs at least one site.
`StaffScope.steering_group_ids` is filled by `auth::staff_scope_of` for a Manager only
(`steering_group::managed_by`, read on every request: losing the role or a row takes effect at
once); `scope_from_roles` leaves it empty and no site or identity check looks at it. Answers for a
day out of reach look like an unknown person (403 for a manager).

The day detail is limited for a reach by R2/R3 only (`Reach::Day`): the notes and the location
hints of events at a site outside the manager's own sites are left out (times, kinds, sites, zone
status and the corrections with their reasons stay: checking a correction needs them), a hint of an
event is measured from the site where it was recorded, and a day after today is refused like a day
out of reach. Rows of `steering_group_manager` never outlive the manager role: every mutation that
can remove it (`set_person_role`, `set_person_sites`) calls `clear_managed_groups_if_no_manager`
in the same transaction and adds `removed_managed_group:<id>` fields to its audit row (apart
from the `removed:<site id>` fields of a site change).

`correct` checks the reach again after the correction is applied (in the same transaction, from
the re-read day): someone who reaches the day by R2/R3 only keeps it, else 403 and nothing is
written (a correction can change the first event of the day and with it its group).

Overviews (`hours::DayFilter` per person: `All`, `Events(sites)` for a restricted API key,
`Reach { sites, groups }`): the site, group and "all" views of a manager list the R1 people with
all days, plus R2 people (`time_event::people_at_sites_between`) with only the days that have an
event at the shown sites, plus, in the "all" view, R3 people with the days of their groups; nobody
twice. `hours::hours_steering_group` (`/api/hours/overview/steering-group`) lists the days of one
group for everyone ever linked to it (HR and admins any group, a manager their own, else 403);
`HoursDto.waiting_sites` names the sites that still have to validate. Validation stays per site.
The follow-up (`hours::hours_of_people`), Vandaag and its badge, notices, signals, forgotten stop,
messages and API v1 scopes are R1 only. Mensen (`staff::people`) lists, read only and with
`site_reach` false, the people whose steering group today is one of the manager's (optional steering
group filter).

`staff::set_managed_steering_groups` (HR and admins, under the admin-change lock, target must hold
the manager role, new groups must be active; audit `person.steering_groups_managed_changed` with
`added:<id>` / `removed:<id>`); `set_person_role` removes the rows of someone who no longer holds
the manager role in the same transaction (audit fields `removed_managed_group:<id>`).

## Days off

School holidays, public holidays and closed days (table `day_off`, Instellingen › Vrije dagen, admins
only). On a day off the contract minutes of that day count as 0, so a person gets no "Geen start", no
negative difference and no early or late stop; worked minutes stay exact and still show, and work on a
day off simply counts as a positive difference.

- **One rule** (`server::days_off::DaysOff::{covering, contract_minutes}`): an entry for the whole
  organisation always applies. An entry for a school applies when that school decides the day: the
  school of the day's first effective event (the same rule as the margin and the signal settings,
  `signals::day_site`). Without an event the day is off only when it is off for ALL of the person's
  employee schools, so somebody who works at two schools, one of them open, still gets the signals.
  A person without schools only has the organisation-wide entries.
- **Callers** (all contract minutes of a day go through it): the Uren overview and Mijn uren
  (`compute_day`, `day_facts`), the stop screen, the Uren day detail and Vandaag (through
  `stop_deviation_of` and `day_statuses`). A day off without events is not listed in Uren.
- **Export**: rows come from the same overview, so a day off has 0 scheduled minutes; with the
  contract time basis the hours of such a day are 0 and a day off without work has no row.
- **Staff views**: `DayHoursDto.day_off` and `MyDayDto.day_off` carry the label (Uren chip "Vrije
  dag" with the label as title, contract "-"; Mijn uren mark "vrije dag"); `TodayStatusDto::DayOff`
  keeps the person out of "Aandacht nodig" and the counters.

## Periodic follow-up

An overview for managers, HR and admins of too many and too few hours per person over the last
closed period: tab "Opvolging" in Uren. Notifying managers and HR through Web Push is described under "Web Push for managers".

- **Frequency**: `organisation_settings.follow_up_period` (`week` default, `two_weeks`, `month`) and a
  nullable override `site.follow_up_period` (NULL = as the organisation), set in the Signals card and
  the school form, audited by field name. With a school selected that school's effective frequency
  applies; with "Alle vestigingen" the organisation's frequency applies to everyone in scope (a
  school's own frequency shows only in the view of that school).
- **Periods** (`domain::follow_up`, pure): `period_containing` and `previous_period`. Weeks run Monday to
  Sunday; a month is a calendar month; two-week periods are two ISO weeks counted from the anchor
  Monday 2024-01-01 (also before it), so they never shift.
- **Server** (`server::follow_up::follow_up(site, back)`, `api::follow_up`): `back` 0 is the last
  closed period (the one before the period that contains today), 1 the one before it, up to 520.
  The totals are those of the Uren overview itself (`hours::hours`: day totals, days off as 0 contract,
  the margin per day), so nothing is computed twice. Only people with a contract whose difference is
  not 0 are listed, split into "Te veel" and "Te weinig", largest absolute difference first. Scope as
  Uren: managers their own sites (another school is forbidden), HR and admins everyone.

## Web Push channel and "forgot to stop"

The first use of Web Push: a generic channel (subscriptions, sender, scheduler) and one notice on
it. Later notices (manager notice for early or late stops, a follow-up period that closed) reuse
the channel: build a `push::Notice`, call `server::push::Sender::send`.

- **Crate `push`** (no database, no personal data of its own): `VapidKey` (load, generate, public
  key), `validate_subscription`, `Notice`, the `Transport` trait and `WebPush`, its real
  implementation. Built on `web-push-native` (RFC 8030 with VAPID RFC 8292, `aes128gcm` payload
  encryption RFC 8291; pure Rust, no OpenSSL) and the `reqwest` (rustls) client the app already
  has. `Transport` is a trait so tests record instead of connecting.
- **Configuration**: `VAPID_KEY_FILE` (0600 file `vapid:<base64url private key>`, like the other key
  files) and `VAPID_SUBJECT` (`mailto:` or https URL), both or neither. Without them the channel
  is off: `push_config` says `available: false`, the UI hides the opt-in, and the schedulers only
  have something to do when the e-mail channel is on (see "E-mail channel"); the startup log says
  `notice schedulers started` with `web_push=false`. `admin generate-vapid-key` makes the key. The public key reaches
  the browser through `push_config`; key material is never logged.
- **Data** (migration `web_push`): `push_subscription` (id, person_id, `endpoint_enc` and `keys_enc`
  encrypted with associated data `push_subscription || endpoint | keys || id`, `endpoint_hash` =
  HMAC with the blind-index key, unique, created_at, last_success_at, failed_count). Re-subscribing
  the same browser updates the row (also when another person signs in on that browser: it moves);
  at most 10 per person, the oldest dropped. Deleted on 404/410, on opt-out, on deactivating the
  person (`person::set_active`), and after 10 failed sends in a row. `push_notice_sent`
  (person_id, kind, day; primary key on all three, sent_at) lets each notice go at most once per
  person per day, also with several instances; purged after 90 days with the retention purge.
- **Server functions** (`api::push`, the signed-in person only, any role): `push_config`,
  `subscribe_push(endpoint, p256dh, auth)`, `unsubscribe_push(endpoint)` (only the own one),
  `push_status`. No audit (self-service, no manager action). Subscribing validates: https only on
  the default port, no credentials, at most 2048 characters, no local name (`localhost`, `.local`,
  `.internal` ...), no IP literal that is not public (loopback, private, link-local, CGNAT,
  unique local, mapped IPv4 ...), `p256dh` a valid uncompressed P-256 point, `auth` 16 bytes. The
  sender's HTTP client also refuses to connect to a non-public address (custom resolver) and never
  follows redirects, so a name that resolves to the internal network leads nowhere.
- **Sender** (`server::push::Sender`): loads the person's subscriptions, sends the payload
  `{title, body, url, tag}` (built from i18n on the server) with TTL 4 hours and urgency normal, 10
  seconds timeout, at most 8 deliveries at the same time. 404/410 deletes the subscription, other
  failures count in `failed_count`; logs carry subscription ids only. Sending never happens in a
  request path.
- **Scheduler** (`server::forgot_stop`): every 5 minutes, when the channel is on, over the active
  people who have a subscription. The decision is `domain::forgot_stop_since` (pure, unit tested):
  for a day that is open (last effective event a start) it returns the start when the worked time so
  far (breaks deducted) reaches the contract minutes of the day plus the difference margin plus a
  30 minutes grace, or when `domain::missing_signal` says "Niet gestopt" (`missing_stop_after`
  minutes after the start), whichever comes first. The inputs are the ones of Vandaag
  (`staff::day_statuses` fills `DayStatus::forgot_stop`): effective events with corrections, days
  off (contract 0, so only the second rule), the margin and signal settings of the school of the
  day and its break rule. Only today's open day counts (an earlier forgotten day is already
  "Niet gestopt" on Vandaag). The notice is claimed in `push_notice_sent` first and sent only by
  whoever inserted the row. Notice: "Nog aan het werk?" / "Je bent om {start} gestart en nog
  niet gestopt. Vergeten te stoppen?", url `/`, tag `forgot-stop`.
- **Client**: `public/sw.js` shows the notification (`push`) and focuses or opens the app
  (`notificationclick`, same-origin paths only). The "Meldingen" card on E4 (see DESIGN.md) asks
  for the permission only after the tap, subscribes through the service worker and hands endpoint
  and keys to `subscribe_push`. The browser glue is `client/glue/push.rs` (wasm-bindgen, no
  inline script, so the CSP stays as it is).
- **Tests**: unit (domain decision, validation, VAPID file, config), sqlx (repository, validation
  through the server logic, encrypted storage in the dump check, cap, idempotency, scheduler with a
  recording transport, a 410 deleting the subscription), e2e (the card renders, the blocked path,
  and subscribing when the browser allows it; delivery itself is never tested).

## Web Push for managers

Three more notices on the same channel (`server::staff_notices`, scheduler every minute, started next
to `forgot_stop`; shared loop `push::spawn_scheduler` and delivery `push::Deliveries`). Never in a
request: clocking does not wait for push.

- **Early or late stop.** For managers with a subscription, the employees of their schools are
  taken through `staff::day_statuses` (`DayStatus::stop`, `stop_at`, `day_site` are new). A stop
  at least 10 minutes old (and at most 2 hours; in the first 15 minutes after local midnight also
  the end of the day before is scanned) goes to the managers of `day_site`, the school that
  decides the day (first event's school, when the person still works there; otherwise the
  person's current schools), never to the employee
  themselves, never to HR or admins for every stop. Claim per (manager, stop event id, kind
  `stop-deviation`) in the new table `push_event_notice` (ids and `sent_at` only, no foreign key
  on `event_id` since a correction can add the stop), released when nothing was delivered, purged
  after 90 days with `push_notice_sent`. Payload: "Vroeger gestopt" / "Later gestopt", body "{name}
  stopte {duration} vroeger dan het contract." plus " Er is een reden." when a `clock_note`
  exists, url `/beheer`. The name is decrypted at send time and only travels in the encrypted
  payload (RFC 8291); the reason text is never read into the payload (only whether a note exists,
  without decrypting it). A name that cannot be decrypted skips that notice (claim released). A
  stop made or moved by a correction is not told about (`stop_at` is `None` for it), so a manager
  is not told about their own correction. Claims are one `INSERT ... unnest ... ON CONFLICT DO
  NOTHING RETURNING` per run, and only people with a recorded stop in the last 2 hours have their
  day worked out.
- **Forgot to stop, for managers.** When an employee's day is still open 30 minutes
  (`MANAGER_DELAY_MINUTES`) after their own "Nog aan het werk?" notice went out without a
  reaction, the managers of the school that decides the day get one notice per open start. For an
  employee who cannot get notices themselves (no subscription, no usable e-mail), the 30 minutes
  count from the moment the notice would have been due. Decision, both on a day status
  (`staff::day_statuses`) at `now` with `forgot_stop == Some(since)` and `open_start` set:
  an employee who is reachable (`reachable_people`) needs a `push_notice_sent` row of kind
  `forgot-stop` for today (`notice_sent_at`) with `since <= sent_at <= now - 30 min`, so the notice
  was sent in this very stretch (somebody who was nudged, stopped and came back past the limit is
  not reported); an employee who is not reachable needs the status at `now` minus 30 minutes to
  say `Some(since)` too, with `since` not after that moment (`day_statuses` looks at all events of
  the local day, so an earlier answer is only trusted for a start that already existed then); it is
  only asked for those with a signal now. Limit: a notice that would fall due after 23:30 local
  time is not sent (the next day's statuses no longer see the open day; it shows as "Niet gestopt"
  on Vandaag). Candidates are the employees of the managers' schools whose last recorded event is a
  start of today (`time_event::people_with_open_start_since`) or who have a correction today
  (`correction::between`, for a start added by a correction); ids only. Recipients as for stops
  (`deciding_managers`): managers of `day_site`, else the person's current schools, never the
  employee, not HR or admins. Claim per (manager, `DayStatus::open_start`, kind
  `forgot-stop-manager`) in `push_event_notice`; `open_start` is the key of the effective event that
  opened the stretch (the raw event, or the addition of a correction), released when nothing was
  delivered, kept when the name cannot be decrypted. Payload: "Nog niet gestopt", "{name} is om
  {start} gestart en nog niet gestopt.", tag `forgot-stop-manager-{event id}`, url `/beheer`.
- **Follow-up period closed.** On the first day of a new period (`closed_on_eve`), from 07:00
  organisation time, per recipient: HR members (all active schools) and managers (their schools;
  somebody both is HR), per period kind among the schools' effective periods (a school's own
  frequency, else the organisation's). The count is the people outside the margin of
  `follow_up::follow_up` for those schools, merged by person. Claim in `push_notice_sent` with
  kind `follow-up-{period}` and day = the period's last day, made before the count and kept when
  the count is 0 (so it is counted once, not every minute); the people of a school are worked out
  once per run and merged per recipient. Payload "Opvolging klaar", "{n} mensen werkten te veel
  of te weinig in {period}.", tag `follow-up-{period}-{last day}`, url `/beheer/uren?tab=opvolging` (`?tab=` on
  `/beheer/uren` opens the tab). Missed when the server is down the whole first day.
- **Switch**: one per person (the existing subscription); the "Meldingen" card is shown to staff in
  Instellingen, Mijn toestellen, with the text of what they can get (`StaffContext.notices`):
  managers (also with HR) the full text (early or late stops, forgotten stops, a closed period), HR only "Krijg een melding wanneer een opvolgingsperiode
  afloopt.", an admin without manager or HR role no card. No per-kind settings yet.
- **Delivery limits**: all schedulers share one limit of 4 people at a time (in the `Sender`); a
  queued delivery is never cancelled when a run ends early, and an error for one person is logged
  and skipped, never ending the run.

## Reason for an early or late stop

A stop that leaves the day outside the margin (above) gets an optional reason from the employee,
and the manager sees it in the app. No migration: the reason is a `clock_note` on the stop event.

- **Decision** (`domain::stop_deviation`, pure; `StopDeviation::{Early, Late}(minutes)`): the last
  effective event of the day is a stop, the person has contract minutes that weekday and the
  margined difference (`margined_deviation`, same margin as above) is not 0. Worked minutes are
  those of the day so far with the break rule of the school that applies. Exactly at the margin is
  no signal. The server decides in one place for all callers (`server::signals::stop_deviation_of`):
  the stop itself (`clock_for`), the note check (`add_note_for`), "Vandaag" and the Uren day
  detail, so they cannot drift. Corrections change the staff views, not the employee screen.
- **Stop response**: `ClockResult.stop_deviation`; the stop is always recorded first. The
  employee screen is E6b; with an out-of-zone stop one combined E6 with one reason field.
- **Storage**: `clock_note` as for an out-of-zone event, so it is encrypted (`clock_note || note ||
  id`), one per event, same day only, refused after validation, same free-text rules, and purged
  with the coordinates. `add_clock_note` accepts a stop in the zone when it was early or late.
- **Staff** (existing scope rules): `TodayRowDto.stop_deviation` and `DayDetailDto.stop_deviation`;
  Vandaag lists the person under "Aandacht nodig" with the chip and the reason, the Uren day detail
  shows the chip and the reason. Managers also get a Web Push (see "Web Push for managers"); exceptions: ROADMAP.

## v0.0.1: signals for missing registrations (lastenboek 6.1)

Staff already saw "Nog niet gestart" and "Niet gestopt"; from when a missing start or stop is a
problem is now configurable, and the app draws attention to it.

- **Settings**: `organisation_settings.missing_start_after` (local time of day in the organisation
  time zone, default 10:00, NULL = signal off) and `missing_stop_after_minutes` (default 720,
  1 to 1440). A school may override either value or switch the start signal off
  (`site.missing_start_after`, `site.missing_stop_after_minutes`, `site.missing_start_off`; NULL =
  as the organisation; off and a time together is refused). The settings that apply to a person's
  day (`domain::settings_at`, `domain::most_lenient`) come from the school of the day's first
  recorded effective event; without events, the most lenient of the person's employee schools
  (off as soon as one school is off, else the latest start time, the largest stop time); without
  schools, the organisation. Configuration, not personal data, so plaintext. Admins change them
  under Instellingen › Organisatie ("Signalen") and › Vestigingen; the audit rows (`settings.updated`,
  `site.updated`) name the changed fields only, and an unchanged save writes nothing.
- **Decision** (`domain::missing_signal`, pure): a day with an open start is "niet gestopt" once
  the day is over, or today once `missing_stop_after_minutes` have passed since the open start; a
  day with contract minutes for that weekday and no start is "geen start" once the local time has
  reached `missing_start_after` (also on a day that is over). A missing stop wins: whoever never
  stopped cannot have started again. Corrections count: the effective events decide.
- **Vandaag**: the day's status comes from its effective events, so a start added by a correction
  shows as started. Both signals appear under "Aandacht nodig" with a chip ("Geen start sinds
  10:00", "Niet gestopt sinds 08:00") and are counted (`not_started`, `not_stopped`, `signals`);
  the "Vandaag" tab of the staff app bar shows the number of signals in the scope
  (`POST /api/staff/today/signal-count`: the same decision as the overview, decrypting nothing).
  Same scope as the rest of the page (managers their schools, HR and admins all). The forgotten
  stop of an earlier day is decided on that day's effective events, so a correction fixes it.
- **Uren**: the day flag "Geen start" next to "Niet gestopt" (today's "Niet gestopt" now also
  appears once the configured time has passed, not only the next day); both count as open points
  before a period is validated.
- **Limits**: the signals do not know holidays or absences yet (the absence model is on the
  roadmap), so a day off with contract time shows as "Geen start" until the contract or the day is
  corrected. A night shift that crosses midnight is flagged by the earlier-day rule (the previous
  day's start is still open), not by the minutes setting. Nobody gets a missing start from before
  the person was created (`person.created_at`; moving someone to another school does not change
  that).
- No push or e-mail (roadmap); the API gets nothing new.

## Impersonation (view-only)

An admin looks along as an employee or manager to help them: the app shows exactly what that
person sees. Decided 2026-12-07: **view-only**. Time events are legal records, so an admin never
clocks, notes or changes anything as someone else.

- **Who**: only admins start it. Targets are active people whose roles are only employee and/or
  manager: never admin or HR, never the admin themselves, never inactive people (checked again on
  every request, so a target who is deactivated or promoted ends it at once).
- **Start**: `POST /api/impersonation/start` (person id, reason). Needs the step-up passkey check
  of the last five minutes (`reauth-required`, 403, like sensitive device changes) and a reason of 5
  to 500 characters by the free text rules (`domain::check_look_along_reason`), stored encrypted
  (`impersonation.reason_enc`, associated data `impersonation || reason || id`). It cannot be
  nested, and it uses up the passkey check (one check, one start).
- **Session**: the session keeps the admin's own login (`session::current`) and gets an
  `ImpersonationMark { id, target_id, started_at, expires_at }`. `session::effective` (used by
  `auth::current_user`, `require_staff`, `require_admin`, `/api/auth/me`) is the target, as a
  `SessionUser` with `impersonated_by: Some(admin)` and the kind of the target (staff for a
  manager, employee otherwise). The step-up check, signing out and ending use the real person.
  Reads therefore run as the target, and the admin is not an admin in there (admin pages answer 403).
- **Expiry**: 30 minutes hard (`IMPERSONATION_MAX_MINUTES`), checked on the server on every
  request; it also ends on logout, when the admin stops (`POST /api/impersonation/end`, "Stoppen
  met meekijken") and when the admin or target stops being eligible. The session then simply is the
  admin's again (not signed out). The `impersonation` row is the source of truth on every request (open, this admin, this target, not past `expires_at`); a mark in the session without such a row is dropped, so a session saved by a concurrent request cannot bring an ended one back. Losing the admin role or an ineligible target ends it as `revoked`. The banner polls `POST /api/impersonation/status` every 30 seconds
  and returns to Mensen when it ended. A session that lapses without a logout leaves a row without
  `ended_at` whose `expires_at` has passed; there is at most one open row per admin (partial unique
  index) and the admin's next start closes it (`expired` once past its limit, else `replaced`, with an `impersonation.end` row). A deactivated admin's rows stay open
  but harmless (the session is gone).
- **The guard** (fail closed, not per function): the session guard in `server/auth.rs`
  (`HttpGuard::view_only_refusal`) runs on every request. While the session is in impersonation mode
  only `server::impersonation::VIEW_ONLY_ALLOWED` and pages or assets (GET/HEAD outside `/api/`) pass;
  everything else, including server functions that do not exist yet, gets `403 view-only`
  (`api::impersonation::VIEW_ONLY`, shown as "Dit kan niet terwijl je meekijkt."). An unreadable
  mark, or no database to audit with, refuses too. The public API (`/api/v1/`, API keys) is not
  touched. A new server function is refused while looking along until it is added to the list;
  a test checks that every listed name is a declared server function and that known mutations
  stay refused.
- **Allowlist** (reads, plus ending and signing out): `/api/health`, `/api/version`, `/api/auth/me`,
  `/api/auth/logout`, `/api/impersonation/end`, `/api/impersonation/status`, `/api/branding`,
  `/api/setup/required`, `/api/geocode/enabled`, `/api/clock/today`, `/api/hours/my`,
  `/api/push/config`, `/api/push/status`, `/api/messages/inbox`, `/api/messages/sent`,
  `/api/days-off`, `/api/follow-up`, `/api/staff/context`, `/api/staff/today`,
  `/api/staff/today/group`, `/api/staff/today/signal-count`, `/api/staff/people`,
  `/api/staff/devices`, `/api/hours/overview`, `/api/hours/overview/group`, `/api/hours/overview/steering-group`, `/api/hours/day`, `/api/hours/contract-types`, `/api/hours/contract/get`,
  `/api/hours/period-status`.
- **Audit**: table `impersonation` (id, admin_id, target_id, reason_enc, started_at, expires_at,
  ended_at, end_reason `ended|expired|logout|revoked|replaced`); the only allowed update ends a row once (trigger),
  no deletes. `audit_log` rows (actor = the admin, entity `person` = the target, ids only):
  `impersonation.start` (field `reason`), `impersonation.end` (field = how it ended),
  `impersonation.request` for every request to `/api/` made meanwhile and `impersonation.refused`
  for every refused one, with the function path in `changed_fields` (only declared server function paths, else `/api/<unknown>`; never a payload; the banner's
  status poll is not recorded). Per-request rows are cheap enough: only an admin looking along
  writes them.
- **UI**: Mensen, a person's panel, admins only and only for eligible people: "Meekijken als
  {voornaam}" opens a form (reason, then "Starten"; the passkey check is asked when needed) and
  goes to the person's home. A banner on every screen (not dismissable) names who looks along as
  whom and until when. Buttons that would change something stay visible and show the refusal when
  used; the START/STOP button is disabled with "Meekijken: je kan niet starten of stoppen.".
- Key rotation does not rotate `impersonation.reason_enc` (the row is append-mostly), like
  correction reasons.

## E-mail channel

An optional second channel for the notices of the Web Push channel, for people Web Push does not
reach. Decided by the owner: optional, configured by an admin in the platform settings. **Not in
scope: a per-person opt-out or choice of channel**; that comes with the later settings cascade
(person-level overrides), which will also decide who may get which notice.

- **Settings** (Instellingen > E-mail, admin only; migration `email_channel`, columns on
  `organisation_settings`): `smtp_enabled` (default off), host, port, security (`starttls`, `tls`,
  `none`), user name, password, sender address and name. Host, port, security and sender are
  organisation configuration (plaintext, like site data). The user name and the password are
  credentials: `smtp_username_enc` and `smtp_password_enc`, encrypted with associated data
  `organisation_settings || smtp_username | smtp_password || the uuid of row 1` (`...0001`). The
  password is never returned: `EmailSettingsDto` has `has_password` only, the form shows
  "Wachtwoord ingesteld" with "Wachtwoord vervangen" and "Wachtwoord verwijderen", and saving
  without a new password keeps the stored one (`PasswordInput::Keep`). Database configuration
  only: there are no environment variables for SMTP (a secret in the settings table is encrypted
  like every other personal field, and one place to configure keeps the screen honest).
- **Validation** (`domain::mail::check_smtp`, one check for the form and the server, unit tested):
  host name or IPv4 address, port 1 to 65535, a server and a sender address are required while the
  channel is on, address with one `@` and a host with a dot, no control characters in any text
  (no header injection), and security `none` only for `localhost` or `127.0.0.1`.
- **Server functions** (`api::email`): `email_settings` / `save_email_settings` (`/api/admin/email`),
  `send_test_mail` (`/api/admin/email/test`) all admin only, checked on the server; `my_email` /
  `save_my_email` (`/api/email/me`, the signed-in person, any role). All refused while an admin looks
  along (`KNOWN_REFUSED`: an address is personal data). Saving writes `audit_log` `settings.updated`
  with the changed field names (`smtp_host`, `smtp_password` ...) and no values, in the same
  transaction; an unchanged save writes nothing. The test mail writes `settings.email_tested`; it goes
  to the caller's own address with the saved settings (also while the channel is off, so it can be
  checked first) and answers sent, not configured, no address or failed.
- **Addresses**: `person.email_enc` (existing column, now used), encrypted with associated data
  `person || email || id`. A person sets or removes their own address under "Meldingen" (shown
  only while the channel is on; for an admin without notices as a card of its own in Mijn toestellen,
  where the test mail goes). Audit `person.email_updated` (ids only).
- **Who gets what, and where it is decided**: the recipient queries
  (`store::repo::push::reachable_people`, `reachable_managers`, `reachable_hr`, one SQL fragment)
  take `Channels { push, email }` from `Sender::channels`: a person is reachable with a subscription
  (Web Push configured) or, with the e-mail channel on and usable, with an address. At delivery
  `Sender::deliver` (`server/push.rs`) sends by Web Push when the person has subscriptions (success
  or failure is final for that run: no mail on top) and otherwise by e-mail
  (`server::mail::deliver_notice`). The claim tables are unchanged and reused (`push_notice_sent`,
  `push_event_notice`): claim, deliver by one channel, release the claim when nothing was delivered,
  so the next run tries again and a notice goes at most once. Without Web Push configured (no
  `VAPID_*`) the schedulers still run and every reachable person is mailed.
- **Mail**: `server::mail`. `Mailer` trait (`SmtpMailer` over `lettre` with tokio and rustls, ring;
  no native-tls, no OpenSSL; a fake in tests); one connection per mail (login, MAIL FROM, RCPT TO and DATA
  driven by the app, so a refusal is classified by the step it came from), 30 seconds per mail.
  A `push::Notice` becomes the mail: the title is the subject, the text and "Open de app: {origin}{url}"
  the body, plain text only (no HTML, images or tracking). Deliveries share the existing limits
  (4 people at a time, `Deliveries`). Logs carry person ids and the outcome (`invalid` or `failed`),
  never an address, text or credential. The stop notice names the employee in the text, as in the
  push payload; unlike the push payload it travels by SMTP, which is not end-to-end encrypted:
  what the operator's mail provider can read is the operator's choice.
- **Verified addresses** (migration `email_verification`): a self-service address is only used once
  its owner confirmed it, so nobody can have notices (they name employees) mailed to somebody else.
  Saving stores the address as `person.email_pending_enc` (encrypted, associated data
  `person || email_pending || id`; the confirmed one is cleared at once) and mails a 6-digit code.
  The code is stored only as an HMAC with the blind-index key (`email_verification.code_hmac`, bound
  to the person), expires after 30 minutes, allows 5 tries (counted before the comparison) and at
  most 3 codes are issued per person per day (a removed address does not reset it). The HMAC is
  set to NULL when the code is confirmed, locked out or removed, and rows are deleted a day after
  they expired by the daily location purge job. Saving an address while the channel is off or not
  filled in changes nothing (`ChannelOff`). Addresses stored before this change are not
  confirmed: those people enter them again. A right code
  moves the address to `email_enc` and sets `email_verified_at` (`person.email_verified` audit row).
  `reachable!`, `person::email_of` and `deliver_notice` use only confirmed addresses; the admin test
  mail goes to the admin's confirmed address. The card says "Niet ingesteld", "Wacht op bevestiging:
  vul de code in" or "Bevestigd". `/api/email/me/confirm` is `KNOWN_REFUSED` like the other two.
  `admin rotate-key` also re-seals `email_pending_enc`.
- **Sending limits**: only a rejection of the recipient (SMTP 550, 551 or 553, or an address that
  does not parse) is `MailError::Invalid`: the claim is kept, so it is not tried every run. Lettre
  does not say which command an answer belongs to, so a 550 for the sender would also count as a
  recipient rejection; the other permanent answers (535 and 530 login, 534, 554) and TLS errors, a
  sender that does not parse, a security mismatch and a blocked resolved address are
  `MailError::Config`; unreachable, slow and 4xx answers are `Failed`. `Failed` and `Config` release
  the claim and open the breaker.
  The server name is resolved once, every address is checked and the connection goes to the first
  one (`builder_dangerous(ip)` with `Tls::Required` for STARTTLS or `Tls::Wrapper` for TLS built from
  the host name, so SNI and the certificate are still checked against the name): no DNS rebinding. The whole send has a 30 s
  timeout, mail has its own semaphore of 2 (the `people` permit is given up before a mail is sent, so
  a slow SMTP server never holds up Web Push), and a per-run circuit breaker skips mail for the rest
  of the run after the first transient failure (those claims are released). An unreadable SMTP
  configuration is logged once per process. The admin test mail is limited to one per 30 seconds per
  admin (counted from `settings.email_tested` audit rows). The host may not be loopback, link-local
  (169.254.0.0/16, the cloud metadata address), unspecified, multicast or broadcast, as a literal or
  as any address it resolves to; only `localhost` / `127.0.0.1` with security `none` is allowed.
  Private ranges stay allowed (an internal relay).
- **The user name is returned to the admin form on purpose** (`EmailSettingsDto.username`): it is
  not a secret on its own, the admin needs to see what is stored, and only the password never leaves
  the server. `Debug` of the password and settings types is redacted by hand.
- **Tests**: unit (domain checks, form validation, the notice as a mail), sqlx (toggle off: no
  mail; a person with Web Push: no mail; without a subscription and with an address: one mail and
  the claim kept; a failing mailer: the claim released and the next run delivers; Web Push off;
  a manager by e-mail for the stop notice; only admins read, save and test; the password never in the
  DTO and encrypted in a full dump; audit rows; the test mail to the caller's own address; the own
  address encrypted), e2e (Instellingen > E-mail, screenshot `51-email-settings`; nothing is sent, there
  is no SMTP in CI).

## Accounting for a missing registration (planned for v0.5.0, decided 2026-12-15)

Feedback from a test round: when somebody forgot to start or stop, the reason and the real time
are now settled outside the app (a phone call, a mail) and only the manager's correction is kept.
The employee should account for it in the app and the manager decide on it, so the explanation
and the correction stay together.

Lastenboek fit: correction with a reason and an audit trail (6.x, "manuele correctie door een
bevoegde verantwoordelijke, met registratie van de reden"), signals for missing registrations, and
communication between manager and employee. It goes one step further: the employee proposes, the
manager still decides; nothing changes the hours without a manager.

Since 0.4.1 an open start on a past day counts nothing (it stays "Niet gestopt"), so a forgotten
stop never adds invented hours while the claim waits.

- **Employee** (`/`, and the day in "Mijn uren"): a day with a missing stop (open start on a past
  day) or a missing start ("Geen start", or a stop without a start) shows a card "Je bent op
  {dag} niet gestopt. Wanneer ben je gestopt?" (or "gestart") with a time and a reason. Today only
  for a missing start (a forgotten stop today is simply stopped). One pending claim per person, day
  and kind; the employee may withdraw it while it is pending. Not on a validated or exported day.
- **Manager**: a notice on the existing channels (Web Push, e-mail; no reason text in the payload),
  the day under "Aandacht nodig" on Vandaag with a chip "Voorstel: stop om 16:30", and in the day
  detail the claim with the reason and the buttons "Goedkeuren" (the time may be changed first) and
  "Afwijzen" (a reason is required). Recipients and scope as for the forgot-to-stop notice
  (`deciding_managers`), HR and admins everywhere; never on one's own claim.
- **Approve** writes the ordinary correction (`Add`, time as approved) in the same transaction,
  with the employee's reason, and links it to the claim. **Reject** leaves the day as it is; the
  employee sees the decision and its reason. A pending claim is an open point that blocks
  validating the period, like a missing stop.
- **Rules (server)**: the time lies on that local day and not in the future; a stop lies after the
  open start, a start before the first stop; the reason has the character rules of a clock note
  (3 to 500 characters). The employee can only claim for themselves; every decision is scope
  checked on the server.
- **Data model**: `registration_claim` (`id`, `person_id`, `date`, `kind` start/stop,
  `proposed_at`, `reason_enc`, `status` pending/approved/rejected/withdrawn, `decided_by`,
  `decided_at`, `decided_at_time` (the approved time), `decision_reason_enc`, `correction_id`,
  `created_at`). Free text is encrypted with associated data `registration_claim || reason || id`
  and `registration_claim || decision_reason || id`. Rows are never deleted; a guard trigger allows
  only the one move out of `pending`. Audit rows `claim.approved` and `claim.rejected` (ids only);
  the employee's own claim and withdrawal are not manager mutations and write none.
- **Tests**: domain (which days may be claimed, time rules), sqlx (scope, own claim refused,
  approve writes one correction, reject writes none, validation blocked while pending, no plaintext
  reason in any table), e2e (employee claims a forgotten stop, manager approves, the hours follow).
- **Open**: whether a claim may still be made for a day in a period that was reopened; a deadline
  after which only the manager corrects (proposal: until the period is validated).
