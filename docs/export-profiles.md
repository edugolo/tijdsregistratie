# Export profiles

The `export` crate turns neutral rows (one per person per day per kind) into a CSV or XLSX file
described by a declarative TOML **profile**. No code is needed to adapt a profile. Shipped profiles
live in `config/export-profiles/`; copy one and edit it.

Output is deterministic: rows are ordered by person key, date, kind and site, regardless of input
order, and every export has a SHA-256 checksum of its bytes.

## Writing a profile

```toml
profile_version = 1          # required, must be 1
name = "My profile"          # required
description = "..."          # optional
format = "csv"               # csv | xlsx
```

Unknown keys, unknown fields and invalid values are rejected with a clear message; all validation
problems are listed together.

### Options

| Key | Values | Default | Notes |
| --- | --- | --- | --- |
| `format` | `csv`, `xlsx` | required | |
| `encoding` | `utf-8`, `windows-1252` | `utf-8` | csv only. A value with a character that cannot be encoded blocks the export, see below. |
| `bom` | bool | `false` | utf-8 byte order mark (helps Excel open UTF-8 CSV). |
| `separator` | one ASCII char | `;` | csv only. Not a quote or newline; must differ from `decimal_separator`. |
| `quote` | `necessary`, `always` | `necessary` | csv only. |
| `line_ending` | `crlf`, `lf` | `crlf` | csv only. |
| `decimal_separator` | `,` `.` | `,` | csv only; xlsx stores real numbers. |
| `header` | bool | `true` | Write the header row. |
| `sheet_name` | text, max 31 chars | `Export` | xlsx only. |
| `granularity` | `per_day`, `per_period` | `per_day` | See below. |
| `time_basis` | `registered`, `contract` | `registered` | Which minutes the `amount` field uses: worked or contract. |
| `rounding` | `none`, `nearest_five_minutes`, `nearest_quarter_hour`, `up_quarter_hour`, `down_quarter_hour` | `none` | Applied per day to worked and contract minutes. |
| `skip_zero` | bool | `false` | Drop rows whose `amount` is zero. |

**Granularity.** `per_day`: rows with the same person, date, kind (and site, only when a `site_code`
column exists; and group, only when a group column exists; and steering group, only when a steering
group column exists) are merged: minutes are summed, start is the earliest, stop the latest. Upstream should
therefore give contract minutes on one row per day only. `per_period`: after the per-day merge and
rounding, minutes are summed per person and kind, and per steering group when a steering group
column exists (one line per person, kind and group); `date`, `start`, `stop`, `site_code`,
`group_name`, `group_cost_centre` and `source_mode` are not available (use `period_from` / `period_to`).

### Code mapping

```toml
[codes]
worked = "100"        # required when a `code` column is used

[codes.absence]
VAC = "200"           # absence code -> output code
```

An absence row without a mapping fails the export (`MissingCode`); nothing is dropped silently.

### Columns

Ordered list; each column has a `header`, a `field` and an optional `format`.

```toml
[[columns]]
header = "datum"
field = "date"
format = "%d/%m/%Y"
```

| Field | Content | Format |
| --- | --- | --- |
| `person_key` | payroll / contract number | none |
| `person_name` | name | none |
| `contract_type` | code of the person's contract type (Instellingen > Contracttypes), empty if none | none |
| `site_code` | site (cost centre), empty if none | none |
| `group_name` | name of the group the site belongs to (Instellingen > Vestigingen > Groepen), empty if none | none |
| `group_cost_centre` | cost centre of that group, empty if none | none |
| `steering_group_code` | code of the steering group (sturingsgroep) the day belongs to, empty if none; also available per period | none |
| `steering_group_name` | name of that steering group, empty if none; also available per period | none |
| `date` | day | strftime, default `%Y-%m-%d` |
| `start`, `stop` | clock times, empty if missing | strftime, default `%H:%M` |
| `break`, `worked`, `contract` | durations | duration, default `hours_decimal` |
| `amount` | `worked` or `contract` per `time_basis` | duration |
| `code` | output code from `[codes]` | none |
| `source_mode` | `registered` or `contract` | none |
| `period_from`, `period_to` | export period | strftime |
| `organisation` | organisation name | none |
| `blank` | always empty; for fixed-position layouts | none |

Duration formats: `minutes` (integer), `hours_decimal` (2 decimals), `hours_decimal(n)` with n 0..6
(half-up rounding), `hh:mm`. In XLSX, dates are real date cells (the strftime pattern is translated to an
Excel number format; `%Y %y %m %d %b %B` are supported, anything else falls back to `yyyy-mm-dd`), and
`minutes` / `hours_decimal` are numeric cells; `hh:mm` and times are text.

## Steering groups

A day belongs to the steering group of the school where it started (see "Steering groups" in
`docs/plan.md`); `steering_group_code` and `steering_group_name` hold it. The shipped profiles
`generic-csv` and `generic-xlsx` end with these two columns. From the day the organisation first
links anybody to a steering group, a profile with such a column cannot be exported while a day has
no link at all (nothing is produced; the staff app lists the people). A person put in no group on
purpose does not block: the columns stay empty. Days before that first link never block. An export can also be made per steering group (Export
screen, or `steering_groups` on the API): it then holds the days that belong to the chosen groups
only, whichever school they were worked at, and every school where somebody worked on those days
must be validated for them. Everybody with a day in the period without any link blocks it, and an
export without a single row is refused.

