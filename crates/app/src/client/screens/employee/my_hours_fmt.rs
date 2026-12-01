//! Pure helpers of "Mijn uren": the weeks the screen loads, the week on screen and the text of
//! a day row. No browser calls, so everything here is unit tested.

use chrono::{Duration, NaiveDate};
use i18n_embed_fl::fl;

use domain::deviation_minutes;

use crate::api::my_hours::{MyDayDto, MyHoursDto};
use crate::client::fmt::{day_label, monday_of};
use crate::client::i18n::{LANGUAGE_LOADER, format_duration};

/// How many weeks the screen holds: this week and the three before.
pub const WEEK_COUNT: u8 = 4;

/// The weeks the screen loaded, fixed on the day it opened so that a week does not shift under
/// the person when the clock passes midnight.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Window {
    today: NaiveDate,
    /// Monday of the oldest week.
    pub from: NaiveDate,
    /// Sunday of this week.
    pub to: NaiveDate,
}

impl Window {
    pub fn new(today: NaiveDate) -> Self {
        let this = monday_of(today);
        Self {
            today,
            from: this - Duration::days(7 * i64::from(WEEK_COUNT - 1)),
            to: this + Duration::days(6),
        }
    }

    /// Monday of the week `back` weeks before this week; 0 is this week. A `back` beyond the
    /// window gives its oldest week.
    pub fn monday(&self, back: u8) -> NaiveDate {
        monday_of(self.today) - Duration::days(7 * i64::from(back.min(WEEK_COUNT - 1)))
    }

    /// "Deze week", "Vorige week", or the dates of an older week.
    pub fn title(&self, back: u8) -> String {
        match back {
            0 => fl!(LANGUAGE_LOADER, "my-hours-this-week"),
            1 => fl!(LANGUAGE_LOADER, "my-hours-last-week"),
            _ => {
                let monday = self.monday(back);
                fl!(
                    LANGUAGE_LOADER,
                    "my-hours-week-range",
                    from = day_label(monday),
                    to = day_label(monday + Duration::days(6))
                )
            }
        }
    }
}

/// One week further back, at most to the oldest week of the window.
pub fn older(back: u8) -> u8 {
    back.saturating_add(1).min(WEEK_COUNT - 1)
}

/// One week closer to this week; this week itself stays.
pub fn newer(back: u8) -> u8 {
    back.saturating_sub(1)
}

pub fn has_older(back: u8) -> bool {
    back < WEEK_COUNT - 1
}

pub fn has_newer(back: u8) -> bool {
    back > 0
}

/// What is special about a day, as a small mark next to it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    /// A manager changed this day.
    Corrected,
    /// A start on a day that is over, without a stop.
    MissingStop,
    /// A start or stop recorded outside the school.
    OutOfZone,
}

/// One day on screen.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DayRow {
    /// `ma 24 nov · 07:42 – 15:30 · 7 u 18`.
    pub text: String,
    pub marks: Vec<Mark>,
}

fn day_row(day: &MyDayDto) -> DayRow {
    // A start without a stop (a day that still runs) shows the start alone; without a start
    // there are no times to show.
    let times = day.start.as_ref().map(|start| match &day.stop {
        Some(stop) => fl!(
            LANGUAGE_LOADER,
            "my-hours-day-times",
            start = start.as_str(),
            stop = stop.as_str()
        ),
        None => start.clone(),
    });
    let worked = format_duration(day.worked_minutes);
    let text = match times {
        Some(times) => fl!(
            LANGUAGE_LOADER,
            "my-hours-day-with-times",
            date = day_label(day.date),
            times = times.as_str(),
            worked = worked.as_str()
        ),
        None => fl!(
            LANGUAGE_LOADER,
            "my-hours-day-without-times",
            date = day_label(day.date),
            worked = worked.as_str()
        ),
    };
    let mut marks = Vec::new();
    if day.corrected {
        marks.push(Mark::Corrected);
    }
    if day.missing_stop {
        marks.push(Mark::MissingStop);
    }
    if day.out_of_zone {
        marks.push(Mark::OutOfZone);
    }
    DayRow { text, marks }
}

