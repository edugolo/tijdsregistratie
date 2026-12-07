//! Pure helpers of "Mijn uren": the weeks the screen asks for and shows, the week on screen and
//! the text of a day row. No browser calls, so everything here is unit tested.

use chrono::{Duration, NaiveDate};
use i18n_embed_fl::fl;

use crate::api::my_hours::{MyDayDto, MyHoursDto};
use crate::client::fmt::{day_label, monday_of};
use crate::client::i18n::{LANGUAGE_LOADER, format_duration};

/// How many weeks the screen holds: this week and the three before.
pub const WEEK_COUNT: u8 = 4;

/// The weeks around one day: this week and the three before it, Monday to Sunday.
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

/// The period the screen asks for on a device whose date is `today`: the four weeks around it,
/// from the Monday of the oldest week of the day before to the day after. So it also holds the
/// weeks of the organisation's today when the device is a day off in either direction. The
/// server cuts it at its own today.
pub fn request(today: NaiveDate) -> Window {
    Window {
        today,
        from: monday_of(today - Duration::days(1)) - Duration::days(7 * i64::from(WEEK_COUNT - 1)),
        to: today + Duration::days(1),
    }
}

/// The weeks to show once the data is there: those of the organisation's today, which can be a
/// day off from the device's date that asked for them (the request covers that). When the
/// organisation's today lies outside the asked period (a device that is more than a day off),
/// the asked weeks are kept: they hold the data.
pub fn shown_window(data: &MyHoursDto, requested: &Window) -> Window {
    let shown = Window::new(data.today);
    if requested.from <= data.today && data.today <= requested.to {
        shown
    } else {
        *requested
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
    /// A stop without a start.
    NoStart,
    /// A start on a day that is over, without a stop.
    MissingStop,
    /// Today, started and not stopped yet.
    Running,
    /// A start or stop recorded outside the school.
    OutOfZone,
    /// A day off: the contract does not count.
    DayOff,
}

/// One day on screen: `ma 24 nov · 07:42 – 15:30 ·` and then `7 u 18`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DayRow {
    /// The day and its times, ending in the separator before the duration.
    pub prefix: String,
    /// The net worked time; it never breaks inside.
    pub worked: String,
    pub marks: Vec<Mark>,
}

fn day_row(day: &MyDayDto, today: NaiveDate) -> DayRow {
    // A stop without a start shows that stop; a day without either shows no times.
    let times = match (&day.start, &day.stop) {
        (Some(start), Some(stop)) => Some(fl!(
            LANGUAGE_LOADER,
            "my-hours-day-times",
            start = start.as_str(),
            stop = stop.as_str()
        )),
        (Some(only), None) | (None, Some(only)) => Some(only.clone()),
        (None, None) => None,
    };
    let prefix = match times {
        Some(times) => fl!(
            LANGUAGE_LOADER,
            "my-hours-day-with-times",
            date = day_label(day.date),
            times = times.as_str()
        ),
        None => fl!(
            LANGUAGE_LOADER,
            "my-hours-day-without-times",
            date = day_label(day.date)
        ),
    };
    let mut marks = Vec::new();
    if day.day_off.is_some() {
        marks.push(Mark::DayOff);
    }
    if day.corrected {
        marks.push(Mark::Corrected);
    }
    if day.start.is_none() && day.stop.is_some() {
        marks.push(Mark::NoStart);
    }
    if day.missing_stop {
        marks.push(Mark::MissingStop);
    }
    if day.date == today && day.start.is_some() && day.stop.is_none() {
        marks.push(Mark::Running);
    }
    if day.out_of_zone {
        marks.push(Mark::OutOfZone);
    }
    DayRow {
        prefix,
        worked: format_duration(day.worked_minutes),
        marks,
    }
}

/// The days of the week that starts on `monday`, oldest first (the server sorts them).
fn days_of<'a>(dto: &'a MyHoursDto, monday: NaiveDate) -> impl Iterator<Item = &'a MyDayDto> + 'a {
    let sunday = monday + Duration::days(6);
    dto.days
        .iter()
        .filter(move |day| monday <= day.date && day.date <= sunday)
}

/// The rows of the week that starts on `monday`, oldest day first. `today` is the organisation's.
pub fn week_rows(dto: &MyHoursDto, monday: NaiveDate, today: NaiveDate) -> Vec<DayRow> {
    days_of(dto, monday)
        .map(|day| day_row(day, today))
        .collect()
}

