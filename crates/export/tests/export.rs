use std::io::Cursor;

use calamine::{Data, Reader, Xlsx, open_workbook_from_rs};
use chrono::{Datelike, NaiveDate, NaiveTime, TimeZone, Utc};
use export::{
    ExportError, ExportKind, ExportPeriod, ExportRow, Field, Profile, ProfileProblem,
    SHIPPED_PROFILES, SourceMode, render,
};

fn date(m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, m, d).unwrap()
}

fn time(h: u32, m: u32) -> Option<NaiveTime> {
    NaiveTime::from_hms_opt(h, m, 0)
}

// Test fixture builder: one positional argument per neutral-row field keeps the sample readable.
#[allow(clippy::too_many_arguments)]
fn row(
    key: &str,
    name: &str,
    contract_type: &str,
    site: &str,
    d: NaiveDate,
    start: Option<NaiveTime>,
    stop: Option<NaiveTime>,
    brk: u32,
    worked: u32,
    contract: u32,
) -> ExportRow {
    ExportRow {
        person_key: key.into(),
        person_name: name.into(),
        contract_type: contract_type.into(),
        site_code: Some(site.into()),
        group_name: None,
        group_cost_centre: None,
        steering_group_code: None,
        steering_group_name: None,
        date: d,
        start,
        stop,
        break_minutes: brk,
        worked_minutes: worked,
        contract_minutes: contract,
        kind: ExportKind::Worked,
        source_mode: SourceMode::Registered,
    }
}

/// Deliberately unsorted. 2026-03-29 is the DST switch in Belgium; the second Voorbeeld day is two
/// rows that must merge.
fn sample() -> Vec<ExportRow> {
    vec![
        row(
            "1002",
            "José Voorbeeld",
            "",
            "NORTH",
            date(3, 30),
            time(13, 0),
            time(15, 10),
            0,
            130,
            0,
        ),
        row(
            "1001",
            "Anna Example",
            "contractueel",
            "NORTH",
            date(3, 30),
            time(8, 0),
            time(12, 7),
            0,
            247,
            456,
        ),
        row(
            "1002",
            "José Voorbeeld",
            "",
            "SOUTH",
            date(3, 28),
            time(7, 30),
            time(15, 30),
            30,
            450,
            456,
        ),
        row(
            "1001",
            "Anna Example",
            "contractueel",
            "NORTH",
            date(3, 29),
            time(9, 0),
            None,
            0,
            0,
            456,
        ),
        row(
            "1001",
            "Anna Example",
            "contractueel",
            "NORTH",
            date(3, 28),
            time(8, 0),
            time(16, 30),
            30,
            480,
            456,
        ),
        row(
            "1002",
            "José Voorbeeld",
            "",
            "NORTH",
            date(3, 30),
            time(8, 0),
            time(10, 0),
            0,
            120,
            456,
        ),
    ]
}

fn period() -> ExportPeriod {
    ExportPeriod {
        from: date(3, 1),
        to: date(3, 31),
        generated_at: Utc.with_ymd_and_hms(2026, 4, 2, 9, 30, 0).unwrap(),
        organisation: "Example School Group".into(),
    }
}

fn shipped(id: &str) -> Profile {
    let (_, toml) = SHIPPED_PROFILES.iter().find(|(i, _)| *i == id).unwrap();
    Profile::from_toml(toml).unwrap()
}

const BASE: &str = r#"
profile_version = 1
name = "Test"
format = "csv"
"#;

fn custom(extra: &str) -> Profile {
    Profile::from_toml(&format!("{BASE}{extra}")).unwrap()
}

fn invalid_problems(extra: &str) -> Vec<ProfileProblem> {
    match Profile::from_toml(&format!("{BASE}{extra}")) {
        Err(ExportError::ProfileInvalid(v)) => v,
        other => panic!("expected ProfileInvalid, got {other:?}"),
    }
}

/// The English messages of the problems, as the public API shows them.
fn invalid(extra: &str) -> Vec<String> {
    invalid_problems(extra)
        .iter()
        .map(ToString::to_string)
        .collect()
}

// ---- profile parsing and validation ----

