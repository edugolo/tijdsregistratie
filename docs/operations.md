# Operations

Operator guide for the `admin` CLI. All commands read their configuration from environment variables:

| Variable | Used by | Meaning |
| --- | --- | --- |
| `DATABASE_URL` | all except `generate-key` | PostgreSQL connection string |
| `DATA_KEY_FILE` | all except `generate-key`, `purge-locations` | file with the versioned data keys |
| `BLIND_INDEX_KEY_FILE` | `bootstrap-admin` | file with the single blind-index key |
| `APP_ORIGIN` | `bootstrap-admin` | public origin, e.g. `https://tijd.example.org` |

The app server also reads `VAPID_KEY_FILE` and `VAPID_SUBJECT` for Web Push (see
[Web Push notifications](#web-push-notifications)); the CLI does not need them.

Every command except `generate-key` applies pending database migrations first.

## First setup

1. **Generate both key files** with mode 0600 (the `umask` makes the file private from the start):

   ```sh
   (umask 077; admin generate-key --version 1 > /etc/tijd/data.key)
   (umask 077; admin generate-key --version 1 > /etc/tijd/blind.key)
   ```

   The data key file holds one `vN:<base64>` line per key version; the blind-index key file holds
   exactly one line. Check with `ls -l` that neither file is readable by other users.

2. **Back up the keys separately from the database.** A database dump must never be stored together
   with the key files, otherwise the encryption protects nothing. Keep the key backup offline or in a
   separate secret store.

   **Losing the data key means losing all personal data** (names, e-mail addresses, site addresses,
   coordinates). There is no recovery.

3. **Bootstrap the first admin:**

   ```sh
   admin bootstrap-admin --name "Voorbeeld Beheerder"
   ```

   This creates the person with the admin role, prints the enrollment link
   (`$APP_ORIGIN/koppel#<token>`, valid 30 minutes, single use) and shows it as a QR code.
   Scan it with the admin's own phone to register a passkey. If the token expires, run
   `admin list-admins` to find the person; issuing a new link currently means running
   `bootstrap-admin --force` again. The command refuses when an active admin already exists unless
   `--force` is given.

4. **Import the organisation file** (see `config/example/organisation.toml`): sites and site
   groups, steering groups, contract types, time kinds and activities.

   ```sh
   admin import-config --file organisation.toml --dry-run   # report only, writes nothing
   admin import-config --file organisation.toml
   admin export-config > organisation.toml                  # current state, for review or git
   admin export-config --section site,time_kind > sites-and-kinds.toml
   ```

   The file is an import and an export; the database is the live source and admins may change it in
   the app afterwards. An import is idempotent (a second run reports everything unchanged) and
   reports every problem of a file at once. Matching:

   - sites and site groups on `key`; when no row has that key, a row without a key and with the
     same name is taken once and gets the key (the way to move from `seed-sites`);
   - steering groups and contract types on `code`, without regard to case (the stored code stays);
   - time kinds and activities on `key`.

   Entries that the file does not list are never deleted: they are shown as "in the database but not
   in the file". `--deactivate-missing` deactivates them (not site groups, which have no active flag).
   A section that is absent from the file is left alone, so a file may hold only `[[time_kind]]`.
   People, roles, schedules and agreements are never part of the file. Every change writes an audit
   row with the field `source:toml`, plus one `org_config.imported` row per run. Addresses are stored
   encrypted. Admins can also run the import and export from the app (server functions
   `import_org_config` and `export_org_config`; files up to 256 KiB; a UI follows).

   `admin seed-sites --file sites.toml` (see `config/example/sites.toml`) still works: it imports a
   sites-only file, with a key made from each name. `export-config` gives sites without a key a key
   made from their name the same way, so an export always imports back.

## Purging coordinates, clock notes and messages

Coordinates of clock events and the employees' clock notes on them are kept for
`location_retention_days` (default 31) and are then removed; `site_id`, `zone_status` and the
(emptied) note row stay. A note follows the server time of its event, so an event's coordinates and
its note disappear in the same run. The texts of internal messages are kept for
`message_retention_days` (default 365); the message row, its audience and its read receipts stay.

The server purges by itself: about a minute after startup and then every 24 hours it removes
coordinates and notes older than the retention period and message texts older than their own, each
with its own cutoff, in one transaction. No cron entry is needed. A lock in the database makes sure
only one instance runs it at a time, a failed run is logged as a warning and retried at the next
interval, and the info log only holds the counts and the cutoffs. Admins see the last run under
Instellingen > Organisatie; it is stored in `organisation_settings`
(`last_location_purge_at`, `last_location_purge_count`, `last_note_purge_count`,
`last_message_purge_count`). Change a retention period by updating the settings row; the next run
applies it.

To purge by hand, for example right after lowering the retention period:

```sh
admin purge-locations
```

It runs the same code as the automatic purge (lock, all three tables, one transaction, recorded
run). `--before <RFC3339>` overrides the cutoff for coordinates and clock notes (on the event
time). Message texts always follow `message_retention_days`: to purge them by hand, lower that
setting and run the command without `--before`. The command
prints the number of purged locations, notes and messages with their cutoffs; it fails without
changes while another instance holds the lock.

## Key rotation

1. Back up the current key file.
2. Append a new line with the next version to the data key file. Keep the old lines:

   ```sh
   admin generate-key --version 2 >> /etc/tijd/data.key
   ```

3. Restart the app so it encrypts new data with the new key.
4. Run `admin rotate-key`. It re-encrypts `person.display_name`, `person.email`, `site.address`, the push
   subscriptions and the SMTP user name and password of the e-mail settings that are not on the newest key version, in batches inside transactions, and prints the counts.
   It can be repeated safely.

**`time_event.location_enc`, `clock_note.note_enc`, `message.body_enc`, `correction.reason_enc` and
`export_batch_supersession.reason_enc` are not rotated.** These tables are append-only (database triggers only allow purging a location,
a note or a message text), and locations, notes and message texts are removed after their retention
period anyway. Therefore **keep old key versions in the key file until every location, clock note
and message written with them has been purged and the correction and export supersession reasons
written with them are no longer needed**: at least `message_retention_days` after step 3, then run `purge-locations`.
Correction reasons and supersession reasons (why an admin reopened an exported period) are never
purged, so in practice keep an old version as long as those reasons must stay readable (the hours
history and the export history). Removing a version earlier makes that data
unreadable: locations and reasons fail to load, and an undecryptable clock note, message or
supersession reason is skipped (logged as a warning with the id only).

The blind-index key is not rotated by this command.

## Setup never re-opens, and recovery

The first-run wizard is available only until the first admin has registered a passkey. The
database records this in `organisation_settings.setup_completed_at` (set by a trigger at the
first passkey of an admin, backfilled by a migration for existing installations, and never cleared
again). From then on `setup_required` is false forever: no setup code is announced in the log or
accepted, and `complete_setup` is refused, whatever happens to the admins afterwards (lost
devices, revoked passkeys, deactivated or deleted admins). An existing organisation can never be
overwritten through the wizard.

**If every admin has lost their devices**, the only way back in is the operator CLI, which needs
access to the database and the key files:

```sh
admin bootstrap-admin --name "Voorbeeld Beheerder" --force
```

It creates a new admin and prints an enrollment link (valid 30 minutes, single use).
`--force` is needed because active admins still exist. Deactivate the old admins afterwards if they
should no longer have access. Before setup is completed, the setup code is logged at startup (or
shown with `admin setup-code`).

## Other commands

- `admin list-admins` prints id, state and name of every admin (operator tool; names are decrypted).
- `admin generate-key [--version N]` prints one key line to stdout; it never touches the database.
- `admin generate-vapid-key` prints one `vapid:<base64url>` line (the private key of the Web Push
  sender) to stdout and the public key to stderr; it never touches the database.

## Database hardening

The migrations make the data hard to alter by accident or by a compromised app:

- `time_event` rejects `UPDATE` (except nulling `location_enc` for the coordinate purge), `DELETE`
  and `TRUNCATE`.
- `clock_note` rejects `UPDATE` (except nulling `note_enc` for the retention purge), `DELETE` and
  `TRUNCATE`.
- `message` rejects `UPDATE` (except withdrawing once and nulling `body_enc` for the retention
  purge), `DELETE` and `TRUNCATE`; `message_receipt` is append-only.
- `period_validation` rejects `UPDATE` (except filling in `reopened_by`/`reopened_at` once),
  `DELETE` and `TRUNCATE`.
- `audit_log`, `correction`, `export_batch`, `export_batch_supersession` and `message_receipt` are
  append-only: `UPDATE`,
  `DELETE` and `TRUNCATE` are rejected.

A period that was exported is locked: only an admin reopens it, with a reason, and the exports
that relied on it are marked superseded (`export_batch_supersession`). To make that safe against a
concurrent reopen, an export takes the validation lock of **every site** while it renders and
records its batch: validating, reopening and correcting hours of any site wait for it (seconds, up
to the export size limit) and the other way round.

These are triggers and a **safety net, not a security boundary**: unless the app connects with a
role that does not own the tables, anyone with the app's database credentials can disable them.
**The table owner (and any superuser) can still disable or drop them**
(`ALTER TABLE ... DISABLE TRIGGER`), so they protect against bugs and against an attacker who only
has the app's credentials, not against a malicious database owner. To make that real, run the app
with a separate least-privilege role and keep the owner role for migrations only. **Doing this is
recommended for every production deployment**; the single-role setup of `deploy/compose.yaml`
(the database user owns the schema) is only the quick start:

```sql
-- Once, as a superuser. The migration role owns the schema; the app role owns nothing.
CREATE ROLE tijd_migrate LOGIN PASSWORD '...';   -- runs migrations / the admin CLI
CREATE ROLE tijd_app     LOGIN PASSWORD '...';   -- the web app at runtime
ALTER DATABASE tijd OWNER TO tijd_migrate;

-- After every migration run, as tijd_migrate:
GRANT USAGE ON SCHEMA public TO tijd_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO tijd_app;
REVOKE UPDATE, DELETE, TRUNCATE
    ON time_event, clock_note, correction, period_validation, export_batch,
       export_batch_supersession, audit_log, message, message_receipt
    FROM tijd_app;
GRANT UPDATE (location_enc) ON time_event TO tijd_app;   -- coordinate purge only
GRANT UPDATE (note_enc) ON clock_note TO tijd_app;       -- clock note purge only
GRANT UPDATE (withdrawn_at, withdrawn_by, body_enc) ON message TO tijd_app;   -- withdrawing and purge only
GRANT UPDATE (reopened_by, reopened_at) ON period_validation TO tijd_app;   -- reopening only
REVOKE TRUNCATE, TRIGGER, REFERENCES ON ALL TABLES IN SCHEMA public FROM tijd_app;
GRANT USAGE ON ALL SEQUENCES IN SCHEMA public TO tijd_app;
-- No CREATE on the schema, no ownership, no DDL for tijd_app.
```

Point `DATABASE_URL` of the app at `tijd_app`; run `admin` commands that migrate (every command except
`generate-key`) with `tijd_migrate`. `admin purge-locations` needs the `UPDATE (location_enc)`, `UPDATE (note_enc)` and
`UPDATE (body_enc)` grants and update access to `organisation_settings` (to record the run), so it can
run as `tijd_app`. The session and audit tables the app writes keep their
insert/update grants. Re-run the `GRANT`/`REVOKE` block after each migration that adds tables.

## Stale open days

A person who starts and never stops leaves an open day. `my_today` reports it (`stale_open_since`)
and the team overview shows "stop missing" for that person; a new tap on the next day still starts a
new day. The forgotten stop is corrected by a manager later; the correction module (new rows that
reference the original, with a reason) is not built yet, so until then it stays visible but
uncorrected.

## Erasing a person

**Erasing a person is not supported yet.** Time events are append-only by design (triggers forbid
`DELETE`), and other rows reference the person. For GDPR this means a retention policy and a
pseudonymisation plan still have to be designed and agreed (for example: after the retention
period, replace the encrypted name and e-mail by a tombstone and keep the anonymous events).
Until then, deactivate the person instead (`active = false`); this keeps the history but blocks
sign-in. Do not delete rows by hand: it breaks the audit trail and will be refused by the triggers.

## Reverse proxy and rate limiting

Run the app behind a reverse proxy (Traefik, nginx, Caddy) that terminates TLS and **rate limits** the
public endpoints, in particular the login and enrollment routes (`/koppel`, the passkey `/api/...`
functions) and `/api/clock`. A limit of a few requests per second per IP with a small burst is
enough for this application. Only let the app trust forwarded client-IP headers when the proxy is the only way to reach it.

The enrollment token sits in the URL fragment (`/koppel#<token>`), which browsers never send to
servers, so it does not appear in proxy logs or `Referer` headers. Old `/koppel/<token>` links
show "Deze code werkt niet meer."

The app itself limits the sign-in and enrollment endpoints (`/api/auth/*`, except the session
probe) per client address (`AUTH_RATE_LIMIT_PER_MINUTE`, default 60: schools sit behind one NAT).
Failed `login/finish` and `register/finish` attempts (HTTP 400/401) are counted per client
separately: 10 failures in 10 minutes block further finish attempts from that client. The setup
wizard endpoints (`/api/setup/*`) allow 10 requests per minute per client, and the public reads
`/api/branding` and `/api/setup/required` 120. Clocking (`POST /api/clock`) is limited to 20 per
minute per signed-in person, whatever the address. The client address is the
TCP peer address. Behind a reverse proxy that is the proxy's address, so **set
`TRUST_PROXY_HEADERS=true`** (only when the proxy is the sole way in): the app then uses the last
entry of the last `X-Forwarded-For` header line, which the proxy adds (IPv4-mapped IPv6 addresses
count as IPv4, IPv6 clients are grouped by /64), so clients are told apart again. Without it, all
clients behind the proxy share one bucket and can lock each other out (for example at 08:00).
If no client address is available at all, per-client limiting is off, only a global cap of 600
requests per minute applies and a warning is logged.

## Address search (geocoder)

The school editor (Instellingen > Scholen) and the setup wizard (step 3) can look up an address
and fill in its coordinates. The **server** sends the search text to a Nominatim-compatible
`/search` endpoint (OpenStreetMap open data); browsers never contact it, so the Content Security
Policy stays `connect-src 'self'`. Only admins can search, and during first-run setup only a
session that already entered a valid setup code. A school address is not personal data, but it
does leave your server, so tell your data protection officer if you keep this on.

- `GEOCODER_URL` is the geocoder's `/search` URL. Unset: the public instance
  `https://nominatim.openstreetmap.org/search`. Empty or `off`: the search is switched off and the
  forms only show the manual fields and "Gebruik mijn huidige locatie".
- The app follows the public instance's usage policy: one request per second for the whole
  server (further searches wait briefly, then are refused), identical searches are cached in
  memory for 24 hours, requests time out after 5 seconds and carry the User-Agent
  `Tijdsregistratie/<version> (+https://github.com/edugolo/tijdsregistratie)`. The public instance
  is meant for light use only. A school group that sets up a handful of schools is fine.
- For heavier or guaranteed use, host your own Nominatim (or another service that answers the
  Nominatim `jsonv2` format) and set `GEOCODER_URL` to it, for example
  `http://nominatim.internal:8080/search`. Photon is not compatible as is: its answers have a
  different format.
- Search text is never logged. Failures show the user a generic message.
- `/api/geocode` is rate limited to 30 requests per minute and client address, on top of the
  global one request per second upstream.

## Web Push notifications

The app can send notifications to the phones of employees who switch them on ("Meldingen" card on
the start screen). The first notice is "Nog aan het werk?" for somebody who forgot to stop. Web
Push is off until both variables below are given.

1. **Generate the sender's key** with mode 0600, like the other key files:

   ```sh
   (umask 077; admin generate-vapid-key > /etc/tijd/vapid.key)
   ```

   The file holds one line `vapid:<base64url>` (empty lines and `#` comments are ignored). The
   public key printed on stderr is not secret and is not needed anywhere: the server derives it
   from the private key and hands it to the browser. Keep the key: browsers subscribe to the
   public key of the server, so a new key makes every existing subscription useless until people
   switch the notifications on again.

2. **Configure the app server** with two variables:

   | Variable | Meaning |
   | --- | --- |
   | `VAPID_KEY_FILE` | path of the file above; the app warns at startup when group or others can read it |
   | `VAPID_SUBJECT` | the operator's contact for the push services: `mailto:ict@example.org` or an `https://` URL |

   Both or neither: one without the other stops the server at startup, naming the variable.

3. **Without them Web Push is disabled**: the server logs `notice schedulers started` with
   `web_push=false` once at startup and the app shows no push opt-in. The schedulers then only do
   something when the [e-mail channel](#e-mail-notifications) is on. To disable Web Push again,
   remove the variables.

What is stored and sent:

- `push_subscription` holds, per browser that opted in, the push service's endpoint URL and the
  browser's keys, both encrypted like other personal data (associated data
  `push_subscription || endpoint | keys || row id`), and an HMAC of the endpoint (blind-index key) so
  subscribing the same browser twice updates one row. A person keeps at most 10 browsers.
  Subscriptions are deleted when the push service answers 404 or 410, when the person switches the
  notifications off, when the person is deactivated, and after 10 failed sends in a row. Rotating
  the data key (`admin rotate-key`) re-encrypts them; one that cannot be decrypted is skipped.
  When sending, a subscription that fails to decrypt is deleted, except when its key version is
  missing from the key file: that row is kept and an error is logged, so keep every key version
  that rows still use until `rotate-key` reports nothing left to re-encrypt.
- `push_notice_sent` holds person id, kind and local day of each notice, so a notice goes at most
  once per person per day, also with several instances. Rows older than 90 days are removed by the
  daily purge.
- The text of a notice ("Je bent om 07:42 gestart ...") is encrypted for the browser (RFC 8291)
  and delivered through the browser vendor's push service; it is not stored. Endpoints are never
  logged, only subscription ids.
- The server connects to the endpoint a browser reports. To keep that from being used against your
  own network, an endpoint must be `https` on the default port, without credentials and on a host
  that is not local; the connection itself only goes to public addresses (a name that resolves to
  a private address is refused), and redirects are not followed. Proxy environment
  variables (`HTTP_PROXY`, `ALL_PROXY` ...) are not used for push deliveries.
- `push_event_notice` holds person id, event id and kind of each notice about one event (an early
  or late stop), so it goes at most once per manager and stop; ids only, purged after 90 days.
- Notices to managers (a second scheduler, every minute; both schedulers share one limit of 4
  people at a time): "Vroeger gestopt" / "Later gestopt" goes about 10 minutes after the stop (not
  for a stop made by a correction) to the managers of the school that decides that day (not to HR
  or admins), "Opvolging klaar" goes from 07:00 on the first day of a new follow-up period to the
  managers (their schools) and HR (all schools) with people outside the margin. The stop notice
  names the employee ("Jan Peeters stopte 25 min vroeger dan het contract.") and says "Er is een
  reden." when a reason exists, never the reason. The name is read (decrypted) at send time and
  only travels in the encrypted payload; it is not stored. The follow-up notice carries a count and
  the period only. There is one switch per person; staff switch it on under Instellingen, Mijn
  toestellen.
- A notice is claimed before it is sent, so it goes at most once: a send still running when the
  server stops keeps its claim and that notice is not sent afterwards.
- The scheduler checks every 5 minutes. "Forgot to stop" fires when the open day has worked the
  contract of that day plus the margin plus 30 minutes, or when "Niet gestopt na" is reached
  (the moment "Niet gestopt" shows on Vandaag), whichever comes first. On a day off, or without
  contract time, only the second applies.

## E-mail notifications

Optional and off by default. The notices that go by Web Push (forgot to stop, early or late stop,
closed follow-up period) can also go by e-mail to people who have no Web Push subscription and an
e-mail address. It works with or without Web Push configured.

1. **Set it up** as an admin under Instellingen, E-mail: switch on "Meldingen ook per e-mail
   versturen" and fill in the SMTP server, port, security, user name and password, sender address
   and sender name.

   | Security | Usual port | Use |
   | --- | --- | --- |
   | STARTTLS | 587 | the default, most providers |
   | TLS | 465 | TLS from the first byte |
   | Geen | 25 | only for a server on the same machine (`localhost`, `127.0.0.1`); refused otherwise |

   Certificates are checked against the public web roots, so the server needs a certificate from a
   public authority.
2. **Check it** with "Testmail sturen": the mail goes to your own address, which you set under
   Instellingen, Mijn toestellen, "E-mailadres voor meldingen" (shown once the channel is switched on
   and saved). Save before testing: the test uses the saved settings.
3. **People** set their own address under "Meldingen" on the start screen (staff: Mijn toestellen).
   They get a 6-digit code by mail (valid 30 minutes, 5 tries, at most 3 codes a day) and the
   address only counts after they typed it ("Bevestigd"). There is no per-person opt-out of the
   channel yet: anybody with a confirmed address and without Web Push gets the notices. Removing the
   address stops the mails. The test mail needs your own confirmed address and is limited to one per
   30 seconds. Addresses that were stored before the confirmation existed are not confirmed: those
   people must enter their address again and confirm it (until then they get no mail). A server name that points to this machine, a link-local or the cloud metadata address
   is refused.

Notes for the operator:

- The settings are in the database, not in environment variables. The user name and the password are
  stored encrypted with the data key (like other personal data) and never returned to the browser;
  the password is shown as "Wachtwoord ingesteld". `admin rotate-key` re-encrypts them with the other personal fields (it reports "e-mail server
  credentials"). Addresses of
  people are encrypted in `person.email_enc`.
- **Deliverability is yours**: set up SPF and DKIM (and DMARC) for the sender's domain at the
  provider that sends the mail, also when you use a relay: the receiving servers judge the sender
  address, not the relay. Without them the mails land in spam. The app sends short plain-text mails (a subject, two or three
  lines and a link to the app, built from `APP_ORIGIN`) without images, HTML or tracking.
- **Providers without a password login.** Some providers switch off SMTP login with a user name
  and password. The app deliberately supports only standard SMTP and has no provider-specific
  login (no OAuth). An organisation whose provider does this uses an SMTP relay of that provider
  (for example a connector restricted to the public IP address of this server, without a
  password: leave user name and password empty) or another standard SMTP service.
- The server name is looked up once per mail and at most 4 of the addresses that pass the checks
  are tried in turn, but only when no connection can be made (refused, no answer in 5 seconds, TLS
  handshake failure). Once the server is reached the mail goes over that connection and its answer
  is final: a mail is never sent again to another address. A whole mail gets 30 seconds. What an
  answer means depends on the step it answers:
  - greeting, STARTTLS, login (AUTH) and sender (MAIL FROM): a permanent refusal stops the run
    (outcome "config"; every mail would fail the same way), a temporary one (4xx) skips the rest of
    the run and is tried again at the next run (outcome "failed"). A server that does not offer
    STARTTLS when "STARTTLS" is chosen is a configuration problem too.
  - recipient (RCPT TO): a permanent refusal drops only that person's notice ("invalid"), whatever
    the code, so also 5.7.x there; a temporary one (4xx) is tried again at the next run for that
    person only ("deferred"), the rest of the run goes on.
  - message (DATA and the end of the message): with an enhanced status code 5.1.x or 5.2.x (a full
    mailbox) drops that notice, except 5.1.7, 5.1.8 and 5.2.3; every other code (such as 5.3.x
    message too big, or 5.7.x policy) stops the run. Without an enhanced code 550 to 553 drop the
    notice and other permanent answers stop the run. A temporary answer (4xx) is "deferred".
  A run in which the server refused every recipient (at least three mails) logs one warning to
  check the settings.
- Each notice is claimed before it is sent and goes at most once, by one channel; when the mail
  cannot be sent the claim is given back and the next run tries again. A whole mail gets 30
  seconds. The log says only person ids and the outcome ("invalid", "failed", "deferred" or "config"), never an address.
- The server connects to the host that an admin fills in; only admins can change it.

## Key file permissions and blob format

The app logs a warning at startup, and the admin CLI prints one on stderr, when `DATA_KEY_FILE`,
`BLIND_INDEX_KEY_FILE` or `VAPID_KEY_FILE` is readable or writable by group or others (use `chmod 600`).

- Key files must be readable by the app user only (`chmod 600`). The `crypto` crate provides
  `check_permissions(path)`, which returns a warning when group or others can access the file; the
  app and the admin CLI log it at startup.
- The key version byte of every encrypted blob is part of the AEAD associated data. Blobs written
  before this change cannot be read; there was no production data when it was introduced. A database
  that already holds encrypted data from an older build has to be re-created.

## Export columns after an upgrade

The shipped export profiles `generic-csv` and `generic-xlsx` now end with two extra columns,
`group` and `group_cost_centre` (Instellingen > Vestigingen > Groepen); they are empty for a site
without a group. A file layout that a payroll import expects is not affected: custom profiles keep
the columns they list, and the new fields (`group_name`, `group_cost_centre`) are only added to a
custom profile when you add them. If you import the generic files with a fixed layout, check that
the importer ignores the two trailing columns, or use a custom profile.

## Reviewing impersonations

An admin can look along as an employee or manager (view-only, 30 minutes at most). Every session of
looking along is a row in `impersonation`; the reason is encrypted, so it is only readable through
the application's key. Review with SQL (ids and times only):

```sql
-- who looked along as whom, when and how it ended (end_reason: ended, expired, logout, revoked,
-- replaced; open rows past expires_at: the session lapsed)
SELECT admin_id, target_id, started_at, expires_at, ended_at, end_reason
FROM impersonation ORDER BY started_at DESC;

-- what happened meanwhile: every request (and every refused one) with the function path
SELECT at, action, changed_fields
FROM audit_log
WHERE action IN ('impersonation.start', 'impersonation.end', 'impersonation.request',
                 'impersonation.refused')
  AND actor_id = '<admin id>' AND entity_id = '<target id>'
ORDER BY at;
```

`impersonation.refused` rows are attempts to change something while looking along; the server
refused them. Rows in `impersonation` cannot be changed or deleted afterwards, except that an open
row is ended once. The design is in `docs/plan.md`.

## Deployment

The `deploy/` directory holds a multi-stage `Dockerfile` and a `compose.yaml` (app and PostgreSQL);
the README has the quick start. This section covers running it for real.

### Reverse proxy and TLS

Passkeys require HTTPS (except on `http://localhost`). Terminate TLS in a reverse proxy and forward
to the app, which the compose file publishes on `127.0.0.1:${HOST_PORT}` only.

- Set `APP_ORIGIN` to the final public origin (`https://...`, no path) **before first use**.
  Passkeys are bound to that domain: changing it invalidates every registered passkey.
- Keep `COOKIE_SECURE=true` (the default) for an `https` origin.
- Set `TRUST_PROXY_HEADERS=true` only when the proxy overwrites `X-Forwarded-For` and is the only
  way to reach the app. Otherwise clients can spoof their address and bypass the per-address rate
  limit on `/api/auth/*`.
- Forward the `Host` header unchanged and enable WebSocket/HTTP streaming as needed by your proxy.
- Optional hardening: restrict `/api/health` to the local network or the proxy.

### Backups

- **Database:** `pg_dump` the database on a schedule, for example
  `docker compose -f deploy/compose.yaml exec -T db pg_dump -U "$POSTGRES_USER" "$POSTGRES_DB" | gzip > tijd-$(date +%F).sql.gz`.
  Test a restore regularly.
- **Keys:** back up `secrets/` (both key files) **separately** from the database dumps, offline or in
  a separate secret store. Restoring a dump without the matching key leaves all personal data
  unreadable, and storing both together makes the encryption pointless.
- Back up again after every key rotation (the data key file gains a line).

### Upgrades and migrations

```sh
git pull
docker compose -f deploy/compose.yaml --env-file .env up -d --build --wait
```

Pending database migrations are applied automatically at startup (and by every `admin` command
except `generate-key`). Take a database backup first. The old container keeps serving until the new
one is built; there is a short gap while it restarts.

### Running the admin CLI

The image contains the `admin` binary; run it with the same environment and key files as the app:

```sh
docker compose -f deploy/compose.yaml --env-file .env run --rm app admin bootstrap-admin --name "Example Admin"
docker compose -f deploy/compose.yaml --env-file .env run --rm app admin setup-code
```

The container user must be able to read the key files (see `APP_UID` / `APP_GID` in
`config/example/.env.example`; rootless Docker needs `0`/`0`). To import the organisation file, mount it:
`run --rm -v "$PWD/organisation.toml:/tmp/organisation.toml:ro" app admin import-config --file /tmp/organisation.toml`.

### Purge of coordinates

The app purges coordinates daily by itself (see "Purging coordinates" above); there is nothing to
schedule. For a manual run: `docker compose -f deploy/compose.yaml --env-file .env run --rm -T app admin purge-locations`.