Limits: changing a person's employee sites can move the group of past days without registrations,
and renaming a steering group changes the output of profiles that include `steering_group_name`,
so `verify` of older batches is then false.

## Spreadsheet formula injection

A name such as `=HYPERLINK(...)` would run as a formula when HR opens a CSV in Excel or Calc. The CSV
writer therefore puts a single quote in front of every **text cell and header** whose first character
(no trimming) is `=`, `+`, `-`, `@`, a tab or a carriage return (OWASP guidance). Not escaped: numeric
columns (`minutes`, `hours_decimal`, which are written as numbers) and a text that is a plain number,
meaning an optional `-`, digits, and optionally one `.` or `,` with more digits (`-5`, `-5,25`). So
`+5`, `-`, `-5-5`, `-1e3` and ` =1` (leading space) are written as `'+5`, `'-`, ... and ` =1`
respectively; only the first character counts. Quoting by the CSV rules happens after this.
The quote is part of the file: payroll software that imports the text sees it. XLSX writes every text
as a string cell, never as a formula, so it needs no escaping. Golden tests cover each shipped profile
with malicious values.

## Unencodable characters

With `encoding = "windows-1252"`, a person whose name, payroll number or cost centre holds a character
that does not exist in windows-1252 does not fail the whole export with an anonymous error: the
engine reports `UnencodablePersons` with the payroll numbers of the affected rows. The app turns this
into a problem in the preview (like a missing payroll number): the staff screen lists the persons by
name so HR can fix the data, and the download stays blocked. The API answers `409` and names nobody.
A header that cannot be encoded is a profile error. Nothing is replaced or dropped silently.

## Which days are exported

In the app (not in the engine, which only renders the rows it gets):

- Only days **before today** in the organisation time zone are exported; later days may still
  change. They are not "unvalidated problems" either, so "this week" and "this month" export the
  finished days and the preview says "Dagen vanaf vandaag worden niet meegenomen." The batch records
  the cut period, so it still verifies later.
- Days are exported under the site where they were worked (the site of the day's first event; its
  cost centre fills `site_code`) and need that site's validation. A day without events (contract)
  falls under the person's first selected site.
- At most 200 000 rows per export, and two exports are generated at the same time on the server
  ("busy, try again" otherwise); API exports are also limited to 10 per minute per key.

## Rows without a payroll number

If any row has an empty `person_key`, the export fails with `MissingPersonKey` listing the persons.
People are never silently dropped.

## Shipped profiles

- `generic-csv`: all fields, one row per person per day, `;`, decimal comma, UTF-8.
- `generic-xlsx`: the same as one typed Excel sheet.

The shipped profiles have no `contract_type` column: their layout stays as it is, so files made
earlier keep verifying. To hand the contract type code to your payroll software, copy a profile and
add a column with `field = "contract_type"`. The cell holds the code (also of a type that was
deactivated after it was assigned) or stays empty. Like the payroll number, it is the person's current
type at export time, so changing someone's type makes older batches fail `export_verify`.

## Payroll provider layouts

A payroll provider's import layout is not shipped: an admin defines it as a custom profile (copy a
shipped profile, edit the TOML). For fixed-position layouts, use `blank` for the columns that must
stay empty (`header = ""` gives an empty header cell). The knobs: `format` (CSV or XLSX), `sheet_name`,
`separator`, `encoding` and `bom`, `header`, `decimal_separator`, the `date` format, decimal hours
(`hours_decimal(n)`), column order and headers, `[codes]` for presence and absence codes, `rounding`
and `skip_zero`.

## Via the API

A key with the scope `export-profiles:write` (not restricted to sites) can create and replace
custom profiles; `export:read` lists them. The TOML travels as a JSON string:

```sh
curl -X POST https://tijd.example.org/api/v1/export-profiles \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  --data "$(jq -n --arg toml "$(cat my-profile.toml)" '{name: "My payroll", toml: $toml}')"
# 201 { "key": "<uuid>", "name": "My payroll", "format": "csv", ... }

curl -X PUT https://tijd.example.org/api/v1/export-profiles/<uuid> \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  --data "$(jq -n --arg toml "$(cat my-profile.toml)" '{name: "My payroll", toml: $toml}')"
```

An invalid profile gives `400` with `problems` (`code`, `message` and the values involved). See
`docs/api.md`.

## Custom profiles and batches in the app

Admins can start a new profile, load its TOML from a `.toml` file (up to 64 KiB, UTF-8; the name is
taken from the file when left empty) or copy a shipped profile, and edit the TOML (validated with the same rules before saving, all
problems listed) and deactivate it; HR and admins use profiles for exports. Custom profiles live in
the `export_profile` table; deactivating one keeps its history. Every export is recorded as a batch
(profile, period, sites, time basis, row count, SHA-256, who or which API key) without the file or
any personal data. A file's "generated at" stamp is the end of the period, so regenerating a batch
gives the same bytes; `export_verify` compares the checksum (it differs when the profile was edited,
a period was reopened or the hours changed).
