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

### v0.5.0

Planned for v0.5.0 (the v0.4.0 scope was cut on 2026-12-10: what was built shipped, the rest moved
here). Codes and labels of a payroll provider are configuration of the organisation (TOML import,
editable in the UI, exportable), never code or shipped defaults.

- **Settings UI for the catalogues** (absence kinds, activities, staff kinds) with TOML import and
  export from the screen; the organisation, overtime and export settings in the TOML file.
- **Contract type flags in the screen:** "clocks" and "accrues overtime" exist since 0.4.0 (API and
  TOML import) but the contract types screen cannot set them yet.
- **Shareable views:** every filter and view state in the URL (see `AGENTS.md`, "URL state").
- **A searchable site filter** that scales to many sites; break per weekday as a select (inherit,
  no break, fixed steps, keeps an odd value).
- **Today:** the summary tiles open their list; a "has worked" tile (started and stopped today).
- **Hours, first page:** start and stop (not the break), worked marked when it differs from the
  contract (contract in brackets), overtime, site and the reason for a deviation; real tabs.
- **Calendar per person:** a month view with the schedule, absences and overtime, editable ahead.
- **Absence kinds** chosen per day instead of entering hours, with a payroll code per kind; public
  holidays may be left to the payroll provider (configurable per kind).
- **Personal agreements:** the person level of the settings cascade above.
- **Overtime banking:** overtime builds a balance per person and can be taken later; accrual and
  taking are configurable kinds with their own export codes; off, automatic or approved.
- **Planned overtime and planned exceptions** entered ahead by managers: no early or late signal,
  and the hours stay apart from the balance.
- **Activities / cost centres** (for example supervision and cleaning) to split a person's hours.
- **Validation per person**, shown and done per steering group, with an interim validation by a
  stand-in manager; never one's own hours (a manager who also works is validated by HR or another
  manager). An export with unvalidated people is blocked by default (`export_unvalidated = "warn"`
  as an organisation setting).
- **Export choice** between the schedule and the worked hours.
- **Managers who clock their own time:** a person with a site, employee or manager, can start and
  stop; today the people screen swaps the employee role for the manager role, which leaves a
  manager without a site to clock at.
- **Accounting for a missing registration:** the employee proposes the real time and a reason for
  a forgotten start or stop, the manager approves (writing the correction) or rejects it with a
  reason (`docs/plan.md`).
- **Web Push for new messages** ("Je hebt een nieuw bericht van ..."), without the message text.
- **Person modal** as one form with tabs and a save button (mockup 01), if the organisation wants it.

Still open with the organisation: automatic versus approved overtime and limits, who validates a
person (the steering group's manager or the local manager), whether a site's manager sees the days
of people of other groups who worked there, a change of steering group within a month, the
validation rhythm, when to export the schedule, how activities are chosen, who enters absences,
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