#[test]
fn shipped_profiles_parse() {
    for (id, toml) in SHIPPED_PROFILES {
        Profile::from_toml(toml).unwrap_or_else(|e| panic!("{id}: {e}"));
    }
}

#[test]
fn unknown_field_is_a_parse_error() {
    let err = Profile::from_toml(&format!(
        "{BASE}\n[[columns]]\nheader = \"x\"\nfield = \"salary\"\n"
    ))
    .unwrap_err();
    assert!(
        matches!(&err, ExportError::ProfileParse(m) if m.contains("salary")),
        "{err}"
    );
}

#[test]
fn unknown_key_is_a_parse_error() {
    let err = Profile::from_toml(&format!(
        "{BASE}\nseparater = \";\"\n[[columns]]\nheader = \"x\"\nfield = \"date\"\n"
    ))
    .unwrap_err();
    assert!(matches!(err, ExportError::ProfileParse(_)));
}

#[test]
fn bad_date_pattern_is_reported() {
    let errors = invalid("[[columns]]\nheader = \"d\"\nfield = \"date\"\nformat = \"%Q\"\n");
    assert!(
        errors.iter().any(|e| e.contains("bad date pattern")),
        "{errors:?}"
    );
}

#[test]
fn bad_duration_format_is_reported() {
    let errors = invalid("[[columns]]\nheader = \"d\"\nfield = \"worked\"\nformat = \"hours\"\n");
    assert!(
        errors.iter().any(|e| e.contains("unknown duration format")),
        "{errors:?}"
    );
}

#[test]
fn format_on_text_field_is_reported() {
    let errors = invalid("[[columns]]\nheader = \"d\"\nfield = \"person_key\"\nformat = \"%Y\"\n");
    assert!(
        errors.iter().any(|e| e.contains("does not take a format")),
        "{errors:?}"
    );
}

#[test]
fn code_column_needs_mapping() {
    let errors = invalid("[[columns]]\nheader = \"c\"\nfield = \"code\"\n");
    assert!(
        errors.iter().any(|e| e.contains("[codes] worked")),
        "{errors:?}"
    );
}

#[test]
fn blank_parses() {
    let p = custom("[[columns]]\nheader = \"\"\nfield = \"blank\"\n");
    assert_eq!(p.columns.len(), 1);
    assert_eq!(p.columns[0].field, Field::Blank);
}

#[test]
fn blank_with_a_format_is_rejected() {
    let errors = invalid("[[columns]]\nheader = \"\"\nfield = \"blank\"\nformat = \"%Y\"\n");
    assert!(
        errors.iter().any(|e| e.contains("does not take a format")),
        "{errors:?}"
    );
}

#[test]
fn blank_is_allowed_per_period() {
    let p = custom(
        "granularity = \"per_period\"\nheader = false\nseparator = \";\"\n[[columns]]\nheader = \"\"\nfield = \"blank\"\n\
         [[columns]]\nheader = \"k\"\nfield = \"person_key\"\n",
    );
    assert_eq!(text(&p, &sample()), ";1001\r\n;1002\r\n");
}

#[test]
fn blank_columns_are_empty_in_csv() {
    let p = custom(
        "separator = \";\"\n[[columns]]\nheader = \"\"\nfield = \"blank\"\n\
         [[columns]]\nheader = \"k\"\nfield = \"person_key\"\n",
    );
    let out = text(&p, &sample());
    assert!(out.starts_with(";k\r\n;1001\r\n"), "{out}");
}

#[test]
fn per_period_rejects_per_day_fields() {
    let errors =
        invalid("granularity = \"per_period\"\n[[columns]]\nheader = \"d\"\nfield = \"date\"\n");
    assert!(
        errors.iter().any(|e| e.contains("per_period")),
        "{errors:?}"
    );
}

#[test]
fn separator_and_encoding_rules() {
    let errors = invalid(
        "separator = \",\"\ndecimal_separator = \",\"\nbom = true\nencoding = \"windows-1252\"\n\
         [[columns]]\nheader = \"d\"\nfield = \"person_key\"\n",
    );
    assert!(
        errors.iter().any(|e| e.contains("must differ")),
        "{errors:?}"
    );
    assert!(errors.iter().any(|e| e.contains("bom")), "{errors:?}");
}

