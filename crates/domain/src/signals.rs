//! Signals for missing registrations: from which moment a day without a start, or a start without
//! a stop, needs attention. Pure decision: callers pass the time in.

use chrono::{DateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};

use crate::day::{BreakRule, Event, summarize_day};

/// The largest margin on the daily difference an organisation or school can set, in minutes.
pub const MAX_DIFFERENCE_MARGIN_MINUTES: u32 = 60;

/// From when a missing registration counts as a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalSettings {
    /// Local time of day from which a day without a start counts; `None` switches the signal off.
    pub missing_start_after: Option<NaiveTime>,
    /// Minutes after a start without a stop from which the missing stop counts.
    pub missing_stop_after_minutes: u32,
    /// Tolerance in minutes on the daily difference with the contract: a day that deviates this
    /// much or less counts as on time. See [`crate::margined_deviation`].
    pub difference_margin_minutes: u32,
}

/// A local time of day written as `HH:MM` (two digits each), or `None`.
pub fn parse_hhmm(text: &str) -> Option<NaiveTime> {
    let bytes = text.as_bytes();
    (bytes.len() == 5 && bytes[2] == b':' && bytes[..2].iter().all(u8::is_ascii_digit))
        .then(|| NaiveTime::parse_from_str(text, "%H:%M").ok())
        .flatten()
}

/// A school's overrides of the organisation's [`SignalSettings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SignalOverrides {
    /// The school switches the start signal off; it then sets no time of its own.
    pub missing_start_off: bool,
    /// The school's own start time; `None` follows the organisation.
    pub missing_start_after: Option<NaiveTime>,
    /// The school's own stop time; `None` follows the organisation.
    pub missing_stop_after_minutes: Option<u32>,
    /// The school's own difference margin; `None` follows the organisation.
    pub difference_margin_minutes: Option<u32>,
}

/// The settings that apply at one school: its off switch, else its own time, else the
/// organisation's. Without a school, the organisation's.
pub fn settings_at(
    overrides: Option<SignalOverrides>,
    organisation: &SignalSettings,
) -> SignalSettings {
    let Some(o) = overrides else {
        return *organisation;
    };
    SignalSettings {
        missing_start_after: if o.missing_start_off {
            None
        } else {
            o.missing_start_after.or(organisation.missing_start_after)
        },
        missing_stop_after_minutes: o
            .missing_stop_after_minutes
            .unwrap_or(organisation.missing_stop_after_minutes),
        difference_margin_minutes: o
            .difference_margin_minutes
            .unwrap_or(organisation.difference_margin_minutes),
    }
}

/// The most lenient settings of several schools, for someone who works at more than one and has
/// nothing recorded yet: the start signal is off as soon as one school has it off, otherwise the
/// latest start time; the stop time and the difference margin are the largest. Without schools, the organisation's.
pub fn most_lenient(
    overrides: &[SignalOverrides],
    organisation: &SignalSettings,
) -> SignalSettings {
    if overrides.is_empty() {
        return *organisation;
    }
    let each: Vec<SignalSettings> = overrides
        .iter()
        .map(|o| settings_at(Some(*o), organisation))
        .collect();
    SignalSettings {
        missing_start_after: if each.iter().any(|s| s.missing_start_after.is_none()) {
            None
        } else {
            each.iter().filter_map(|s| s.missing_start_after).max()
        },
        missing_stop_after_minutes: each
            .iter()
            .map(|s| s.missing_stop_after_minutes)
            .max()
            .unwrap_or(organisation.missing_stop_after_minutes),
        difference_margin_minutes: each
            .iter()
            .map(|s| s.difference_margin_minutes)
            .max()
            .unwrap_or(organisation.difference_margin_minutes),
    }
}

impl Default for SignalSettings {
    fn default() -> Self {
        Self {
            missing_start_after: NaiveTime::from_hms_opt(10, 0, 0),
            missing_stop_after_minutes: 720,
            difference_margin_minutes: 0,
        }
    }
}

/// A registration that is missing and needs attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingSignal {
    /// No start on a day with contract time; `since` is the configured local time.
    Start { since: NaiveTime },
    /// A start without a stop; `since` is the start that is still open.
    Stop { since: DateTime<Utc> },
}