/// `Gewerkt 34 u 25 · contract 34 u 12 · verschil +0 u 13`, from the totals of the server, plus
/// " (tot vandaag)" for the week of the organisation's today. A week the server did not total (it
/// lies outside the loaded period) is counted from its days; a week without rows or contract has
/// no totals.
pub fn week_totals(dto: &MyHoursDto, monday: NaiveDate) -> Option<String> {
    let (worked, contract, difference) = match dto.weeks.iter().find(|week| week.monday == monday) {
        Some(week) => (
            week.worked_minutes,
            week.contract_minutes,
            week.deviation_minutes,
        ),
        None => {
            let (worked, contract, difference) =
                days_of(dto, monday).fold((0, 0, 0), |(w, c, d), day| {
                    (
                        w + day.worked_minutes,
                        c + day.contract_minutes,
                        d + day.deviation_minutes,
                    )
                });
            (worked, contract, difference)
        }
    };
    if contract == 0 && days_of(dto, monday).next().is_none() {
        return None;
    }
    let mut text = fl!(
        LANGUAGE_LOADER,
        "my-hours-totals",
        worked = unbreakable(format_duration(worked)),
        contract = unbreakable(format_duration(contract)),
        difference = unbreakable(signed_duration(difference))
    );
    if monday == monday_of(dto.today) {
        text.push(' ');
        text.push_str(&fl!(LANGUAGE_LOADER, "my-hours-so-far"));
    }
    Some(text)
}

/// A difference in the duration style of the employee screens, with the sign in front: `+13 min`,
/// `-6 u 51`; zero has no sign.
fn signed_duration(minutes: i32) -> String {
    let text = format_duration(minutes.unsigned_abs());
    if minutes > 0 {
        format!("+{text}")
    } else if minutes < 0 {
        format!("-{text}")
    } else {
        text
    }
}