#[test]
fn unsupported_version_and_no_columns() {
    let err =
        Profile::from_toml("profile_version = 2\nname = \"x\"\nformat = \"csv\"\ncolumns = []\n")
            .unwrap_err();
    let ExportError::ProfileInvalid(errors) = &err else {
        panic!("expected ProfileInvalid");
    };
    assert_eq!(
        errors,
        &[
            ProfileProblem::UnsupportedVersion {
                found: 2,
                expected: 1
            },
            ProfileProblem::NoColumns
        ]
    );
    assert_eq!(
        err.to_string(),
        "profile is invalid: profile_version 2 is not supported (expected 1); \
         at least one column is required"
    );
}

#[test]
fn problems_carry_their_values() {
    let problems = invalid_problems(
        "separator = \"ab\"\ndecimal_separator = \";\"\n\
         [[columns]]\nheader = \"d\"\nfield = \"date\"\nformat = \"%Q\"\n",
    );
    assert_eq!(
        problems,
        [
            ProfileProblem::BadSeparator { found: "ab".into() },
            ProfileProblem::BadDecimalSeparator { found: ";".into() },
            ProfileProblem::BadDatePattern {
                field: "date".into(),
                pattern: "%Q".into()
            },
        ]
    );
}

#[test]
fn problems_serialize_with_a_code() {
    let json = serde_json::to_value(ProfileProblem::FieldNotPerPeriod {
        column: 2,
        header: "d".into(),
        field: "date".into(),
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "code": "field_not_per_period", "column": 2, "header": "d", "field": "date"
        })
    );
    assert_eq!(
        serde_json::to_value(ProfileProblem::EmptyName).unwrap(),
        serde_json::json!({"code": "empty_name"})
    );
}

// ---- CSV golden output ----

fn text(profile: &Profile, rows: &[ExportRow]) -> String {
    String::from_utf8(render(profile, rows, &period()).unwrap().bytes).unwrap()
}

#[test]
fn generic_csv_golden() {
    let expected = "person_key;name;site;date;start;stop;break_minutes;worked_hours;contract_hours;code;mode;group;group_cost_centre;steering_group;steering_group_name\r\n\
1001;Anna Example;NORTH;2026-03-28;08:00;16:30;30;8,00;7,60;WORK;registered;;;;\r\n\
1001;Anna Example;NORTH;2026-03-29;09:00;;0;0,00;7,60;WORK;registered;;;;\r\n\
1001;Anna Example;NORTH;2026-03-30;08:00;12:07;0;4,12;7,60;WORK;registered;;;;\r\n\
1002;José Voorbeeld;SOUTH;2026-03-28;07:30;15:30;30;7,50;7,60;WORK;registered;;;;\r\n\
1002;José Voorbeeld;NORTH;2026-03-30;08:00;15:10;0;4,17;7,60;WORK;registered;;;;\r\n";
    assert_eq!(text(&shipped("generic-csv"), &sample()), expected);
}

#[test]
fn group_columns_hold_the_group_of_the_site_or_nothing() {
    let p = custom(
        "[[columns]]\nheader = \"key\"\nfield = \"person_key\"\n\
         [[columns]]\nheader = \"site\"\nfield = \"site_code\"\n\
         [[columns]]\nheader = \"group\"\nfield = \"group_name\"\n\
         [[columns]]\nheader = \"cc\"\nfield = \"group_cost_centre\"\n",
    );
    let mut rows = sample();
    for r in &mut rows {
        if r.site_code.as_deref() == Some("NORTH") {
            r.group_name = Some("Scholengroep Voorbeeld".into());
            r.group_cost_centre = Some("KP-9".into());
        }
    }
    let out = text(&p, &rows);
    assert!(out.starts_with("key;site;group;cc\r\n"), "{out}");
    assert!(
        out.contains("1001;NORTH;Scholengroep Voorbeeld;KP-9\r\n"),
        "{out}"
    );
    // José works at SOUTH on the 28th: no group, so empty cells.
    assert!(out.contains("1002;SOUTH;;\r\n"), "{out}");
    // Not available per period: a person can work in several groups.
    let errors = invalid(
        "granularity = \"per_period\"\n[[columns]]\nheader = \"g\"\nfield = \"group_name\"\n",
    );
    assert!(!errors.is_empty(), "{errors:?}");
}