/// The days of the week that starts on `monday`, oldest first (the server sorts them).
fn days_of<'a>(dto: &'a MyHoursDto, monday: NaiveDate) -> impl Iterator<Item = &'a MyDayDto> + 'a {
    let sunday = monday + Duration::days(6);
    dto.days
        .iter()
        .filter(move |day| monday <= day.date && day.date <= sunday)
}

/// The rows of the week that starts on `monday`, oldest day first.
pub fn week_rows(dto: &MyHoursDto, monday: NaiveDate) -> Vec<DayRow> {
    days_of(dto, monday).map(day_row).collect()
}

/// `Gewerkt 34 u 25 · contract 34 u 12 · +13 min`, from the totals of the server. A week the
/// server did not total (it lies outside the loaded period) is counted from its days.
pub fn week_totals(dto: &MyHoursDto, monday: NaiveDate) -> String {
    let (worked, contract, difference) = match dto.weeks.iter().find(|week| week.monday == monday) {
        Some(week) => (
            week.worked_minutes,
            week.contract_minutes,
            week.deviation_minutes,
        ),
        None => {
            let (worked, contract) = days_of(dto, monday).fold((0, 0), |(w, c), day| {
                (w + day.worked_minutes, c + day.contract_minutes)
            });
            (worked, contract, deviation_minutes(worked, contract))
        }
    };
    fl!(
        LANGUAGE_LOADER,
        "my-hours-totals",
        worked = format_duration(worked),
        contract = format_duration(contract),
        difference = format_difference(difference)
    )
}

