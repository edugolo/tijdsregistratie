//! Formatting shared by the employee and the staff screens: dates as DESIGN.md writes them
//! (`di 19 nov`), the Monday of a week, durations always in hours (`7 u 18`) and a difference with
//! its sign (`+0 u 42`). No browser calls, so everything here is unit tested. The employee day
//! screens write a duration under one hour in minutes (`30 min`) with `i18n::format_duration`.

use chrono::{Datelike, Duration, NaiveDate};

/// The Monday of the week of `date` (weeks run from Monday to Sunday).
pub fn monday_of(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// `di 19 nov`.
pub fn day_label(date: NaiveDate) -> String {
    const DAYS: [&str; 7] = ["ma", "di", "wo", "do", "vr", "za", "zo"];
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mrt", "apr", "mei", "jun", "jul", "aug", "sep", "okt", "nov", "dec",
    ];
    let weekday = DAYS[date.weekday().num_days_from_monday() as usize];
    let month = MONTHS[date.month0() as usize];
    format!("{weekday} {} {month}", date.day())
}

/// The full month name of `date`, `november`.
pub fn month_name(date: NaiveDate) -> &'static str {
    const MONTHS: [&str; 12] = [
        "januari",
        "februari",
        "maart",
        "april",
        "mei",
        "juni",
        "juli",
        "augustus",
        "september",
        "oktober",
        "november",
        "december",
    ];
    MONTHS[date.month0() as usize]
}

/// `7 u 18`.
pub fn format_duration(minutes: u32) -> String {
    format!("{} u {:02}", minutes / 60, minutes % 60)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sign {
    Plus,
    Minus,
    Zero,
}

pub fn sign_of(minutes: i32) -> Sign {
    match minutes {
        0 => Sign::Zero,
        m if m > 0 => Sign::Plus,
        _ => Sign::Minus,
    }
}

/// `+0 u 42`, `-1 u 05`; a difference of zero has no sign.
pub fn format_deviation(minutes: i32) -> String {
    let text = format_duration(minutes.unsigned_abs());
    match sign_of(minutes) {
        Sign::Plus => format!("+{text}"),
        Sign::Minus => format!("-{text}"),
        Sign::Zero => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn days_are_labelled_like_the_design_says() {
        assert_eq!(day_label(d(2026, 11, 19)), "do 19 nov");
        assert_eq!(day_label(d(2026, 11, 24)), "di 24 nov");
        assert_eq!(day_label(d(2026, 3, 1)), "zo 1 mrt");
        assert_eq!(day_label(d(2026, 5, 4)), "ma 4 mei");
    }

    #[test]
    fn months_are_named_in_full() {
        assert_eq!(month_name(d(2026, 11, 1)), "november");
        assert_eq!(month_name(d(2027, 1, 31)), "januari");
        assert_eq!(month_name(d(2026, 3, 15)), "maart");
    }

    #[test]
    fn durations_read_as_hours_and_minutes() {
        assert_eq!(format_duration(438), "7 u 18");
        assert_eq!(format_duration(0), "0 u 00");
        assert_eq!(format_duration(65), "1 u 05");
        assert_eq!(format_duration(1440), "24 u 00");
    }

    #[test]
    fn a_deviation_always_has_its_sign() {
        assert_eq!(format_deviation(42), "+0 u 42");
        assert_eq!(format_deviation(-65), "-1 u 05");
        assert_eq!(format_deviation(0), "0 u 00");
        assert_eq!(format_deviation(i32::MIN), "-35791394 u 08");
        assert_eq!(sign_of(1), Sign::Plus);
        assert_eq!(sign_of(-1), Sign::Minus);
        assert_eq!(sign_of(0), Sign::Zero);
    }

    #[test]
    fn every_day_of_a_week_has_the_same_monday() {
        // Tuesday 24 November 2026.
        assert_eq!(monday_of(d(2026, 11, 24)), d(2026, 11, 23));
        assert_eq!(monday_of(d(2026, 11, 23)), d(2026, 11, 23));
        assert_eq!(monday_of(d(2026, 11, 29)), d(2026, 11, 23));
        // Across a year boundary: Friday 1 January 2027.
        assert_eq!(monday_of(d(2027, 1, 1)), d(2026, 12, 28));
    }
}
