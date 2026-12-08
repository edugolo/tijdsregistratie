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
- **Open questions:** the order between site, staff group and contract type when they disagree
  (proposal: organisation, contract type, site, staff group, person; the most specific wins);
  whether a person can be in more than one staff group and what then decides; schedules that rotate
  (week A and week B, school weeks versus holidays); who may set what (proposal: admins set the
  organisation, sites and groups, HR the group schedules, a manager the people of their own sites;
  whether a personal agreement needs a second approval); whether a higher level can lock a setting
  so it cannot be overridden below.

### Forgot to stop: manager notice

The employee gets "Nog aan het werk?" when the day runs past the contract plus margin plus 30
minutes. Still to do: tell the manager too when the employee does not react.

### E-mail follow-ups

- **Mail servers without basic authentication.** Some providers turn SMTP AUTH with a user name and
  password off (Microsoft 365 by default from December 2026). The app stays vendor neutral: no
  provider-specific login such as OAuth. Such an organisation uses an SMTP relay of its provider
  (for example a connector restricted to the server's address) or any other standard SMTP service.
  Document this for operators.
- **Sharper error classification.** The SMTP library does not say which command a 5xx answer
  belongs to: read the enhanced status code (5.1.x for the recipient, 5.7.x for the sender or a
  policy) so a refused sender stops the run instead of dropping notices, and a full mailbox (552)
  does not stop mail for everyone else. Try every checked address of the mail server in turn
  instead of only the first.

### Open questions for the organisation

- **Days off in the payroll export.** Today a day off (public holiday, collective closure, bridge
  day) of a person on a contract schedule is exported with 0 worked and 0 contract minutes. Payroll
  in Belgium, the Netherlands, France, Germany, Spain and Sweden usually expects the contract
  minutes on such a day as a typed paid absence (with its own code), not as 0: a public holiday on
  a normal working day is paid, and a collective closure is paid, taken from annual leave or
  unpaid depending on the sector or collective agreement. In Belgium a public holiday on a day the
  person does not work gives a replacement day. Proposal: keep the contract minutes as an absence
  with a configurable code per kind of day off and a choice per kind (paid, taken from leave,
  unpaid). This fits the absence types planned for the absence and leave module. To ask the payroll
  provider: which absence codes the import accepts, whether it computes holidays and replacement
  days itself, what "contract minutes" means to it, how collective closures and work on a public
  holiday are handled, and whether staff paid by another body are left out of the export.
- **Dimona (parked).** The employer declares the start and end of employment to the national
  social security office, at the latest when work starts; it may mandate a social secretariat.
  Flexi-jobs with an oral agreement are declared per day with a start and end hour, and a later
  stop must be corrected within 8 hours. A time registration could warn before such deadlines pass,
  or prepare the data. Parked until it is known who files it today, which worker types occur
  (ordinary contracts and teaching staff, students, flexi-jobs) and whether the app should only warn,
  prepare data, or file itself.

### Decided

- Clock notes stay out of the payroll export.
- Typed enrollment codes work for every device, as today.
- The second notification channel is Web Push (for installed apps); e-mail is optional and
  switched on by an admin.
- Manager notices may name the employee.
- Sites are called "vestiging" everywhere; the word is fixed, not chosen per organisation.
- No regional-manager role: a site can have several managers and a manager several sites.