/// `+13 min`, `-2 u 05`; zero has no sign.
pub fn format_difference(minutes: i32) -> String {
    let text = format_duration(minutes.unsigned_abs());
    if minutes > 0 {
        format!("+{text}")
    } else if minutes < 0 {
        format!("-{text}")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::my_hours::MyWeekDto;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn day(date: NaiveDate, start: Option<&str>, stop: Option<&str>, worked: u32) -> MyDayDto {
        MyDayDto {
            date,
            start: start.map(str::to_string),
            stop: stop.map(str::to_string),
            break_minutes: 30,
            worked_minutes: worked,
            contract_minutes: 456,
            corrected: false,
            missing_stop: false,
            out_of_zone: false,
        }
    }

    #[test]
    fn the_window_holds_this_week_and_the_three_before() {
        // Tuesday 24 November 2026.
        let w = Window::new(d(2026, 11, 24));
        assert_eq!((w.from, w.to), (d(2026, 11, 2), d(2026, 11, 29)));
        // A Monday and a Sunday belong to the same week.
        let (monday, sunday) = (Window::new(d(2026, 11, 23)), Window::new(d(2026, 11, 29)));
        assert_eq!((monday.from, monday.to), (sunday.from, sunday.to));
        // Across the year boundary: Monday 4 January 2027.
        let w = Window::new(d(2027, 1, 4));
        assert_eq!((w.from, w.to), (d(2026, 12, 14), d(2027, 1, 10)));
    }

    #[test]
    fn the_week_on_screen_moves_one_week_at_a_time_within_the_window() {
        let w = Window::new(d(2026, 11, 24));
        assert_eq!(w.monday(0), d(2026, 11, 23));
        assert_eq!(w.monday(1), d(2026, 11, 16));
        assert_eq!(w.monday(3), d(2026, 11, 2));
        // Never further than the oldest week.
        assert_eq!(w.monday(4), d(2026, 11, 2));
        assert_eq!((older(0), older(2), older(3)), (1, 3, 3));
        assert_eq!((newer(3), newer(1), newer(0)), (2, 0, 0));
        assert_eq!(
            (has_older(0), has_older(2), has_older(3)),
            (true, true, false)
        );
        assert_eq!((has_newer(0), has_newer(1)), (false, true));
    }

    #[test]
    fn the_week_title_names_this_and_last_week_and_dates_the_rest() {
        let w = Window::new(d(2026, 11, 24));
        assert_eq!(w.title(0), "Deze week");
        assert_eq!(w.title(1), "Vorige week");
        assert_eq!(w.title(2), "ma 9 nov – zo 15 nov");
        assert_eq!(w.title(3), "ma 2 nov – zo 8 nov");
    }

    #[test]
    fn a_day_row_reads_like_the_design() {
        let row = |day: &MyDayDto| week_row(day).text;
        assert_eq!(
            row(&day(d(2026, 11, 24), Some("07:42"), Some("15:30"), 438)),
            "di 24 nov · 07:42 – 15:30 · 7 u 18"
        );
        // A day that still runs: the start alone, no stop.
        assert_eq!(
            row(&day(d(2026, 11, 24), Some("07:42"), None, 65)),
            "di 24 nov · 07:42 · 1 u 05"
        );
        // A contract day without events, and a day with only a stop.
        assert_eq!(
            row(&day(d(2026, 11, 25), None, None, 0)),
            "wo 25 nov · 0 min"
        );
        assert_eq!(
            row(&day(d(2026, 11, 25), None, Some("15:30"), 0)),
            "wo 25 nov · 0 min"
        );
    }

    #[test]
    fn the_marks_of_a_day_come_in_a_fixed_order() {
        let mut d = day(d(2026, 11, 24), Some("07:42"), None, 300);
        d.out_of_zone = true;
        assert_eq!(week_row(&d).marks, [Mark::OutOfZone]);
        d.missing_stop = true;
        d.corrected = true;
        assert_eq!(
            week_row(&d).marks,
            [Mark::Corrected, Mark::MissingStop, Mark::OutOfZone]
        );
    }

    #[test]
    fn a_week_shows_its_days_and_the_totals_of_the_server() {
        let w = Window::new(d(2026, 11, 24));
        let dto = MyHoursDto {
            from: w.from,
            to: w.to,
            days: vec![
                // Friday of the week before this one.
                day(d(2026, 11, 20), Some("07:42"), Some("15:30"), 438),
                day(d(2026, 11, 23), Some("07:42"), Some("15:30"), 438),
                day(d(2026, 11, 24), Some("07:40"), Some("15:30"), 440),
            ],
            weeks: vec![
                MyWeekDto {
                    monday: d(2026, 11, 2),
                    worked_minutes: 0,
                    contract_minutes: 0,
                    deviation_minutes: 0,
                },
                MyWeekDto {
                    monday: d(2026, 11, 23),
                    worked_minutes: 878,
                    contract_minutes: 912,
                    deviation_minutes: -34,
                },
            ],
        };
        let texts = |monday: NaiveDate| {
            week_rows(&dto, monday)
                .into_iter()
                .map(|r| r.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            texts(w.monday(0)),
            [
                "ma 23 nov · 07:42 – 15:30 · 7 u 18",
                "di 24 nov · 07:40 – 15:30 · 7 u 20",
            ]
        );
        assert_eq!(
            week_totals(&dto, w.monday(0)),
            "Gewerkt 14 u 38 · contract 15 u 12 · -34 min"
        );
        // The week before has one day and no totals from the server: counted from its days.
        assert_eq!(texts(w.monday(1)), ["vr 20 nov · 07:42 – 15:30 · 7 u 18"]);
        assert_eq!(
            week_totals(&dto, w.monday(1)),
            "Gewerkt 7 u 18 · contract 7 u 36 · -18 min"
        );
        assert!(texts(w.monday(2)).is_empty());
        assert_eq!(
            week_totals(&dto, w.monday(2)),
            "Gewerkt 0 min · contract 0 min · 0 min"
        );
    }

    #[test]
    fn a_difference_carries_its_sign_only_when_not_zero() {
        assert_eq!(format_difference(13), "+13 min");
        assert_eq!(format_difference(-125), "-2 u 05");
        assert_eq!(format_difference(2065), "+34 u 25");
        assert_eq!(format_difference(0), "0 min");
    }

    /// The row of one day, through the same code as `week_rows`.
    fn week_row(day: &MyDayDto) -> DayRow {
        week_rows(
            &MyHoursDto {
                from: day.date,
                to: day.date,
                days: vec![day.clone()],
                weeks: Vec::new(),
            },
            monday_of(day.date),
        )
        .pop()
        .unwrap()
    }
}