fn with_steering(
    mut rows: Vec<ExportRow>,
    pick: impl Fn(&ExportRow) -> Option<&'static str>,
) -> Vec<ExportRow> {
    for r in &mut rows {
        if let Some(code) = pick(r) {
            r.steering_group_code = Some(code.into());
            r.steering_group_name = Some(format!("Sturingsgroep {code}"));
        }
    }
    rows
}

#[test]
fn steering_group_columns_split_a_person_per_day_and_group() {
    let p = custom(
        "[[columns]]\nheader = \"key\"\nfield = \"person_key\"\n\
         [[columns]]\nheader = \"date\"\nfield = \"date\"\n\
         [[columns]]\nheader = \"sg\"\nfield = \"steering_group_code\"\n\
         [[columns]]\nheader = \"sgn\"\nfield = \"steering_group_name\"\n",
    );
    // Anna works the 28th in group 1111 and the 30th in group 2222; José has none.
    let rows = with_steering(sample(), |r| {
        (r.person_key == "1001").then(|| if r.date.day() == 30 { "2222" } else { "1111" })
    });
    let out = text(&p, &rows);
    assert_eq!(
        out,
        "key;date;sg;sgn\r\n\
1001;2026-03-28;1111;Sturingsgroep 1111\r\n\
1001;2026-03-29;1111;Sturingsgroep 1111\r\n\
1001;2026-03-30;2222;Sturingsgroep 2222\r\n\
1002;2026-03-28;;\r\n\
1002;2026-03-30;;\r\n"
    );
}

#[test]
fn without_a_steering_column_the_groups_do_not_split_the_day() {
    let p = custom(
        "[[columns]]\nheader = \"key\"\nfield = \"person_key\"\n\
         [[columns]]\nheader = \"date\"\nfield = \"date\"\n\
         [[columns]]\nheader = \"h\"\nfield = \"worked\"\nformat = \"minutes\"\n",
    );
    // José's two rows on the 30th (different groups) stay one line.
    let rows = with_steering(sample(), |r| {
        (r.person_key == "1002" && r.date.day() == 30).then(|| {
            if r.start == time(8, 0) {
                "1111"
            } else {
                "2222"
            }
        })
    });
    assert_eq!(text(&p, &rows), text(&p, &sample()));
}

#[test]
fn per_period_makes_one_line_per_person_and_steering_group() {
    let p = custom(
        "granularity = \"per_period\"\n[[columns]]\nheader = \"key\"\nfield = \"person_key\"\n\
         [[columns]]\nheader = \"sg\"\nfield = \"steering_group_code\"\n\
         [[columns]]\nheader = \"min\"\nfield = \"worked\"\nformat = \"minutes\"\n",
    );
    let rows = with_steering(sample(), |r| {
        (r.person_key == "1001").then(|| if r.date.day() == 30 { "2222" } else { "1111" })
    });
    // Anna 28th 480 + 29th 0 in 1111, 30th 247 in 2222; José 450 + 120 + 130 without a group.
    assert_eq!(
        text(&p, &rows),
        "key;sg;min\r\n1001;1111;480\r\n1001;2222;247\r\n1002;;700\r\n"
    );
}

#[test]
fn steering_group_fields_are_allowed_per_period_and_take_no_format() {
    custom(
        "granularity = \"per_period\"\n[[columns]]\nheader = \"g\"\nfield = \"steering_group_name\"\n",
    );
    let errors =
        invalid("[[columns]]\nheader = \"g\"\nfield = \"steering_group_code\"\nformat = \"%Y\"\n");
    assert!(
        errors.iter().any(|e| e.contains("does not take a format")),
        "{errors:?}"
    );
}

