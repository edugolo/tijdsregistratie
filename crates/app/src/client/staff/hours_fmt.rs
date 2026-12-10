//! Pure helpers of the "Uren" screens: period presets, clock input and the status of a validated
//! period. No browser calls, so everything here is unit tested. Day labels, the Monday of a week,
//! durations and differences are shared with the employee screens and live in `crate::client::fmt`.

use chrono::{Datelike, Duration, NaiveDate};
use dioxus::prelude::ServerFnError;

use super::icons::IconKind;
use crate::api::hours::{ExportedBatchDto, PersonHoursDto};
use crate::client::fmt::monday_of;
use crate::client::i18n::{LANGUAGE_LOADER, format_duration};
use domain::{MAX_BREAK_MINUTES, StopDeviation};
use i18n_embed_fl::fl;

/// Longest range the overview shows, in days (the server refuses more).
pub const MAX_RANGE_DAYS: i64 = 62;
const MAX_CONTRACT_MINUTES: u32 = 1440;

/// Chip modifier class, icon and label of an early or late stop ("25 min vroeger gestopt"), on
/// "Vandaag" and in the day detail. Never colour only.
pub fn stop_chip(deviation: StopDeviation) -> (&'static str, IconKind, String) {
    let duration = format_duration(deviation.minutes());
    let label = match deviation {
        StopDeviation::Early(_) => fl!(LANGUAGE_LOADER, "chip-stopped-early", duration = duration),
        StopDeviation::Late(_) => fl!(LANGUAGE_LOADER, "chip-stopped-late", duration = duration),
    };
    ("st-chip-warn", IconKind::Stop, label)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    ThisWeek,
    LastWeek,
    ThisMonth,
    LastMonth,
    Custom,
}

impl Preset {
    pub const ALL: [Self; 5] = [
        Self::ThisWeek,
        Self::LastWeek,
        Self::ThisMonth,
        Self::LastMonth,
        Self::Custom,
    ];
}

fn month_range(year: i32, month: u32) -> Option<(NaiveDate, NaiveDate)> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    Some((first, next - Duration::days(1)))
}

/// Inclusive range of a preset, weeks from Monday to Sunday. `Custom` has none.
pub fn preset_range(preset: Preset, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    match preset {
        Preset::ThisWeek => {
            let monday = monday_of(today);
            Some((monday, monday + Duration::days(6)))
        }
        Preset::LastWeek => {
            let monday = monday_of(today) - Duration::days(7);
            Some((monday, monday + Duration::days(6)))
        }
        Preset::ThisMonth => month_range(today.year(), today.month()),
        Preset::LastMonth => {
            if today.month() == 1 {
                month_range(today.year() - 1, 12)
            } else {
                month_range(today.year(), today.month() - 1)
            }
        }
        Preset::Custom => None,
    }
}

/// `from` is not after `to` and the range is at most [`MAX_RANGE_DAYS`] days.
pub fn range_is_valid(from: NaiveDate, to: NaiveDate) -> bool {
    let span = (to - from).num_days();
    (0..MAX_RANGE_DAYS).contains(&span)
}

/// A date as an `<input type="date">` writes it, `2026-11-24`.
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()
}

/// The part of a period that can be validated: only finished days, so it ends at the latest
/// yesterday.
pub fn validation_range(
    from: NaiveDate,
    to: NaiveDate,
    today: NaiveDate,
) -> Option<(NaiveDate, NaiveDate)> {
    let to = to.min(today.pred_opt()?);
    (from <= to).then_some((from, to))
}

/// Contract input: `7:18`, `07:30`, `24:00`, whole hours (`7`), or three or four digits without a
/// colon read as hours and minutes (`0830` is `8:30`). At most 24 hours.
pub fn parse_hhmm(text: &str) -> Option<u32> {
    let text = text.trim();
    let (hours, minutes) = match text.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h, m.parse::<u32>().ok()?),
        Some(_) => return None,
        None if (3..=4).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()) => {
            let (h, m) = text.split_at(text.len() - 2);
            (h, m.parse::<u32>().ok()?)
        }
        None => (text, 0),
    };
    if hours.is_empty() || !hours.bytes().all(|b| b.is_ascii_digit()) || minutes >= 60 {
        return None;
    }
    let total = hours.parse::<u32>().ok()?.checked_mul(60)? + minutes;
    (total <= MAX_CONTRACT_MINUTES).then_some(total)
}