/// A duration with non-breaking spaces, so that a line never breaks inside "34 u 25".
fn unbreakable(text: String) -> String {
    text.replace(' ', "\u{a0}")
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
            day_off: None,
            deviation_minutes: i32::try_from(worked).unwrap() - 456,
            corrected: false,
            missing_stop: false,
            out_of_zone: false,
        }
    }

    /// The row of one day, through the same code as `week_rows`.
    fn week_row(day: &MyDayDto, today: NaiveDate) -> DayRow {
        week_rows(
            &MyHoursDto {
                from: day.date,
                to: day.date,
                today,
                days: vec![day.clone()],
                weeks: Vec::new(),
            },
            monday_of(day.date),
            today,
        )
        .pop()
        .unwrap()
    }

    /// What the screen shows: the prefix, a space, then the duration.
    fn text(row: &DayRow) -> String {
        format!("{} {}", row.prefix, row.worked)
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
    fn the_request_spans_the_weeks_around_the_device() {
        // The server cuts the period at its own today; the device asks for the four weeks around
        // its date, a day off in either direction, up to the day after.
        // Wednesday 25 November.
        let asked = request(d(2026, 11, 25));
        assert_eq!((asked.from, asked.to), (d(2026, 11, 2), d(2026, 11, 26)));
        // A Monday counts the week before it too: the organisation may still be on Sunday.
        let monday = request(d(2026, 11, 30));
        assert_eq!((monday.from, monday.to), (d(2026, 11, 2), d(2026, 12, 1)));
        // A Sunday reaches into the next week: the organisation may already be on Monday.
        let sunday = request(d(2026, 11, 29));
        assert_eq!((sunday.from, sunday.to), (d(2026, 11, 2), d(2026, 11, 30)));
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
    fn the_request_covers_a_device_a_day_off() {
        // A day ahead on Monday 30 November (the organisation is on Sunday 29 November), and a
        // day behind on Sunday 29 November (the organisation is on Monday 30 November).
        for (device, organisation) in [
            (d(2026, 11, 30), d(2026, 11, 29)),
            (d(2026, 11, 29), d(2026, 11, 30)),
        ] {
            let asked = request(device);
            let mut data = MyHoursDto {
                from: asked.from,
                to: organisation,
                today: organisation,
                ..MyHoursDto::default()
            };
            let shown = shown_window(&data, &asked);
            assert_eq!(shown.title(0), "Deze week", "device {device}");
            for back in 0..WEEK_COUNT {
                let monday = shown.monday(back);
                assert!(
                    asked.from <= monday,
                    "device {device}: week {back} starts before the request"
                );
                assert!(
                    monday <= organisation,
                    "device {device}: week {back} lies after today"
                );
            }
            // The organisation totals this week; the screen says "up to today".
            data.weeks.push(MyWeekDto {
                monday: shown.monday(0),
                worked_minutes: 438,
                contract_minutes: 456,
                deviation_minutes: -18,
            });
            assert_eq!(
                week_totals(&data, shown.monday(0)).as_deref(),
                Some(
                    "Gewerkt 7\u{a0}u\u{a0}18 · contract 7\u{a0}u\u{a0}36 · verschil -18\u{a0}min (tot vandaag)"
                ),
                "device {device}"
            );
        }
    }

    #[test]
    fn the_weeks_shown_follow_the_organisation_not_the_device() {
        // The device thinks it is Monday 30 November; the organisation is still on Sunday 29
        // November and cuts the period there.
        let requested = request(d(2026, 11, 30));
        assert_eq!(
            (requested.from, requested.to),
            (d(2026, 11, 2), d(2026, 12, 1))
        );
        let dto = MyHoursDto {
            from: requested.from,
            to: d(2026, 11, 29),
            today: d(2026, 11, 29),
            days: vec![
                day(d(2026, 11, 23), Some("07:42"), Some("15:30"), 438),
                day(d(2026, 11, 29), Some("07:42"), None, 65),
            ],
            weeks: Vec::new(),
        };
        let shown = shown_window(&dto, &requested);
        assert_eq!(shown.monday(0), d(2026, 11, 23));
        assert_eq!(shown.title(0), "Deze week");
        assert!(
            !has_newer(0),
            "nothing after the organisation's current week"
        );
        assert_eq!(shown.title(1), "Vorige week");
        // The device's own week has nothing; Sunday still runs.
        assert!(week_rows(&dto, d(2026, 11, 30), dto.today).is_empty());
        let sunday = &week_rows(&dto, shown.monday(0), dto.today)[1];
        assert_eq!(sunday.marks, [Mark::Running]);
        // A device that is weeks off keeps the weeks it asked for: those hold the data.
        let far = MyHoursDto {
            today: d(2026, 11, 1),
            ..dto.clone()
        };
        assert_eq!(shown_window(&far, &requested), requested);
    }

    #[test]
    fn a_day_row_reads_like_the_design() {
        let today = d(2026, 11, 24);
        let complete = week_row(
            &day(d(2026, 11, 24), Some("07:42"), Some("15:30"), 438),
            today,
        );
        assert_eq!(text(&complete), "di 24 nov · 07:42 – 15:30 · 7 u 18");
        // The duration stands apart, so it never breaks inside "7 u 18".
        assert_eq!(
            (complete.prefix.as_str(), complete.worked.as_str()),
            ("di 24 nov · 07:42 – 15:30 ·", "7 u 18")
        );
        // A contract day without events.
        let none = week_row(&day(d(2026, 11, 25), None, None, 0), today);
        assert_eq!(
            (text(&none), none.marks),
            ("wo 25 nov · 0 min".to_string(), vec![])
        );
    }

    #[test]
    fn a_day_without_start_shows_its_stop_and_says_so() {
        let row = week_row(
            &day(d(2026, 11, 23), None, Some("15:30"), 0),
            d(2026, 11, 24),
        );
        assert_eq!(text(&row), "ma 23 nov · 15:30 · 0 min");
        assert_eq!(row.marks, [Mark::NoStart]);
    }

    #[test]
    fn a_running_day_says_so_and_an_older_open_day_too() {
        // Today, still running: no stop yet is normal, the row says it is busy.
        let running = week_row(
            &day(d(2026, 11, 24), Some("07:42"), None, 65),
            d(2026, 11, 24),
        );
        assert_eq!(text(&running), "di 24 nov · 07:42 · 1 u 05");
        assert_eq!(running.marks, [Mark::Running]);
        // An earlier day that was never stopped: the server flags it.
        let mut open = day(d(2026, 11, 23), Some("07:42"), None, 65);
        open.missing_stop = true;
        assert_eq!(week_row(&open, d(2026, 11, 24)).marks, [Mark::MissingStop]);
        // A start without a stop on another day than today is not "busy".
        let later = week_row(
            &day(d(2026, 11, 25), Some("07:42"), None, 65),
            d(2026, 11, 24),
        );
        assert_eq!(later.marks, []);
    }

    #[test]
    fn a_day_off_gets_its_mark_first() {
        let mut off = day(d(2026, 11, 24), None, None, 0);
        off.day_off = Some("Studiedag".into());
        assert_eq!(week_row(&off, d(2026, 11, 25)).marks, [Mark::DayOff]);
        off.corrected = true;
        assert_eq!(
            week_row(&off, d(2026, 11, 25)).marks,
            [Mark::DayOff, Mark::Corrected]
        );
    }

    #[test]
    fn the_marks_of_a_day_come_in_a_fixed_order() {
        let today = d(2026, 11, 25);
        let mut stop_only = day(d(2026, 11, 24), None, Some("15:30"), 300);
        assert_eq!(week_row(&stop_only, today).marks, [Mark::NoStart]);
        stop_only.corrected = true;
        stop_only.out_of_zone = true;
        assert_eq!(
            week_row(&stop_only, today).marks,
            [Mark::Corrected, Mark::NoStart, Mark::OutOfZone]
        );
        stop_only.missing_stop = true;
        assert_eq!(
            week_row(&stop_only, today).marks,
            [
                Mark::Corrected,
                Mark::NoStart,
                Mark::MissingStop,
                Mark::OutOfZone
            ]
        );
    }

    #[test]
    fn a_week_shows_its_days_and_the_totals_of_the_server() {
        let w = Window::new(d(2026, 11, 24));
        let dto = MyHoursDto {
            from: w.from,
            to: w.to,
            today: w.today,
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
            week_rows(&dto, monday, dto.today)
                .iter()
                .map(text)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            texts(w.monday(0)),
            [
                "ma 23 nov · 07:42 – 15:30 · 7 u 18",
                "di 24 nov · 07:40 – 15:30 · 7 u 20",
            ]
        );
        // The current week says that it counts up to today.
        assert_eq!(
            week_totals(&dto, w.monday(0)).as_deref(),
            Some(
                "Gewerkt 14\u{a0}u\u{a0}38 · contract 15\u{a0}u\u{a0}12 · verschil -34\u{a0}min (tot vandaag)"
            )
        );
        // The week before has one day and no totals from the server: counted from its days.
        assert_eq!(texts(w.monday(1)), ["vr 20 nov · 07:42 – 15:30 · 7 u 18"]);
        assert_eq!(
            week_totals(&dto, w.monday(1)).as_deref(),
            Some("Gewerkt 7\u{a0}u\u{a0}18 · contract 7\u{a0}u\u{a0}36 · verschil -18\u{a0}min")
        );
        // A week without rows or contract has no totals.
        assert!(texts(w.monday(2)).is_empty());
        assert_eq!(week_totals(&dto, w.monday(2)), None);
    }

    #[test]
    fn the_totals_name_the_difference_with_its_sign() {
        let w = Window::new(d(2026, 11, 24));
        let dto = MyHoursDto {
            today: w.today,
            weeks: vec![MyWeekDto {
                monday: w.monday(0),
                worked_minutes: 2065,
                contract_minutes: 2052,
                deviation_minutes: 13,
            }],
            ..MyHoursDto::default()
        };
        assert_eq!(
            week_totals(&dto, w.monday(0)).as_deref(),
            Some(
                "Gewerkt 34\u{a0}u\u{a0}25 · contract 34\u{a0}u\u{a0}12 · verschil +13\u{a0}min (tot vandaag)"
            )
        );
        let behind = MyHoursDto {
            weeks: vec![MyWeekDto {
                monday: w.monday(1),
                worked_minutes: 0,
                contract_minutes: 456,
                deviation_minutes: -456,
            }],
            days: vec![day(d(2026, 11, 20), None, None, 0)],
            ..dto.clone()
        };
        assert_eq!(
            week_totals(&behind, w.monday(1)).as_deref(),
            Some("Gewerkt 0\u{a0}min · contract 7\u{a0}u\u{a0}36 · verschil -7\u{a0}u\u{a0}36")
        );
    }
}