#[test]
fn shipped_profiles_end_with_the_steering_group_columns() {
    let p = shipped("generic-csv");
    let fields: Vec<Field> = p.columns.iter().map(|c| c.field).collect();
    assert_eq!(
        &fields[fields.len() - 2..],
        [Field::SteeringGroupCode, Field::SteeringGroupName]
    );
}

#[test]
fn contract_type_column_holds_the_code_or_nothing() {
    let p = custom(
        "[[columns]]\nheader = \"key\"\nfield = \"person_key\"\n\
         [[columns]]\nheader = \"type\"\nfield = \"contract_type\"\n",
    );
    // Anna has a type, José none: the cell stays empty.
    let expected = "key;type\r\n1001;contractueel\r\n1001;contractueel\r\n1001;contractueel\r\n\
1002;\r\n1002;\r\n";
    assert_eq!(text(&p, &sample()), expected);
    // It is a value of the person, so it is also there per period; it takes no format.
    let per_period = custom(
        "granularity = \"per_period\"\n[[columns]]\nheader = \"key\"\nfield = \"person_key\"\n\
         [[columns]]\nheader = \"type\"\nfield = \"contract_type\"\n",
    );
    assert_eq!(
        text(&per_period, &sample()),
        "key;type\r\n1001;contractueel\r\n1002;\r\n"
    );
    let errors =
        invalid("[[columns]]\nheader = \"t\"\nfield = \"contract_type\"\nformat = \"%Y\"\n");
    assert!(
        errors.iter().any(|e| e.contains("does not take a format")),
        "{errors:?}"
    );
}

const CALENDAR_CSV: &str = r#"
skip_zero = true
[codes]
worked = "100"
[[columns]]
header = "contract_no"
field = "person_key"
[[columns]]
header = "date"
field = "date"
format = "%Y-%m-%d"
[[columns]]
header = "code"
field = "code"
[[columns]]
header = "hours"
field = "amount"
format = "hours_decimal(2)"
"#;

fn calendar_csv() -> Profile {
    Profile::from_toml(&format!(
        "{BASE}separator = \";\"\ndecimal_separator = \",\"\n{CALENDAR_CSV}"
    ))
    .unwrap()
}

#[test]
fn custom_csv_golden_and_checksum() {
    let out = render(&calendar_csv(), &sample(), &period()).unwrap();
    let expected = "contract_no;date;code;hours\r\n\
1001;2026-03-28;100;8,00\r\n\
1001;2026-03-30;100;4,12\r\n\
1002;2026-03-28;100;7,50\r\n\
1002;2026-03-30;100;4,17\r\n";
    assert_eq!(String::from_utf8(out.bytes).unwrap(), expected);
    assert_eq!(out.row_count, 4);
    assert_eq!(out.extension, "csv");
    assert_eq!(
        out.sha256,
        "68d418df9f0b0ffb5bc9b4b9e0705453fca4fa8b503b39a0b396562052a0fe95"
    );
}

#[test]
fn input_order_does_not_matter() {
    let mut reversed = sample();
    reversed.reverse();
    let p = shipped("generic-csv");
    assert_eq!(text(&p, &sample()), text(&p, &reversed));
}

#[test]
fn per_period_rounding_windows_1252_dot_decimal() {
    let p = custom(
        r#"
encoding = "windows-1252"
separator = ","
decimal_separator = "."
quote = "always"
line_ending = "lf"
granularity = "per_period"
rounding = "nearest_quarter_hour"
[[columns]]
header = "key"
field = "person_key"
[[columns]]
header = "name"
field = "person_name"
[[columns]]
header = "worked"
field = "worked"
[[columns]]
header = "break"
field = "break"
format = "minutes"
[[columns]]
header = "from"
field = "period_from"
format = "%d/%m/%Y"
"#,
    );
    let out = render(&p, &sample(), &period()).unwrap();
    let expected: &[u8] = b"\"key\",\"name\",\"worked\",\"break\",\"from\"\n\
\"1001\",\"Anna Example\",\"12.00\",\"30\",\"01/03/2026\"\n\
\"1002\",\"Jos\xe9 Voorbeeld\",\"11.75\",\"30\",\"01/03/2026\"\n";
    assert_eq!(out.bytes, expected);
    assert_eq!(out.content_type, "text/csv; charset=windows-1252");
}