/// Personal break input: like [`parse_hhmm`], except that one or two digits without a colon are
/// minutes (`45` is `0:45`, `5` is `0:05`). At most [`MAX_BREAK_MINUTES`].
pub fn parse_break(text: &str) -> Option<u32> {
    let text = text.trim();
    let minutes = if (1..=2).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()) {
        text.parse::<u32>().ok()
    } else {
        parse_hhmm(text)
    };
    minutes.filter(|m| *m <= MAX_BREAK_MINUTES)
}

/// Like [`tidy_hhmm`] for a break field: `45` becomes `0:45`.
pub fn tidy_break(text: &str) -> String {
    parse_break(text).map_or_else(|| text.to_string(), format_hhmm)
}

/// The typed text in the form of [`format_hhmm`] once it can be read (`0830` becomes `8:30`);
/// otherwise unchanged, so the error can point at what was typed.
pub fn tidy_hhmm(text: &str) -> String {
    parse_hhmm(text).map_or_else(|| text.to_string(), format_hhmm)
}

/// `7:18`, the form of [`parse_hhmm`].
pub fn format_hhmm(minutes: u32) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

/// A time of day as `<input type="time">` writes it, `07:42`.
pub fn parse_clock(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.trim().split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// `07:42`.
#[cfg(any(feature = "web", test))]
pub fn clock_label(hour: u32, minute: u32) -> String {
    format!("{hour:02}:{minute:02}")
}

/// Why a correction reason would be refused, by the same rule as the server.
pub fn reason_error(reason: &str) -> Option<domain::FreeTextError> {
    domain::check_free_text(reason).err()
}

/// Message of the server error for a period that was exported.
const PERIOD_EXPORTED: &str = "period exported";

/// The exports behind a refused reopen (409 `period exported`, in the details); `None` for any
/// other error. Oldest first, as the server sends them.
pub fn exported_batches(error: &ServerFnError) -> Option<Vec<ExportedBatchDto>> {
    match error {
        ServerFnError::ServerError {
            message,
            code: 409,
            details: Some(details),
        } if message == PERIOD_EXPORTED => serde_json::from_value(details.clone()).ok(),
        _ => None,
    }
}

/// The labels without repeats, in order, joined as a list: the days a period was exported.
pub fn join_unique(labels: Vec<String>) -> String {
    let mut seen: Vec<String> = Vec::with_capacity(labels.len());
    for label in labels {
        if !seen.contains(&label) {
            seen.push(label);
        }
    }
    seen.join(", ")
}

/// Message of the server error for a replacement to the time the event already has.
const SAME_TIME: &str = "same-time";

/// Whether the server refused a correction because it changes no time: a replacement in the
/// minute the event already has (400 `same-time`). The form opens with that minute filled in.
pub fn is_same_time(error: &ServerFnError) -> bool {
    matches!(error, ServerFnError::ServerError { message, code: 400, .. } if message == SAME_TIME)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Coverage {
    None,
    Partial,
    Full,
}

/// How much of `[from, to]` lies in the validated periods.
pub fn coverage(validated: &[(NaiveDate, NaiveDate)], from: NaiveDate, to: NaiveDate) -> Coverage {
    let mut covered = 0;
    let mut total = 0;
    let mut day = from;
    while day <= to {
        total += 1;
        if validated.iter().any(|(a, b)| *a <= day && day <= *b) {
            covered += 1;
        }
        day += Duration::days(1);
    }
    match covered {
        0 => Coverage::None,
        n if n == total => Coverage::Full,
        _ => Coverage::Partial,
    }
}

/// Days that still need a look before a period is validated.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Issues {
    pub missing_stop: u32,
    pub missing_start: u32,
    pub out_of_zone: u32,
}

pub fn open_issues(people: &[PersonHoursDto]) -> Issues {
    let mut issues = Issues::default();
    for day in people.iter().flat_map(|p| &p.days) {
        issues.missing_stop += u32::from(day.flags.missing_stop);
        issues.missing_start += u32::from(day.flags.missing_start);
        issues.out_of_zone += u32::from(day.flags.out_of_zone);
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::hours::{DayFlagsDto, DayHoursDto};
    use uuid::Uuid;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn weeks_run_from_monday_to_sunday() {
        // Tuesday 24 November 2026.
        let today = d(2026, 11, 24);
        assert_eq!(
            preset_range(Preset::ThisWeek, today),
            Some((d(2026, 11, 23), d(2026, 11, 29)))
        );
        assert_eq!(
            preset_range(Preset::LastWeek, today),
            Some((d(2026, 11, 16), d(2026, 11, 22)))
        );
        // A Monday and a Sunday belong to the same week.
        assert_eq!(
            preset_range(Preset::ThisWeek, d(2026, 11, 23)),
            preset_range(Preset::ThisWeek, d(2026, 11, 29))
        );
    }

    #[test]
    fn weeks_with_a_clock_change_have_seven_days() {
        // Summer time starts on Sunday 29 March 2026, winter time on Sunday 25 October.
        for day in [d(2026, 3, 29), d(2026, 10, 25), d(2026, 3, 23)] {
            let (from, to) = preset_range(Preset::ThisWeek, day).unwrap();
            assert_eq!((to - from).num_days(), 6, "{day}");
            assert_eq!(from.weekday().num_days_from_monday(), 0);
        }
        assert_eq!(
            preset_range(Preset::LastWeek, d(2026, 4, 1)),
            Some((d(2026, 3, 23), d(2026, 3, 29)))
        );
    }

    #[test]
    fn weeks_cross_month_and_year_boundaries() {
        assert_eq!(
            preset_range(Preset::ThisWeek, d(2026, 12, 31)),
            Some((d(2026, 12, 28), d(2027, 1, 3)))
        );
        assert_eq!(
            preset_range(Preset::LastWeek, d(2027, 1, 4)),
            Some((d(2026, 12, 28), d(2027, 1, 3)))
        );
    }

    #[test]
    fn months_cover_the_whole_month() {
        assert_eq!(
            preset_range(Preset::ThisMonth, d(2026, 11, 24)),
            Some((d(2026, 11, 1), d(2026, 11, 30)))
        );
        assert_eq!(
            preset_range(Preset::LastMonth, d(2026, 11, 24)),
            Some((d(2026, 10, 1), d(2026, 10, 31)))
        );
        assert_eq!(
            preset_range(Preset::LastMonth, d(2026, 3, 1)),
            Some((d(2026, 2, 1), d(2026, 2, 28)))
        );
        assert_eq!(
            preset_range(Preset::LastMonth, d(2028, 3, 31)),
            Some((d(2028, 2, 1), d(2028, 2, 29)))
        );
        assert_eq!(
            preset_range(Preset::LastMonth, d(2027, 1, 15)),
            Some((d(2026, 12, 1), d(2026, 12, 31)))
        );
        assert_eq!(
            preset_range(Preset::ThisMonth, d(2026, 12, 31)),
            Some((d(2026, 12, 1), d(2026, 12, 31)))
        );
        assert_eq!(preset_range(Preset::Custom, d(2026, 11, 24)), None);
    }

    #[test]
    fn every_preset_fits_in_the_longest_range() {
        for today in [d(2026, 1, 31), d(2026, 3, 29), d(2026, 12, 31)] {
            for preset in Preset::ALL {
                if let Some((from, to)) = preset_range(preset, today) {
                    assert!(range_is_valid(from, to), "{preset:?} {today}");
                }
            }
        }
    }

    #[test]
    fn a_custom_range_is_at_most_62_days() {
        let from = d(2026, 1, 1);
        assert!(range_is_valid(from, from));
        assert!(range_is_valid(from, from + Duration::days(61)));
        assert!(!range_is_valid(from, from + Duration::days(62)));
        assert!(!range_is_valid(from, from - Duration::days(1)));
    }

    #[test]
    fn dates_are_read_like_the_date_input_writes_them() {
        assert_eq!(parse_date("2026-11-24"), Some(d(2026, 11, 24)));
        assert_eq!(parse_date(" 2026-02-30 "), None);
        assert_eq!(parse_date(""), None);
        assert_eq!(parse_date("24/11/2026"), None);
    }

    #[test]
    fn a_period_is_validated_up_to_yesterday() {
        let today = d(2026, 11, 24);
        assert_eq!(
            validation_range(d(2026, 11, 23), d(2026, 11, 29), today),
            Some((d(2026, 11, 23), d(2026, 11, 23)))
        );
        assert_eq!(
            validation_range(d(2026, 11, 24), d(2026, 11, 24), today),
            None
        );
        assert_eq!(
            validation_range(d(2026, 11, 1), d(2026, 11, 10), today),
            Some((d(2026, 11, 1), d(2026, 11, 10)))
        );
        assert_eq!(
            validation_range(d(2026, 11, 25), d(2026, 11, 29), today),
            None
        );
    }

    #[test]
    fn contract_time_is_read_as_hours_and_minutes() {
        assert_eq!(parse_hhmm("7:18"), Some(438));
        assert_eq!(parse_hhmm("07:30"), Some(450));
        assert_eq!(parse_hhmm(" 7 "), Some(420));
        assert_eq!(parse_hhmm("0:00"), Some(0));
        assert_eq!(parse_hhmm("24:00"), Some(1440));
        assert_eq!(parse_hhmm("24:01"), None);
        assert_eq!(parse_hhmm("7:60"), None);
        assert_eq!(parse_hhmm("7:5"), None);
        assert_eq!(parse_hhmm("7:"), None);
        assert_eq!(parse_hhmm(":30"), None);
        assert_eq!(parse_hhmm("-1:00"), None);
        assert_eq!(parse_hhmm("7,5"), None);
        assert_eq!(parse_hhmm(""), None);
        assert_eq!(parse_hhmm("99999999999"), None);
        assert_eq!(format_hhmm(438), "7:18");
        assert_eq!(format_hhmm(0), "0:00");
        assert_eq!(parse_hhmm(&format_hhmm(1440)), Some(1440));
    }

    #[test]
    fn a_break_of_one_or_two_digits_is_minutes() {
        assert_eq!(parse_break("10"), Some(10));
        assert_eq!(parse_break("45"), Some(45));
        assert_eq!(parse_break("5"), Some(5));
        assert_eq!(parse_break("0"), Some(0));
        assert_eq!(parse_break(" 90 "), Some(90));
        // Three or four digits and h:mm are read as for the contract.
        assert_eq!(parse_break("0045"), Some(45));
        assert_eq!(parse_break("130"), Some(90));
        assert_eq!(parse_break("0:30"), Some(30));
        assert_eq!(parse_break("10:00"), Some(600));
        assert_eq!(parse_break("10:01"), None);
        assert_eq!(parse_break("1001"), None);
        assert_eq!(parse_break("x"), None);
        assert_eq!(parse_break(""), None);
        assert_eq!(tidy_break("10"), "0:10");
        assert_eq!(tidy_break("0045"), "0:45");
        assert_eq!(tidy_break("x"), "x");
    }

    #[test]
    fn three_or_four_digits_without_a_colon_are_hours_and_minutes() {
        assert_eq!(parse_hhmm("0830"), Some(510));
        assert_eq!(parse_hhmm("736"), Some(456));
        assert_eq!(parse_hhmm("2400"), Some(1440));
        assert_eq!(parse_hhmm("0760"), None);
        assert_eq!(parse_hhmm("2401"), None);
        // One or two digits stay whole hours.
        assert_eq!(parse_hhmm("12"), Some(720));
        assert_eq!(parse_hhmm("07"), Some(420));
        assert_eq!(tidy_hhmm("0830"), "8:30");
        assert_eq!(tidy_hhmm(" 7 "), "7:00");
        // What cannot be read stays as typed, so the error can point at it.
        assert_eq!(tidy_hhmm("7,5"), "7,5");
        assert_eq!(tidy_hhmm(""), "");
    }

    #[test]
    fn a_time_of_day_has_two_digits_each() {
        assert_eq!(parse_clock("07:42"), Some((7, 42)));
        assert_eq!(parse_clock("23:59"), Some((23, 59)));
        assert_eq!(parse_clock("24:00"), None);
        assert_eq!(parse_clock("7:42"), None);
        assert_eq!(parse_clock("07:60"), None);
        assert_eq!(parse_clock(""), None);
        assert_eq!(clock_label(7, 5), "07:05");
    }

    #[test]
    fn a_reason_needs_three_to_five_hundred_characters() {
        use domain::FreeTextError::*;
        assert_eq!(reason_error("  ab "), Some(TooShort));
        assert_eq!(reason_error(" abc "), None);
        assert_eq!(reason_error(&"é".repeat(500)), None);
        assert_eq!(reason_error(&"é".repeat(501)), Some(TooLong));
        assert_eq!(reason_error("abc\u{202E}def"), Some(InvalidCharacters));
        assert_eq!(reason_error("trein 🤷\u{200D}♀\u{FE0F}"), None);
    }

    #[test]
    fn coverage_tells_none_partial_and_full() {
        let v = [(d(2026, 11, 2), d(2026, 11, 8))];
        assert_eq!(coverage(&v, d(2026, 11, 2), d(2026, 11, 8)), Coverage::Full);
        assert_eq!(coverage(&v, d(2026, 11, 3), d(2026, 11, 5)), Coverage::Full);
        assert_eq!(
            coverage(&v, d(2026, 11, 1), d(2026, 11, 8)),
            Coverage::Partial
        );
        assert_eq!(
            coverage(&v, d(2026, 11, 8), d(2026, 11, 14)),
            Coverage::Partial
        );
        assert_eq!(
            coverage(&v, d(2026, 11, 9), d(2026, 11, 14)),
            Coverage::None
        );
        assert_eq!(
            coverage(&[], d(2026, 11, 9), d(2026, 11, 14)),
            Coverage::None
        );
        // Two periods next to each other cover the whole range.
        let two = [
            (d(2026, 11, 2), d(2026, 11, 4)),
            (d(2026, 11, 5), d(2026, 11, 8)),
        ];
        assert_eq!(
            coverage(&two, d(2026, 11, 2), d(2026, 11, 8)),
            Coverage::Full
        );
    }

    #[test]
    fn open_issues_count_days_over_all_people() {
        let day = |missing_stop, missing_start, out_of_zone| DayHoursDto {
            date: d(2026, 11, 24),
            start: None,
            stop: None,
            break_minutes: 0,
            worked_minutes: 0,
            contract_minutes: 0,
            day_off: None,
            deviation_minutes: 0,
            flags: DayFlagsDto {
                missing_stop,
                missing_start,
                out_of_zone,
                ..DayFlagsDto::default()
            },
            steering_group_code: None,
            steering_group_name: None,
            site_name: None,
            other_site: false,
            default_site_name: None,
        };
        let person = |days| PersonHoursDto {
            person_id: Uuid::nil(),
            name: "Fatima Test".into(),
            has_contract: false,
            days,
            worked_minutes: 0,
            contract_minutes: 0,
            deviation_minutes: 0,
        };
        let people = [
            person(vec![day(true, false, false), day(false, true, true)]),
            person(vec![day(true, false, true), day(false, false, false)]),
        ];
        assert_eq!(
            open_issues(&people),
            Issues {
                missing_stop: 2,
                missing_start: 1,
                out_of_zone: 2
            }
        );
        assert_eq!(open_issues(&[]), Issues::default());
    }

    fn server_error(code: u16, message: &str) -> ServerFnError {
        ServerFnError::ServerError {
            message: message.into(),
            code,
            details: None,
        }
    }

    #[test]
    fn only_the_same_time_refusal_is_told_apart_from_other_invalid_times() {
        assert!(is_same_time(&server_error(400, "same-time")));
        // Any other refused input keeps the general message, also with this text on another code.
        assert!(!is_same_time(&server_error(400, "invalid input")));
        assert!(!is_same_time(&server_error(409, "same-time")));
        assert!(!is_same_time(&ServerFnError::new("same-time")));
    }

    #[test]
    fn an_exported_period_is_told_apart_with_its_exports() {
        let batches = vec![ExportedBatchDto {
            period_from: d(2026, 3, 2),
            period_to: d(2026, 3, 6),
            created_at_ms: 1_000,
        }];
        let error = ServerFnError::ServerError {
            message: "period exported".into(),
            code: 409,
            details: serde_json::to_value(&batches).ok(),
        };
        assert_eq!(exported_batches(&error), Some(batches));
        assert_eq!(
            exported_batches(&server_error(409, "period exported")),
            None
        );
        assert_eq!(exported_batches(&server_error(409, "conflict")), None);
    }

    #[test]
    fn export_days_are_listed_once() {
        let labels = ["di 3 mrt", "di 3 mrt", "wo 4 mrt"]
            .map(String::from)
            .to_vec();
        assert_eq!(join_unique(labels), "di 3 mrt, wo 4 mrt");
        assert_eq!(join_unique(Vec::new()), "");
    }

    #[test]
    fn the_stop_chip_says_how_early_or_late_in_one_label() {
        assert_eq!(
            stop_chip(StopDeviation::Early(25)).2,
            "25 min vroeger gestopt"
        );
        assert_eq!(stop_chip(StopDeviation::Late(65)).2, "1 u 05 later gestopt");
    }
}