/// The signal of one day, or `None` when nothing is missing (yet).
///
/// `events` are the day's effective events, `contract_minutes` the contract time of that weekday,
/// `now` the current instant, `local_time` the local time of day at `now` and `day_over` whether
/// the day lies in the past. A missing stop always counts on a day that is over; today it counts
/// once `missing_stop_after_minutes` have passed since the start. A missing start counts on a day
/// with contract time once the local time has reached `missing_start_after`, also on a day that is
/// over. A missing stop wins over a missing start: whoever never stopped cannot have started again.
pub fn missing_signal(
    events: &[Event],
    contract_minutes: u32,
    now: DateTime<Utc>,
    local_time: NaiveTime,
    settings: &SignalSettings,
    day_over: bool,
) -> Option<MissingSignal> {
    let summary = summarize_day(
        events,
        &BreakRule {
            minutes: 0,
            applies_after_minutes: 0,
        },
        now,
        day_over,
    );
    if let Some(since) = summary.open_since {
        let open = u32::try_from((now - since).num_minutes().max(0)).unwrap_or(u32::MAX);
        if day_over || open >= settings.missing_stop_after_minutes {
            return Some(MissingSignal::Stop { since });
        }
    }
    let after = settings.missing_start_after?;
    if summary.first_start.is_none() && contract_minutes > 0 && (day_over || local_time >= after) {
        return Some(MissingSignal::Start { since: after });
    }
    None
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::day::EventKind;

    const TEN: NaiveTime = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
    const OFF: SignalSettings = SignalSettings {
        missing_start_after: None,
        missing_stop_after_minutes: 720,
        difference_margin_minutes: 0,
    };

    fn at(h: u32, m: u32) -> DateTime<Utc> {
        // A Tuesday in March 2026, Brussels time (UTC+1): 08:00 local is 07:00 UTC.
        Utc.with_ymd_and_hms(2026, 3, 10, h, m, 0).unwrap()
    }

    fn start(h: u32, m: u32) -> Event {
        Event {
            kind: EventKind::Start,
            at: at(h, m),
        }
    }

    fn stop(h: u32, m: u32) -> Event {
        Event {
            kind: EventKind::Stop,
            at: at(h, m),
        }
    }

    fn clock(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn default() -> SignalSettings {
        SignalSettings::default()
    }

    #[test]
    fn a_time_of_day_needs_two_digits_each() {
        assert_eq!(parse_hhmm("10:00"), Some(TEN));
        assert_eq!(parse_hhmm("00:00"), NaiveTime::from_hms_opt(0, 0, 0));
        for bad in [
            "9:30", "24:00", "", "09:3", "09:30:00", "10:0", "10h00", "ab:cd",
        ] {
            assert_eq!(parse_hhmm(bad), None, "{bad}");
        }
    }

    fn o(start: Option<u32>, stop: Option<u32>, off: bool) -> SignalOverrides {
        SignalOverrides {
            missing_start_off: off,
            missing_start_after: start.map(|h| NaiveTime::from_hms_opt(h, 0, 0).unwrap()),
            missing_stop_after_minutes: stop,
            difference_margin_minutes: None,
        }
    }

    fn settings(start: Option<u32>, stop: u32) -> SignalSettings {
        SignalSettings {
            missing_start_after: start.map(|h| NaiveTime::from_hms_opt(h, 0, 0).unwrap()),
            missing_stop_after_minutes: stop,
            difference_margin_minutes: 0,
        }
    }

    #[test]
    fn a_school_off_wins_over_its_time_and_the_organisation() {
        let org = settings(Some(10), 720);
        assert_eq!(settings_at(None, &org), org);
        assert_eq!(settings_at(Some(SignalOverrides::default()), &org), org);
        // The school's own time, else the organisation's; the stop time independent of the start.
        assert_eq!(
            settings_at(Some(o(Some(9), Some(600), false)), &org),
            settings(Some(9), 600)
        );
        assert_eq!(
            settings_at(Some(o(None, Some(600), false)), &org),
            settings(Some(10), 600)
        );
        assert_eq!(
            settings_at(Some(o(Some(9), None, false)), &org),
            settings(Some(9), 720)
        );
        // Off beats a time; an organisation with the signal off stays off.
        assert_eq!(
            settings_at(Some(o(None, None, true)), &org),
            settings(None, 720)
        );
        assert_eq!(
            settings_at(Some(o(None, None, false)), &settings(None, 720)),
            settings(None, 720)
        );
    }

    #[test]
    fn several_schools_take_the_most_lenient() {
        let org = settings(Some(10), 720);
        assert_eq!(most_lenient(&[], &org), org);
        // School A follows the organisation (10:00), school B starts at 13:30: the later time.
        assert_eq!(
            most_lenient(&[o(None, None, false), o(Some(13), Some(600), false)], &org),
            settings(Some(13), 720)
        );
        assert_eq!(
            most_lenient(
                &[o(Some(8), Some(900), false), o(Some(13), None, false)],
                &org
            ),
            settings(Some(13), 900)
        );
        // One school with the signal off switches it off for the person.
        assert_eq!(
            most_lenient(&[o(None, None, true), o(Some(8), None, false)], &org),
            settings(None, 720)
        );
        assert_eq!(
            most_lenient(&[o(None, None, false)], &settings(None, 720)),
            settings(None, 720)
        );
    }

    #[test]
    fn the_difference_margin_follows_the_school_else_the_organisation_else_the_largest() {
        let org = SignalSettings {
            difference_margin_minutes: 5,
            ..settings(Some(10), 720)
        };
        let m = |margin: Option<u32>| SignalOverrides {
            difference_margin_minutes: margin,
            ..SignalOverrides::default()
        };
        assert_eq!(settings_at(None, &org).difference_margin_minutes, 5);
        assert_eq!(
            settings_at(Some(m(None)), &org).difference_margin_minutes,
            5
        );
        assert_eq!(
            settings_at(Some(m(Some(0))), &org).difference_margin_minutes,
            0
        );
        assert_eq!(
            settings_at(Some(m(Some(10))), &org).difference_margin_minutes,
            10
        );
        assert_eq!(most_lenient(&[], &org).difference_margin_minutes, 5);
        assert_eq!(
            most_lenient(&[m(Some(0)), m(Some(10)), m(None)], &org).difference_margin_minutes,
            10
        );
        assert_eq!(
            most_lenient(&[m(Some(0))], &org).difference_margin_minutes,
            0
        );
    }

    #[test]
    fn defaults_are_ten_oclock_and_twelve_hours() {
        assert_eq!(
            default(),
            SignalSettings {
                missing_start_after: Some(TEN),
                missing_stop_after_minutes: 720,
                difference_margin_minutes: 0,
            }
        );
    }

    // --- missing start ---

    #[test]
    fn no_start_signal_before_the_time() {
        let s = default();
        assert_eq!(
            missing_signal(&[], 456, at(7, 30), clock(8, 30), &s, false),
            None
        );
        assert_eq!(
            missing_signal(&[], 456, at(7, 59), clock(9, 59), &s, false),
            None
        );
    }

    #[test]
    fn no_start_counts_exactly_at_the_time() {
        let s = default();
        assert_eq!(
            missing_signal(&[], 456, at(9, 0), clock(10, 0), &s, false),
            Some(MissingSignal::Start { since: TEN })
        );
        assert_eq!(
            missing_signal(&[], 456, at(13, 0), clock(14, 0), &s, false),
            Some(MissingSignal::Start { since: TEN })
        );
    }

    #[test]
    fn no_start_signal_without_contract_time_that_day() {
        let s = default();
        assert_eq!(
            missing_signal(&[], 0, at(13, 0), clock(14, 0), &s, false),
            None
        );
    }

    #[test]
    fn no_start_signal_when_the_setting_is_off() {
        assert_eq!(
            missing_signal(&[], 456, at(13, 0), clock(14, 0), &OFF, false),
            None
        );
        // A day that is over does not change that.
        assert_eq!(
            missing_signal(&[], 456, at(13, 0), clock(14, 0), &OFF, true),
            None
        );
    }

    #[test]
    fn started_late_but_started_is_no_signal() {
        let s = default();
        assert_eq!(
            missing_signal(&[start(10, 30)], 456, at(11, 0), clock(12, 0), &s, false),
            None
        );
        let done = [start(10, 30), stop(12, 0)];
        assert_eq!(
            missing_signal(&done, 456, at(12, 0), clock(13, 0), &s, false),
            None
        );
        assert_eq!(
            missing_signal(&done, 456, at(12, 0), clock(13, 0), &s, true),
            None
        );
    }

    #[test]
    fn a_stop_without_a_start_is_a_missing_start() {
        let s = default();
        assert_eq!(
            missing_signal(&[stop(12, 0)], 456, at(12, 0), clock(13, 0), &s, false),
            Some(MissingSignal::Start { since: TEN })
        );
    }

    #[test]
    fn a_day_over_without_a_start_counts_whatever_the_time() {
        let s = default();
        assert_eq!(
            missing_signal(&[], 456, at(23, 0), clock(0, 30), &s, true),
            Some(MissingSignal::Start { since: TEN })
        );
    }

    #[test]
    fn the_configured_time_is_reported() {
        let s = SignalSettings {
            missing_start_after: Some(clock(8, 15)),
            missing_stop_after_minutes: 720,
            difference_margin_minutes: 0,
        };
        assert_eq!(
            missing_signal(&[], 456, at(8, 0), clock(9, 0), &s, false),
            Some(MissingSignal::Start {
                since: clock(8, 15)
            })
        );
    }

    // --- missing stop ---

    #[test]
    fn an_open_start_counts_after_the_configured_minutes() {
        let s = default();
        let since = at(7, 0);
        // 11 hours after the start: nothing yet.
        assert_eq!(
            missing_signal(
                std::slice::from_ref(&start(7, 0)),
                456,
                at(18, 0),
                clock(19, 0),
                &s,
                false
            ),
            None
        );
        // Exactly 720 minutes later it counts.
        assert_eq!(
            missing_signal(
                std::slice::from_ref(&start(7, 0)),
                456,
                at(19, 0),
                clock(20, 0),
                &s,
                false
            ),
            Some(MissingSignal::Stop { since })
        );
        // One minute more still counts.
        assert_eq!(
            missing_signal(
                std::slice::from_ref(&start(7, 0)),
                456,
                at(19, 1),
                clock(20, 1),
                &s,
                false
            ),
            Some(MissingSignal::Stop { since })
        );
    }

    #[test]
    fn the_stop_signal_reports_the_open_start_not_an_earlier_one() {
        let s = default();
        let events = [start(6, 0), stop(7, 0), start(16, 0)];
        assert_eq!(
            missing_signal(&events, 456, at(23, 59), clock(0, 59), &s, true),
            Some(MissingSignal::Stop { since: at(16, 0) })
        );
    }

    #[test]
    fn a_day_over_with_an_open_start_always_counts() {
        let s = SignalSettings {
            missing_start_after: Some(TEN),
            missing_stop_after_minutes: 720,
            difference_margin_minutes: 0,
        };
        // Only 30 minutes after the start, but the day is over.
        assert_eq!(
            missing_signal(&[start(23, 30)], 456, at(23, 59), clock(0, 59), &s, true),
            Some(MissingSignal::Stop { since: at(23, 30) })
        );
    }

    #[test]
    fn a_stopped_day_is_no_signal() {
        let s = default();
        let events = [start(6, 0), stop(14, 0)];
        assert_eq!(
            missing_signal(&events, 456, at(23, 0), clock(0, 0), &s, true),
            None
        );
    }

    #[test]
    fn an_open_start_is_never_a_missing_start() {
        let s = default();
        // An open start from 10 minutes ago and no stop: not yet a stop signal, and the start
        // exists, so there is no start signal either.
        let events = [start(13, 50)];
        assert_eq!(
            missing_signal(&events, 456, at(14, 0), clock(15, 0), &s, false),
            None
        );
        // A day over with an open start and contract time: the stop is reported, once.
        let events = [start(13, 50)];
        assert_eq!(
            missing_signal(&events, 456, at(14, 0), clock(15, 0), &s, true),
            Some(MissingSignal::Stop { since: at(13, 50) })
        );
    }

    #[test]
    fn a_now_before_the_start_never_counts() {
        let s = SignalSettings {
            missing_start_after: Some(TEN),
            missing_stop_after_minutes: 1,
            difference_margin_minutes: 0,
        };
        assert_eq!(
            missing_signal(&[start(7, 0)], 456, at(6, 0), clock(7, 0), &s, false),
            None
        );
    }

    #[test]
    fn unsorted_events_and_a_second_start_are_handled() {
        let s = default();
        // A double start: the second one is ignored, the first opens the day.
        let events = [stop(15, 0), start(20, 5), start(6, 0), start(20, 0)];
        assert_eq!(
            missing_signal(&events, 456, at(23, 59), clock(0, 59), &s, true),
            Some(MissingSignal::Stop { since: at(20, 0) })
        );
    }
}
