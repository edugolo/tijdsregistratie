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
column exists) are merged: minutes are summed, start is the earliest, stop the latest. Upstream should
therefore give contract minutes on one row per day only. `per_period`: after the per-day merge and
rounding, minutes are summed per person and kind; `date`, `start`, `stop`, `site_code` and
`source_mode` are not available (use `period_from` / `period_to`).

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
| `date` | day | strftime, default `%Y-%m-%d` |
| `start`, `stop` | clock times, empty if missing | strftime, default `%H:%M` |
| `break`, `worked`, `contract` | durations | duration, default `hours_decimal` |
| `amount` | `worked` or `contract` per `time_basis` | duration |
| `code` | output code from `[codes]` | none |
| `source_mode` | `registered` or `contract` | none |
| `period_from`, `period_to` | export period | strftime |
| `organisation` | organisation name | none |

Duration formats: `minutes` (integer), `hours_decimal` (2 decimals), `hours_decimal(n)` with n 0..6
(half-up rounding), `hh:mm`. In XLSX, dates are real date cells (the strftime pattern is translated to an
Excel number format; `%Y %y %m %d %b %B` are supported, anything else falls back to `yyyy-mm-dd`), and
`minutes` / `hours_decimal` are numeric cells; `hh:mm` and times are text.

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
- `acerta-kalender`: see below.

The shipped profiles have no `contract_type` column: their layout stays as it is, so files made
earlier keep verifying. To hand the contract type code to your payroll software, copy a profile and
add a column with `field = "contract_type"`. The cell holds the code (also of a type that was
deactivated after it was assigned) or stays empty. Like the payroll number, it is the person's current
type at export time, so changing someone's type makes older batches fail `export_verify`.

## Acerta

Acerta Connect imports through configurable import definitions; the exact layout is not public (see
`docs/export-acerta.md`). `acerta-kalender` is an **inferred** layout:
`overeenkomst;datum;looncode;uren`, one row per employee per day per looncode, decimal comma, ISO date,
UTF-8. The person key must hold the Acerta overeenkomstnummer. The looncode `100` is a placeholder
(marked TODO in the file).

Knobs to change once Acerta's import definition is known: `separator`, `encoding` (maybe
`windows-1252`) and `bom`, `header`, `decimal_separator`, the `date` format (`%d/%m/%Y` is the likely
alternative), column order and headers, `[codes]` for presence and absence looncodes, `rounding`,
`skip_zero`, and `format = "xlsx"` if Excel is preferred.

What to ask Acerta:

1. The technical specification of the calendar import and a sample import definition (text or Excel).
2. Whether a standard definition exists or one is set up per customer.
3. The looncodes for presence and each absence type used by this employer.
4. Whether begin/end times are accepted or only date + looncode + hours.
5. Access to the REST API for prestaties, if available.

## Custom profiles and batches in the app

Admins can copy a shipped profile, edit its TOML (validated with the same rules before saving, all
problems listed) and deactivate it; HR and admins use profiles for exports. Custom profiles live in
the `export_profile` table; deactivating one keeps its history. Every export is recorded as a batch
(profile, period, sites, time basis, row count, SHA-256, who or which API key) without the file or
any personal data. A file's "generated at" stamp is the end of the period, so regenerating a batch
gives the same bytes; `export_verify` compares the checksum (it differs when the profile was edited,
a period was reopened or the hours changed).
