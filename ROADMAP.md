# Roadmap

The product is not finished yet; versions stay below 1.0 until it is. Items are not ordered by
priority. Design details live in `docs/plan.md`.

What shipped, per release, is in `CHANGELOG.md`.

## Planned

### Map of the registration location, further options

Distance and direction of a flagged registration shipped (see the changelog). Two richer options
remain possible later: map tiles proxied and cached by the server with OpenStreetMap attribution
(a real map without the browser contacting a third party; respects the tile usage policy only with
caching), or a link that opens the coordinates on openstreetmap.org (cheapest, but sends the
coordinates to a third party when used).

### Settings cascade: organisation, site, staff group, contract type, person

Settings inherit like organisational units: the organisation sets the defaults, a site may override
them, a staff group may override them, and a person may override them again. Every setting shows
whether it is inherited or overridden and from where, and can be reset to inherit. Overrides are
audited.

- **Staff groups** are groups of people, for example restaurant or maintenance staff, and may span
  sites. They are not the same as site groups (campuses), which group places.
- **Contract types** (full time, 4/5, half time, ...) already carry the minutes per weekday. They
  become the base of the schedule in the cascade instead of a separate mechanism.
- **Personal agreements and schedules** are person-level overrides: for example a fixed earlier end
  on one weekday, a later start, or a part-time schedule that differs from the group. They have a
  validity period and a reason, so an agreed early or late stop no longer counts as early or late.
- **Candidates:** the start and stop margin, the schedule per weekday, fixed breaks, the follow-up
  frequency, the forgot-to-stop notice, how strict the location check is, e-mail notices (on or off
  per person), and the e-mail sender name per site.
- **Rule for people on several sites:** the site of the day's first registration decides the
  site level, the same rule as for days off; group and person settings apply everywhere.
- **Answered:** admins set the organisation, sites and steering groups; a manager sets the people
  of their own sites and steering groups and approves personal agreements.
- **Open questions:** the order between site, staff group and contract type when they disagree
  (proposal: organisation, contract type, site, staff group, person; the most specific wins);
  whether a person can be in more than one staff group and what then decides; schedules that rotate
  (week A and week B, school weeks versus holidays); whether HR may set everything; whether a
  higher level can lock a setting so it cannot be overridden below.

### v0.4.0

Everything below goes into v0.4.0. Codes and labels of a payroll provider are configuration of the
organisation (TOML import, editable in the UI, exportable), never code or shipped defaults.

- **Shareable views:** every filter and view state in the URL (see `AGENTS.md`, "URL state").
- **Edit panels become modals** on every staff screen; a searchable site filter that scales to many
  sites; break per weekday as a select (inherit, no break, fixed steps, keeps an odd value).
- **New version notice** (on focus and a poll about once a minute, with a reload action) and an
  "About" entry in the settings with the running version.
- **Today:** the summary tiles open their list; a "has worked" tile (started and stopped today).
- **Start at any site of the organisation**, whatever the person's steering group; the site is shown
  on Today and Hours and marked when it is not the person's default site.
- **Rights:** admins set the organisation, sites and steering groups; a manager manages the people of
  their own sites and steering groups and approves personal agreements.
- **Hours, first page:** start and stop (not the break), worked marked when it differs from the
  contract (contract in brackets), overtime, site and the reason for a deviation.
- **Calendar per person:** a month view with the schedule, absences and overtime, editable ahead.
- **Absence kinds** (sick leave, holiday, public holiday and replacement day, work accident, short
  leave, ...) as a configurable catalogue with a payroll code per kind; chosen per day instead of
  entering hours. Public holidays may be left to the payroll provider (configurable per kind).
- **Overtime banking:** overtime builds a balance per person and can be taken later (for example in
  school holidays); accrual and taking are configurable kinds with their own export codes.
- **Planned overtime and planned exceptions** entered ahead by managers: no early or late signal,
  and the hours stay apart from the balance.
- **Activities / cost centres** (for example supervision and cleaning) to split a person's hours.
- **Validation** redesigned (per person or per steering group; an interim validation by a
  stand-in manager) and an export choice between schedule and worked hours.
- **Follow-up fix:** contract days before a person existed no longer count as missing hours.

Still open with the organisation (questionnaire 3): automatic versus approved overtime and limits,
the validation level, when to export the schedule, how activities are chosen, who enters absences,
whether students and flexi-jobs clock in, e-mail notice content, and the settings that may differ
per site or person.

### Parked

- **Employment declarations (Dimona and similar).** Not before 0.5.0, maybe never. The employer
  declares the start and end of employment to the social security office; for ordinary contracts
  the payroll provider files it. Flexi-jobs and students are declared per day and corrected within
  hours, which a time registration could warn about or prepare.

### Decided

- Clock notes stay out of the payroll export.
- Typed enrollment codes work for every device, as today.
- The second notification channel is Web Push (for installed apps); e-mail is optional and
  switched on by an admin.
- Manager notices may name the employee.
- Sites are called "vestiging" everywhere; the word is fixed, not chosen per organisation.
- No regional-manager role: a site can have several managers and a manager several sites.
