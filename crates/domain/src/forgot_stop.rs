//! "Forgot to stop": when somebody whose day is still open should get a nudge. Pure decision:
//! callers pass the day's effective events, the contract, the settings and the time in.

use chrono::{DateTime, NaiveTime, Utc};

use crate::day::{BreakRule, Event, summarize_day};
use crate::signals::{MissingSignal, SignalSettings, missing_signal};

/// Minutes of work beyond the contract and the margin before the nudge, so somebody who works a
/// little longer on purpose is not disturbed.
pub const FORGOT_STOP_GRACE_MINUTES: u32 = 30;

/// The start that is still open when the person should be nudged to stop, or `None`.
///
/// `events` are the day's effective events (today, in the organisation's time zone). The day must
/// be open: its last event a start. The nudge comes at the first of two moments:
///
/// - the worked time so far (breaks deducted by `rule`) reaches the contract minutes of the day
///   plus the margin and `grace_minutes`, only on a day with contract time; or
/// - the moment "Niet gestopt" appears on "Vandaag": `settings.missing_stop_after_minutes` after
///   the start (the decision of [`missing_signal`] itself, so the two never differ). This is the
///   only rule without contract time or on a day off.
pub fn forgot_stop_since(
    events: &[Event],
    rule: &BreakRule,
    contract_minutes: u32,
    settings: &SignalSettings,
    grace_minutes: u32,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let summary = summarize_day(events, rule, now, false);
    let since = summary.open_since?;
    // With a start open the missing start can never be the answer, so the local time is moot.
    if let Some(MissingSignal::Stop { since }) = missing_signal(
        events,
        contract_minutes,
        now,
        NaiveTime::MIN,
        settings,
        false,
    ) {
        return Some(since);
    }
    let limit = contract_minutes
        .saturating_add(settings.difference_margin_minutes)
        .saturating_add(grace_minutes);
    (contract_minutes > 0 && summary.net_minutes >= limit).then_some(since)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::day::EventKind;

    const NO_BREAK: BreakRule = BreakRule {
        minutes: 0,
        applies_after_minutes: 0,
    };

    fn at(h: u32, m: u32) -> DateTime<Utc> {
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

    fn settings(margin: u32) -> SignalSettings {
        SignalSettings {
            missing_start_after: None,
            missing_stop_after_minutes: 720,
            difference_margin_minutes: margin,
        }
    }

    fn decide(
        events: &[Event],
        contract: u32,
        margin: u32,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        forgot_stop_since(
            events,
            &NO_BREAK,
            contract,
            &settings(margin),
            FORGOT_STOP_GRACE_MINUTES,
            now,
        )
    }

    #[test]
    fn the_nudge_comes_at_contract_plus_margin_plus_grace_exactly() {
        // 8 h contract, 10 min margin, 30 min grace: 8 h 40 after a start at 07:00 is 15:40.
        let events = [start(7, 0)];
        assert_eq!(decide(&events, 480, 10, at(15, 39)), None);
        assert_eq!(decide(&events, 480, 10, at(15, 40)), Some(at(7, 0)));
        assert_eq!(decide(&events, 480, 10, at(18, 0)), Some(at(7, 0)));
    }

    #[test]
    fn earlier_work_counts_and_the_break_is_deducted() {
        // 07:00 to 09:00 done, restarted at 09:30; a 30 minute break applies after 4 h.
        let events = [start(7, 0), stop(9, 0), start(9, 30)];
        let rule = BreakRule {
            minutes: 30,
            applies_after_minutes: 240,
        };
        let at_time = |now| forgot_stop_since(&events, &rule, 480, &settings(0), 30, now);
        // Gross 2 h + 6 h 30 at 16:00 is 8 h 30; the 30 minute break leaves 8 h, below the 8 h 30
        // limit (contract 8 h plus 30 minutes grace). A half hour later the limit is reached.
        assert_eq!(at_time(at(16, 0)), None);
        assert_eq!(at_time(at(16, 30)), Some(at(9, 30)));
    }

    #[test]
    fn without_contract_time_only_the_missing_stop_moment_counts() {
        let events = [start(7, 0)];
        assert_eq!(decide(&events, 0, 0, at(18, 59)), None);
        // 720 minutes after the start: exactly when "Niet gestopt" shows on "Vandaag".
        assert_eq!(decide(&events, 0, 0, at(19, 0)), Some(at(7, 0)));
    }

    #[test]
    fn the_missing_stop_moment_wins_when_it_comes_first() {
        let events = [start(7, 0)];
        let early = SignalSettings {
            missing_stop_after_minutes: 300,
            ..settings(0)
        };
        let nudge = |now| forgot_stop_since(&events, &NO_BREAK, 480, &early, 30, now);
        assert_eq!(nudge(at(11, 59)), None);
        assert_eq!(nudge(at(12, 0)), Some(at(7, 0)));
    }

    #[test]
    fn a_closed_or_empty_day_is_never_nudged() {
        assert_eq!(decide(&[], 480, 0, at(18, 0)), None);
        assert_eq!(decide(&[start(7, 0), stop(15, 0)], 480, 0, at(23, 0)), None);
        // Another start after the stop opens the day again.
        let reopened = [start(7, 0), stop(12, 0), start(13, 0)];
        assert_eq!(decide(&reopened, 480, 0, at(14, 0)), None);
        assert_eq!(decide(&reopened, 480, 0, at(17, 30)), Some(at(13, 0)));
    }

    #[test]
    fn a_day_off_has_no_contract_time_so_it_falls_back_to_the_missing_stop_moment() {
        // The caller passes 0 contract minutes on a day off (see DaysOff::contract_minutes).
        let events = [start(7, 0)];
        assert_eq!(decide(&events, 0, 0, at(16, 0)), None);
    }
}