#[test]
fn contract_basis_hh_mm_and_bom() {
    let p = custom(
        r#"
bom = true
line_ending = "lf"
time_basis = "contract"
[[columns]]
header = "key"
field = "person_key"
[[columns]]
header = "worked"
field = "worked"
format = "hh:mm"
[[columns]]
header = "amount"
field = "amount"
format = "hours_decimal(0)"
"#,
    );
    let rows = vec![sample().remove(4)];
    let out = render(&p, &rows, &period()).unwrap();
    assert_eq!(out.bytes, b"\xEF\xBB\xBFkey;worked;amount\n1001;8:00;8\n");
}

// ---- errors ----

#[test]
fn missing_person_key_lists_persons() {
    let mut rows = sample();
    rows[0].person_key = " ".into();
    rows[3].person_key = String::new();
    rows[3].person_name = "Zed Nokey".into();
    let err = render(&shipped("generic-csv"), &rows, &period()).unwrap_err();
    let ExportError::MissingPersonKey { persons } = err else {
        panic!("expected MissingPersonKey");
    };
    assert_eq!(
        persons,
        vec!["José Voorbeeld".to_owned(), "Zed Nokey".to_owned()]
    );
}

#[test]
fn missing_absence_code_is_an_error() {
    let mut rows = sample();
    rows[0].kind = ExportKind::Absence("VAC".into());
    let err = render(&calendar_csv(), &rows, &period()).unwrap_err();
    assert!(matches!(err, ExportError::MissingCode { kind } if kind == "absence.VAC"));
}

#[test]
fn absence_code_is_mapped() {
    let p = custom(
        "[codes]\nworked = \"100\"\n[codes.absence]\nVAC = \"200\"\n\
         [[columns]]\nheader = \"c\"\nfield = \"code\"\n",
    );
    let mut rows = sample();
    rows.truncate(1);
    rows[0].kind = ExportKind::Absence("VAC".into());
    assert_eq!(text(&p, &rows), "c\r\n200\r\n");
}

// ---- XLSX ----

#[test]
fn xlsx_has_typed_cells_and_is_deterministic() {
    let p = shipped("generic-xlsx");
    let a = render(&p, &sample(), &period()).unwrap();
    let b = render(&p, &sample(), &period()).unwrap();
    assert_eq!(a.bytes, b.bytes);
    assert_eq!(a.sha256, b.sha256);
    assert_eq!(a.sha256.len(), 64);
    assert_eq!(a.extension, "xlsx");

    let mut wb: Xlsx<_> = open_workbook_from_rs(Cursor::new(a.bytes)).unwrap();
    let range = wb.worksheet_range("Export").unwrap();
    assert_eq!(range.height(), 6);
    assert_eq!(
        range.get_value((0, 0)),
        Some(&Data::String("Person key".into()))
    );
    assert_eq!(range.get_value((1, 0)), Some(&Data::String("1001".into())));
    // 2026-03-28 as an Excel serial date.
    match range.get_value((1, 3)) {
        Some(Data::DateTime(dt)) => assert_eq!(dt.as_f64(), 46109.0),
        other => panic!("expected a date cell, got {other:?}"),
    }
    assert_eq!(range.get_value((1, 6)), Some(&Data::Float(30.0)));
    assert_eq!(range.get_value((1, 7)), Some(&Data::Float(8.0)));
    assert_eq!(range.get_value((1, 8)), Some(&Data::Float(7.6)));
    // Empty stop on the DST day stays an empty cell.
    assert!(matches!(range.get_value((2, 5)), None | Some(Data::Empty)));
}

