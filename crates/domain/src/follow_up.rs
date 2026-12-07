//! Periodic follow-up: the fixed periods (week, two weeks, month) in which a manager looks back at
//! too many and too few hours. Pure date arithmetic; callers pass the date in.

use std::str::FromStr;

use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::ParseEnumError;

/// A Monday that starts a two-weekly period: two-weekly periods are counted in whole ISO weeks
/// from here, so they stay the same whatever date is asked.
const TWO_WEEK_ANCHOR: NaiveDate = match NaiveDate::from_ymd_opt(2024, 1, 1) {
    Some(date) => date,
    None => panic!("2024-01-01 is a valid date"),
};

/// How often a follow-up period closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpPeriod {
    /// Monday to Sunday.
    #[default]
    Week,
    /// Two ISO weeks, Monday to the Sunday after, counted from a fixed anchor Monday (2024-01-01).
    TwoWeeks,
    /// A calendar month.
    Month,
}

impl FollowUpPeriod {
    pub const ALL: [FollowUpPeriod; 3] = [Self::Week, Self::TwoWeeks, Self::Month];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Week => "week",
            Self::TwoWeeks => "two_weeks",
            Self::Month => "month",
        }
    }
}

impl FromStr for FollowUpPeriod {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "week" => Ok(Self::Week),
            "two_weeks" => Ok(Self::TwoWeeks),
            "month" => Ok(Self::Month),
            other => Err(ParseEnumError {
                kind: "follow_up_period",
                value: other.to_string(),
            }),
        }
    }
}

fn monday_of(date: NaiveDate) -> NaiveDate {
    let back = u64::from(date.weekday().num_days_from_monday());
    date.checked_sub_days(Days::new(back)).unwrap_or(date)
}

/// First and last day (both included) of the period that contains `date`.
pub fn period_containing(period: FollowUpPeriod, date: NaiveDate) -> (NaiveDate, NaiveDate) {
    match period {
        FollowUpPeriod::Week => {
            let first = monday_of(date);
            (first, first.checked_add_days(Days::new(6)).unwrap_or(date))
        }
        FollowUpPeriod::TwoWeeks => {
            let monday = monday_of(date);
            let weeks = (monday - TWO_WEEK_ANCHOR).num_days().div_euclid(7);
            let first = if weeks.rem_euclid(2) == 0 {
                monday
            } else {
                monday.checked_sub_days(Days::new(7)).unwrap_or(monday)
            };
            (first, first.checked_add_days(Days::new(13)).unwrap_or(date))
        }
        FollowUpPeriod::Month => {
            let first = date.with_day(1).unwrap_or(date);
            let next = if date.month() == 12 {
                NaiveDate::from_ymd_opt(date.year() + 1, 1, 1)
            } else {
                NaiveDate::from_ymd_opt(date.year(), date.month() + 1, 1)
            };
            let last = next.and_then(|d| d.pred_opt()).unwrap_or(date);
            (first, last)
        }
    }
}

/// First and last day of the period just before the one that contains `date`.
pub fn previous_period(period: FollowUpPeriod, date: NaiveDate) -> (NaiveDate, NaiveDate) {
    let (first, _) = period_containing(period, date);
    period_containing(period, first.pred_opt().unwrap_or(first))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn a_week_runs_monday_to_sunday() {
        // 2026-12-02 is a Wednesday.
        assert_eq!(
            period_containing(FollowUpPeriod::Week, d(2026, 12, 2)),
            (d(2026, 11, 30), d(2026, 12, 6))
        );
        // Monday and Sunday belong to their own week.
        assert_eq!(
            period_containing(FollowUpPeriod::Week, d(2026, 11, 30)),
            (d(2026, 11, 30), d(2026, 12, 6))
        );
        assert_eq!(
            period_containing(FollowUpPeriod::Week, d(2026, 12, 6)),
            (d(2026, 11, 30), d(2026, 12, 6))
        );
    }

    #[test]
    fn a_month_ends_on_its_last_day() {
        assert_eq!(
            period_containing(FollowUpPeriod::Month, d(2026, 11, 15)),
            (d(2026, 11, 1), d(2026, 11, 30))
        );
        assert_eq!(
            period_containing(FollowUpPeriod::Month, d(2026, 12, 31)),
            (d(2026, 12, 1), d(2026, 12, 31))
        );
        assert_eq!(
            period_containing(FollowUpPeriod::Month, d(2026, 1, 1)),
            (d(2026, 1, 1), d(2026, 1, 31))
        );
    }

    #[test]
    fn february_has_29_days_in_a_leap_year_only() {
        assert_eq!(
            period_containing(FollowUpPeriod::Month, d(2028, 2, 10)),
            (d(2028, 2, 1), d(2028, 2, 29))
        );
        assert_eq!(
            period_containing(FollowUpPeriod::Month, d(2027, 2, 10)),
            (d(2027, 2, 1), d(2027, 2, 28))
        );
    }

    #[test]
    fn two_weeks_count_from_the_anchor_monday() {
        // The anchor itself starts a period.
        assert_eq!(
            period_containing(FollowUpPeriod::TwoWeeks, d(2024, 1, 1)),
            (d(2024, 1, 1), d(2024, 1, 14))
        );
        assert_eq!(
            period_containing(FollowUpPeriod::TwoWeeks, d(2024, 1, 14)),
            (d(2024, 1, 1), d(2024, 1, 14))
        );
        assert_eq!(
            period_containing(FollowUpPeriod::TwoWeeks, d(2024, 1, 15)),
            (d(2024, 1, 15), d(2024, 1, 28))
        );
        // Dates before the anchor line up the same way: 2023-12-18 is two weeks before it.
        assert_eq!(
            period_containing(FollowUpPeriod::TwoWeeks, d(2023, 12, 25)),
            (d(2023, 12, 18), d(2023, 12, 31))
        );
        // 2026-11-30 is 152 weeks after the anchor (even): it starts a period.
        assert_eq!(
            period_containing(FollowUpPeriod::TwoWeeks, d(2026, 12, 2)),
            (d(2026, 11, 30), d(2026, 12, 13))
        );
        assert_eq!(
            period_containing(FollowUpPeriod::TwoWeeks, d(2026, 12, 14)),
            (d(2026, 12, 14), d(2026, 12, 27))
        );
    }

    #[test]
    fn the_previous_period_is_the_one_before() {
        assert_eq!(
            previous_period(FollowUpPeriod::Week, d(2026, 12, 2)),
            (d(2026, 11, 23), d(2026, 11, 29))
        );
        assert_eq!(
            previous_period(FollowUpPeriod::TwoWeeks, d(2026, 12, 2)),
            (d(2026, 11, 16), d(2026, 11, 29))
        );
        assert_eq!(
            previous_period(FollowUpPeriod::Month, d(2026, 1, 20)),
            (d(2025, 12, 1), d(2025, 12, 31))
        );
        assert_eq!(
            previous_period(FollowUpPeriod::Month, d(2028, 3, 1)),
            (d(2028, 2, 1), d(2028, 2, 29))
        );
    }

    #[test]
    fn the_stored_text_round_trips() {
        for period in FollowUpPeriod::ALL {
            assert_eq!(period.as_str().parse::<FollowUpPeriod>(), Ok(period));
        }
        assert!("daily".parse::<FollowUpPeriod>().is_err());
    }
}
