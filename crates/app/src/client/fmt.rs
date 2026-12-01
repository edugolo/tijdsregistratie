//! Formatting shared by the employee and the staff screens: dates as DESIGN.md writes them
//! (`di 19 nov`) and the Monday of a week. No browser calls, so everything here is unit tested.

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
    fn every_day_of_a_week_has_the_same_monday() {
        // Tuesday 24 November 2026.
        assert_eq!(monday_of(d(2026, 11, 24)), d(2026, 11, 23));
        assert_eq!(monday_of(d(2026, 11, 23)), d(2026, 11, 23));
        assert_eq!(monday_of(d(2026, 11, 29)), d(2026, 11, 23));
        // Across a year boundary: Friday 1 January 2027.
        assert_eq!(monday_of(d(2027, 1, 1)), d(2026, 12, 28));
    }
}