#[test]
fn xlsx_fixed_position_layout_keeps_blank_columns_empty() {
    let p = Profile::from_toml(
        r#"
profile_version = 1
name = "Fixed"
format = "xlsx"
sheet_name = "Import"
header = true
granularity = "per_day"
[codes]
worked = "100"
[[columns]]
header = ""
field = "blank"
[[columns]]
header = ""
field = "blank"
[[columns]]
header = "key"
field = "person_key"
[[columns]]
header = "name"
field = "person_name"
[[columns]]
header = "date"
field = "date"
format = "%d/%m/%Y"
[[columns]]
header = "code"
field = "code"
[[columns]]
header = "hours"
field = "amount"
format = "hours_decimal(2)"
[[columns]]
header = ""
field = "blank"
[[columns]]
header = ""
field = "blank"
"#,
    )
    .unwrap();
    let a = render(&p, &sample(), &period()).unwrap();
    let b = render(&p, &sample(), &period()).unwrap();
    assert_eq!(a.bytes, b.bytes);
    assert_eq!(a.sha256, b.sha256);

    let mut wb: Xlsx<_> = open_workbook_from_rs(Cursor::new(a.bytes)).unwrap();
    let range = wb.worksheet_range("Import").unwrap();
    // `get_value` takes absolute positions, so the empty leading columns are addressed as such.
    let at = |r: u32, c: u32| range.get_value((r, c)).cloned().unwrap_or(Data::Empty);
    assert_eq!(at(0, 0), Data::Empty);
    assert_eq!(at(0, 2), Data::String("key".into()));
    for r in 1..=4 {
        for c in [0, 1, 7, 8] {
            assert_eq!(at(r, c), Data::Empty, "row {r} col {c}");
        }
        assert!(matches!(at(r, 2), Data::String(_)));
        assert!(matches!(at(r, 3), Data::String(_)));
        assert!(matches!(at(r, 5), Data::String(_)));
        assert!(matches!(at(r, 4), Data::DateTime(_)), "{:?}", at(r, 4));
        assert!(matches!(at(r, 6), Data::Float(_)));
    }
    assert_eq!(at(1, 2), Data::String("1001".into()));
    assert_eq!(at(1, 6), Data::Float(8.0));
}

// ---- spreadsheet formula injection ----

const ATTACK_NAME: &str = "=HYPERLINK(\"http://evil.example/\",\"x\")";

fn attack_rows() -> Vec<ExportRow> {
    let mut rows = vec![
        row(
            "=cmd|' /C calc'!A0",
            ATTACK_NAME,
            "",
            "@SUM(1+1)",
            date(3, 2),
            time(8, 0),
            time(16, 0),
            30,
            450,
            456,
        ),
        row(
            "+1",
            "-2+3",
            "",
            "\tTAB",
            date(3, 3),
            time(8, 0),
            time(16, 0),
            30,
            450,
            456,
        ),
        row(
            "1003",
            "\rCR",
            "",
            "-5",
            date(3, 4),
            time(8, 0),
            time(16, 0),
            30,
            450,
            456,
        ),
    ];
    rows.sort_by(|a, b| a.person_key.cmp(&b.person_key));
    rows
}

#[test]
fn generic_csv_neutralises_formulas() {
    let out = text(&shipped("generic-csv"), &attack_rows());
    // `+1` sorts before `=...`; a plain negative number such as the site `-5` stays as it is.
    let expected = "person_key;name;site;date;start;stop;break_minutes;worked_hours;contract_hours;code;mode;group;group_cost_centre;steering_group;steering_group_name\r\n\
'+1;'-2+3;'\tTAB;2026-03-03;08:00;16:00;30;7,50;7,60;WORK;registered;;;;\r\n\
1003;\"'\rCR\";-5;2026-03-04;08:00;16:00;30;7,50;7,60;WORK;registered;;;;\r\n\
'=cmd|' /C calc'!A0;\"'=HYPERLINK(\"\"http://evil.example/\"\",\"\"x\"\")\";'@SUM(1+1);2026-03-02;08:00;16:00;30;7,50;7,60;WORK;registered;;;;\r\n";
    assert_eq!(out, expected);
}

#[test]
fn custom_csv_neutralises_the_contract_number() {
    let out = text(&calendar_csv(), &attack_rows());
    let expected = "contract_no;date;code;hours\r\n\
'+1;2026-03-03;100;7,50\r\n\
1003;2026-03-04;100;7,50\r\n\
'=cmd|' /C calc'!A0;2026-03-02;100;7,50\r\n";
    assert_eq!(out, expected);
}

#[test]
fn headers_are_neutralised_too() {
    let p = custom(
        "[[columns]]\nheader = \"=1+1\"\nfield = \"person_name\"\n[[columns]]\nheader = \"-7\"\nfield = \"person_key\"\n",
    );
    let out = text(&p, &attack_rows()[..1]);
    assert!(out.starts_with("'=1+1;-7\r\n"), "{out}");
}

#[test]
fn only_plain_numbers_keep_their_leading_sign() {
    let p = custom(
        "line_ending = \"lf\"\nheader = false\n[[columns]]\nheader = \"n\"\nfield = \"person_name\"\n",
    );
    let value = |s: &str| {
        let mut r = vec![row("1", s, "", "S", date(3, 2), None, None, 0, 60, 0)];
        r[0].person_name = s.to_owned();
        text(&p, &r)
    };
    assert_eq!(value("-5"), "-5\n");
    assert_eq!(value("-5,25"), "-5,25\n");
    assert_eq!(value("-5.25"), "-5.25\n");
    assert_eq!(value("12"), "12\n");
    assert_eq!(value("+5"), "'+5\n");
    assert_eq!(value("-"), "'-\n");
    assert_eq!(value("-5-5"), "'-5-5\n");
    assert_eq!(value("-5,"), "'-5,\n");
    assert_eq!(value("-1e3"), "'-1e3\n");
    assert_eq!(value(" =1"), " =1\n");
    assert_eq!(value("a=1"), "a=1\n");
}

#[test]
fn numeric_cells_are_not_touched() {
    let out = text(&shipped("generic-csv"), &sample());
    assert!(out.contains(";30;8,00;7,60;"), "{out}");
    assert!(!out.contains('\''), "{out}");
}

#[test]
fn xlsx_stores_formula_lookalikes_as_strings() {
    let out = render(&shipped("generic-xlsx"), &attack_rows(), &period()).unwrap();
    let mut wb: Xlsx<_> = open_workbook_from_rs(Cursor::new(out.bytes)).unwrap();
    let range = wb.worksheet_range("Export").unwrap();
    let cells: Vec<Data> = range.rows().flatten().cloned().collect();
    assert!(
        cells.contains(&Data::String(ATTACK_NAME.into())),
        "{cells:?}"
    );
    assert!(cells.contains(&Data::String("=cmd|' /C calc'!A0".into())));
    assert!(cells.contains(&Data::String("@SUM(1+1)".into())));
    let formulas = wb.worksheet_formula("Export").unwrap();
    assert!(
        formulas.rows().flatten().all(String::is_empty),
        "no cell may hold a formula"
    );
}

// ---- encoding problems name the persons ----

#[test]
fn unencodable_values_name_the_persons_not_the_whole_export() {
    let p = custom(
        "encoding = \"windows-1252\"\n[[columns]]\nheader = \"k\"\nfield = \"person_key\"\n[[columns]]\nheader = \"n\"\nfield = \"person_name\"\n",
    );
    let mut rows = sample();
    for r in &mut rows {
        if r.person_key == "1002" {
            r.person_name = "日本".into();
        }
    }
    let err = render(&p, &rows, &period()).unwrap_err();
    let ExportError::UnencodablePersons { person_keys, .. } = err else {
        panic!("expected UnencodablePersons");
    };
    assert_eq!(person_keys, vec!["1002".to_owned()]);
    let err = export::preview(&p, &rows, &period(), 5).unwrap_err();
    assert!(matches!(err, ExportError::UnencodablePersons { .. }));
    // Encodable accents are fine.
    let mut ok = sample();
    ok[0].person_name = "Zoë Ça".into();
    assert!(render(&p, &ok, &period()).is_ok());
}

#[test]
fn an_unencodable_header_is_a_profile_problem() {
    let p = custom(
        "encoding = \"windows-1252\"\n[[columns]]\nheader = \"日本\"\nfield = \"person_key\"\n",
    );
    let err = render(&p, &sample(), &period()).unwrap_err();
    assert!(matches!(err, ExportError::Unencodable { .. }));
}
