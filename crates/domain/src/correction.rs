//! Corrections on a day's events: the effective events after replacements, additions and voids,
//! and the deviation from the contract. Raw events are never changed; corrections are layered on
//! top, and the latest correction per target wins.

use std::collections::HashMap;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::day::{BreakRule, Event, EventKind, summarize_day};

/// A correction row. `target` is the id of the raw event or of an earlier addition it replaces or
/// voids; `None` adds a missing event (the addition's own `id` then identifies it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Correction {
    pub id: Uuid,
    pub target: Option<Uuid>,
    pub kind: EventKind,
    pub at: DateTime<Utc>,
    pub voids: bool,
    pub created_at: DateTime<Utc>,
}

/// An event after corrections. `key` is the raw event id, or the id of the addition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveEvent {
    pub key: Uuid,
    pub event: Event,
    /// Replaced or added by a correction.
    pub corrected: bool,
}

/// Applies `corrections` to the raw `events` (`(id, event)` pairs) and returns the effective
/// events sorted by time (a start before a stop at the same instant). Per target the latest
/// correction wins (`created_at`, then position in the slice): a replacement sets time and kind,
/// a void removes the event, and a later replacement brings a voided event back. Additions are
/// events of their own and can be replaced or voided the same way. Corrections whose target is
/// unknown are ignored.
pub fn apply_corrections(
    events: &[(Uuid, Event)],
    corrections: &[Correction],
) -> Vec<EffectiveEvent> {
    let additions = corrections.iter().filter(|c| c.target.is_none()).map(|c| {
        (
            c.id,
            Event {
                kind: c.kind,
                at: c.at,
            },
            true,
        )
    });
    let base = events
        .iter()
        .map(|(id, e)| (*id, *e, false))
        .chain(additions);

    let mut effective: Vec<EffectiveEvent> = base
        .filter_map(|(key, event, added)| {
            let latest = corrections
                .iter()
                .enumerate()
                .filter(|(_, c)| c.target == Some(key))
                .max_by_key(|(i, c)| (c.created_at, *i))
                .map(|(_, c)| c);
            match latest {
                None => Some(EffectiveEvent {
                    key,
                    event,
                    corrected: added,
                }),
                Some(c) if c.voids => None,
                Some(c) => Some(EffectiveEvent {
                    key,
                    event: Event {
                        kind: c.kind,
                        at: c.at,
                    },
                    corrected: true,
                }),
            }
        })
        .collect();
    effective.sort_by_key(|e| (e.event.at, e.event.kind == EventKind::Stop, e.key));
    effective
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CorrectionHistory {
    /// Per replacement: the time its target had just before it (as recorded, set by an earlier
    /// replacement, or added with). Additions, voids and unknown targets are left out.
    pub previous_at: HashMap<Uuid, DateTime<Utc>>,
    /// Per recorded event that a replacement targeted: the time it was recorded with.
    pub original_at: HashMap<Uuid, DateTime<Utc>>,
}

/// Says what `corrections` replaced, for the history of a day and next to its effective times.
/// Walks the corrections in the order [`apply_corrections`] lets them win (`created_at`, then
/// position): per replacement the time its target had just before, and per recorded event its
/// recorded time once a replacement targets it. Corrections of an unknown target are ignored,
/// as in [`apply_corrections`].
pub fn correction_history(
    events: &[(Uuid, Event)],
    corrections: &[Correction],
) -> CorrectionHistory {
    let mut ordered: Vec<&Correction> = corrections.iter().collect();
    ordered.sort_by_key(|c| c.created_at);
    let recorded: HashMap<Uuid, DateTime<Utc>> = events.iter().map(|(id, e)| (*id, e.at)).collect();
    let mut current = recorded.clone();
    let mut history = CorrectionHistory::default();
    for c in ordered {
        match c.target {
            None => {
                current.insert(c.id, c.at);
            }
            Some(target) => {
                let Some(before) = current.get(&target).copied() else {
                    continue;
                };
                // A void keeps the time: brought back by a later replacement, the event shows
                // the time it was voided with.
                if c.voids {
                    continue;
                }
                history.previous_at.insert(c.id, before);
                if let Some(at) = recorded.get(&target) {
                    history.original_at.insert(target, *at);
                }
                current.insert(target, c.at);
            }
        }
    }
    history
}

/// Worked minus contract minutes: positive is overtime, negative is under contract.
pub fn deviation_minutes(worked: u32, contract: u32) -> i32 {
    let diff = i64::from(worked) - i64::from(contract);
    i32::try_from(diff).unwrap_or(if diff < 0 { i32::MIN } else { i32::MAX })
}

/// The difference of one day within the organisation's tolerance: a day with contract time whose
/// deviation is at most `margin_minutes` away from the contract counts as on time (0); a larger
/// deviation counts in full, not reduced by the margin. A day without contract time is unaffected.
/// Only the difference is margined: worked minutes and registered times never change.
pub fn margined_deviation(worked: u32, contract: u32, margin_minutes: u32) -> i32 {
    let diff = deviation_minutes(worked, contract);
    if contract > 0 && diff.unsigned_abs() <= margin_minutes {
        0
    } else {
        diff
    }
}

/// A stop that lies outside the margin around the day's contract time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopDeviation {
    /// The day was stopped this many minutes short of the contract.
    Early(u32),
    /// The day was stopped this many minutes over the contract.
    Late(u32),
}

impl StopDeviation {
    /// The deviation of a day difference (already margined); `None` for zero.
    pub fn from_difference(difference: i32) -> Option<Self> {
        match difference {
            0 => None,
            d if d < 0 => Some(Self::Early(d.unsigned_abs())),
            d => Some(Self::Late(d.unsigned_abs())),
        }
    }

    pub fn minutes(self) -> u32 {
        match self {
            Self::Early(m) | Self::Late(m) => m,
        }
    }
}

/// Whether the last of `events` (a day's effective events) is a stop that leaves the day outside
/// the margin around `contract_minutes`: worked time so far, breaks deducted by `rule`, against
/// the contract. `None` without contract time, when the day is still open, and when the
/// difference is within the margin (exactly at the margin is within).
pub fn stop_deviation(
    events: &[Event],
    rule: &BreakRule,
    contract_minutes: u32,
    margin_minutes: u32,
) -> Option<StopDeviation> {
    if contract_minutes == 0 {
        return None;
    }
    let last = events
        .iter()
        .max_by_key(|e| (e.at, e.kind == EventKind::Stop))?;
    if last.kind != EventKind::Stop {
        return None;
    }
    let summary = summarize_day(events, rule, last.at, false);
    if summary.open {
        return None;
    }
    StopDeviation::from_difference(margined_deviation(
        summary.net_minutes,
        contract_minutes,
        margin_minutes,
    ))
}

/// Contract minutes of `date`; `schedule` is Monday first.
pub fn contract_minutes_on(schedule: &[u32; 7], date: NaiveDate) -> u32 {
    schedule[date.weekday().num_days_from_monday() as usize]
}

/// The person's own break minutes of `date`, if given; `breaks` is Monday first.
pub fn personal_break_on(breaks: &[Option<u32>; 7], date: NaiveDate) -> Option<u32> {
    breaks[date.weekday().num_days_from_monday() as usize]
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn t(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 2, h, m, 0).unwrap()
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn raw(n: u128, kind: EventKind, h: u32, m: u32) -> (Uuid, Event) {
        (id(n), Event { kind, at: t(h, m) })
    }

    fn corr(
        n: u128,
        target: Option<u128>,
        kind: EventKind,
        at: DateTime<Utc>,
        voids: bool,
        created_min: u32,
    ) -> Correction {
        Correction {
            id: id(n),
            target: target.map(id),
            kind,
            at,
            voids,
            created_at: Utc.with_ymd_and_hms(2026, 3, 5, 9, created_min, 0).unwrap(),
        }
    }

    fn times(e: &[EffectiveEvent]) -> Vec<(EventKind, DateTime<Utc>)> {
        e.iter().map(|x| (x.event.kind, x.event.at)).collect()
    }

    #[test]
    fn without_corrections_events_pass_through_sorted() {
        let ev = [
            raw(2, EventKind::Stop, 17, 0),
            raw(1, EventKind::Start, 8, 0),
        ];
        let out = apply_corrections(&ev, &[]);
        assert_eq!(
            times(&out),
            vec![(EventKind::Start, t(8, 0)), (EventKind::Stop, t(17, 0))]
        );
        assert!(out.iter().all(|e| !e.corrected));
        assert_eq!((out[0].key, out[1].key), (id(1), id(2)));
    }

    #[test]
    fn replacement_changes_the_time_and_is_marked() {
        let ev = [
            raw(1, EventKind::Start, 8, 0),
            raw(2, EventKind::Stop, 17, 0),
        ];
        let c = [corr(10, Some(2), EventKind::Stop, t(16, 30), false, 0)];
        let out = apply_corrections(&ev, &c);
        assert_eq!(
            times(&out),
            vec![(EventKind::Start, t(8, 0)), (EventKind::Stop, t(16, 30))]
        );
        assert!(!out[0].corrected && out[1].corrected);
    }

    #[test]
    fn replacement_can_reorder_events() {
        let ev = [
            raw(1, EventKind::Start, 8, 0),
            raw(2, EventKind::Stop, 17, 0),
        ];
        let c = [corr(10, Some(1), EventKind::Start, t(18, 0), false, 0)];
        let out = apply_corrections(&ev, &c);
        assert_eq!(out[0].key, id(2));
        assert_eq!(out[1].key, id(1));
    }

    #[test]
    fn latest_correction_wins_by_created_at_not_by_position() {
        let ev = [raw(1, EventKind::Start, 8, 0)];
        let c = [
            corr(11, Some(1), EventKind::Start, t(9, 0), false, 5),
            corr(10, Some(1), EventKind::Start, t(7, 0), false, 1),
        ];
        assert_eq!(apply_corrections(&ev, &c)[0].event.at, t(9, 0));
    }

    #[test]
    fn equal_created_at_falls_back_to_position() {
        let ev = [raw(1, EventKind::Start, 8, 0)];
        let c = [
            corr(10, Some(1), EventKind::Start, t(7, 0), false, 1),
            corr(11, Some(1), EventKind::Start, t(9, 0), false, 1),
        ];
        assert_eq!(apply_corrections(&ev, &c)[0].event.at, t(9, 0));
    }

    #[test]
    fn void_removes_the_event() {
        let ev = [
            raw(1, EventKind::Start, 8, 0),
            raw(2, EventKind::Start, 8, 5),
            raw(3, EventKind::Stop, 12, 0),
        ];
        let c = [corr(10, Some(2), EventKind::Start, t(8, 5), true, 0)];
        let out = apply_corrections(&ev, &c);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|e| e.key != id(2)));
    }

    #[test]
    fn later_replacement_restores_a_voided_event() {
        let ev = [raw(1, EventKind::Start, 8, 0)];
        let c = [
            corr(10, Some(1), EventKind::Start, t(8, 0), true, 1),
            corr(11, Some(1), EventKind::Start, t(8, 15), false, 2),
        ];
        let out = apply_corrections(&ev, &c);
        assert_eq!(times(&out), vec![(EventKind::Start, t(8, 15))]);
    }

    #[test]
    fn later_void_beats_earlier_replacement() {
        let ev = [raw(1, EventKind::Start, 8, 0)];
        let c = [
            corr(10, Some(1), EventKind::Start, t(8, 15), false, 1),
            corr(11, Some(1), EventKind::Start, t(8, 15), true, 2),
        ];
        assert!(apply_corrections(&ev, &c).is_empty());
    }

    #[test]
    fn addition_inserts_a_missing_event() {
        let ev = [raw(1, EventKind::Start, 8, 0)];
        let c = [corr(10, None, EventKind::Stop, t(16, 0), false, 0)];
        let out = apply_corrections(&ev, &c);
        assert_eq!(
            times(&out),
            vec![(EventKind::Start, t(8, 0)), (EventKind::Stop, t(16, 0))]
        );
        assert_eq!(out[1].key, id(10));
        assert!(out[1].corrected);
    }

    #[test]
    fn addition_can_be_replaced_and_voided() {
        let c = [
            corr(10, None, EventKind::Start, t(8, 0), false, 0),
            corr(11, Some(10), EventKind::Start, t(8, 30), false, 1),
        ];
        assert_eq!(
            times(&apply_corrections(&[], &c)),
            vec![(EventKind::Start, t(8, 30))]
        );
        let c = [
            corr(10, None, EventKind::Start, t(8, 0), false, 0),
            corr(11, Some(10), EventKind::Start, t(8, 0), true, 1),
        ];
        assert!(apply_corrections(&[], &c).is_empty());
    }

    #[test]
    fn corrections_for_unknown_targets_are_ignored() {
        let ev = [raw(1, EventKind::Start, 8, 0)];
        let c = [corr(10, Some(99), EventKind::Start, t(9, 0), false, 0)];
        let out = apply_corrections(&ev, &c);
        assert_eq!(times(&out), vec![(EventKind::Start, t(8, 0))]);
        assert!(!out[0].corrected);
    }

    #[test]
    fn start_sorts_before_stop_at_the_same_instant() {
        let ev = [
            raw(2, EventKind::Stop, 9, 0),
            raw(1, EventKind::Start, 9, 0),
        ];
        let out = apply_corrections(&ev, &[]);
        assert_eq!(out[0].event.kind, EventKind::Start);
    }

    // --- what each correction replaced ---

    fn history(events: &[(Uuid, Event)], c: &[Correction]) -> CorrectionHistory {
        correction_history(events, c)
    }

    fn previous(h: &CorrectionHistory, n: u128) -> Option<DateTime<Utc>> {
        h.previous_at.get(&id(n)).copied()
    }

    fn original(h: &CorrectionHistory, n: u128) -> Option<DateTime<Utc>> {
        h.original_at.get(&id(n)).copied()
    }

    #[test]
    fn history_single_replacement_shows_the_recorded_time() {
        let ev = [raw(1, EventKind::Start, 8, 12)];
        let c = [corr(10, Some(1), EventKind::Start, t(8, 0), false, 0)];
        let h = history(&ev, &c);
        assert_eq!(previous(&h, 10), Some(t(8, 12)));
        assert_eq!(original(&h, 1), Some(t(8, 12)));
    }

    #[test]
    fn history_second_replacement_shows_the_time_of_the_first() {
        let ev = [raw(1, EventKind::Start, 8, 12)];
        let c = [
            corr(10, Some(1), EventKind::Start, t(8, 20), false, 0),
            corr(11, Some(1), EventKind::Start, t(8, 0), false, 1),
        ];
        let h = history(&ev, &c);
        assert_eq!(previous(&h, 10), Some(t(8, 12)));
        assert_eq!(previous(&h, 11), Some(t(8, 20)));
        // The recorded time stays the original, whatever came in between.
        assert_eq!(original(&h, 1), Some(t(8, 12)));
        assert_eq!(apply_corrections(&ev, &c)[0].event.at, t(8, 0));
    }

    #[test]
    fn history_follows_created_at_not_slice_order() {
        let ev = [raw(1, EventKind::Start, 8, 12)];
        let c = [
            corr(11, Some(1), EventKind::Start, t(8, 0), false, 5),
            corr(10, Some(1), EventKind::Start, t(8, 20), false, 1),
        ];
        let h = history(&ev, &c);
        assert_eq!(previous(&h, 10), Some(t(8, 12)));
        assert_eq!(previous(&h, 11), Some(t(8, 20)));
    }

    #[test]
    fn history_agrees_with_apply_corrections_on_equal_created_at() {
        let ev = [raw(1, EventKind::Start, 8, 12)];
        // Equal `created_at`: the last position wins, so 11 replaced what 10 set.
        let c = [
            corr(10, Some(1), EventKind::Start, t(7, 0), false, 1),
            corr(11, Some(1), EventKind::Start, t(9, 0), false, 1),
        ];
        assert_eq!(apply_corrections(&ev, &c)[0].event.at, t(9, 0));
        let h = history(&ev, &c);
        assert_eq!(previous(&h, 10), Some(t(8, 12)));
        assert_eq!(previous(&h, 11), Some(t(7, 0)));

        // The other way round 10 wins and replaced what 11 set: same walk, other winner.
        let c = [
            corr(11, Some(1), EventKind::Start, t(9, 0), false, 1),
            corr(10, Some(1), EventKind::Start, t(7, 0), false, 1),
        ];
        assert_eq!(apply_corrections(&ev, &c)[0].event.at, t(7, 0));
        let h = history(&ev, &c);
        assert_eq!(previous(&h, 11), Some(t(8, 12)));
        assert_eq!(previous(&h, 10), Some(t(9, 0)));
    }

    #[test]
    fn history_replacement_of_an_addition_shows_the_time_of_the_addition() {
        let c = [
            corr(10, None, EventKind::Stop, t(16, 0), false, 0),
            corr(11, Some(10), EventKind::Stop, t(16, 30), false, 1),
        ];
        let h = history(&[], &c);
        assert_eq!(previous(&h, 10), None, "an addition replaces nothing");
        assert_eq!(previous(&h, 11), Some(t(16, 0)));
        // An addition has no recorded time to show.
        assert_eq!(original(&h, 10), None);
    }

    #[test]
    fn history_void_and_add_replace_nothing() {
        let ev = [raw(1, EventKind::Start, 8, 12)];
        let c = [
            corr(10, Some(1), EventKind::Start, t(8, 12), true, 0),
            corr(11, None, EventKind::Stop, t(16, 0), false, 1),
        ];
        let h = history(&ev, &c);
        assert_eq!(previous(&h, 10), None);
        assert_eq!(previous(&h, 11), None);
        assert_eq!(original(&h, 1), None);
    }

    #[test]
    fn history_replacement_after_a_void_shows_the_voided_time() {
        let ev = [raw(1, EventKind::Start, 8, 12)];
        let c = [
            corr(10, Some(1), EventKind::Start, t(8, 20), false, 0),
            corr(11, Some(1), EventKind::Start, t(8, 20), true, 1),
            corr(12, Some(1), EventKind::Start, t(8, 0), false, 2),
        ];
        let h = history(&ev, &c);
        assert_eq!(previous(&h, 10), Some(t(8, 12)));
        assert_eq!(previous(&h, 11), None);
        assert_eq!(previous(&h, 12), Some(t(8, 20)));
        assert_eq!(original(&h, 1), Some(t(8, 12)));
    }

    #[test]
    fn history_ignores_corrections_of_an_unknown_target() {
        let ev = [raw(1, EventKind::Start, 8, 12)];
        let c = [corr(10, Some(99), EventKind::Start, t(8, 0), false, 0)];
        let h = history(&ev, &c);
        assert_eq!(previous(&h, 10), None);
        assert_eq!(original(&h, 1), None);
        assert!(h.original_at.is_empty());
    }

    #[test]
    fn history_leaves_untouched_events_out() {
        let ev = [
            raw(1, EventKind::Start, 8, 12),
            raw(2, EventKind::Stop, 17, 0),
        ];
        let h = history(&ev, &[]);
        assert_eq!(h, CorrectionHistory::default());
    }

    #[test]
    fn effective_events_feed_the_day_summary() {
        use crate::day::{BreakRule, summarize_day};
        let rule = BreakRule {
            minutes: 30,
            applies_after_minutes: 360,
        };
        // A forgotten stop is added: 8:00 to 16:30 is 510 minutes, minus the 30 minute break.
        let ev = [raw(1, EventKind::Start, 8, 0)];
        let c = [corr(10, None, EventKind::Stop, t(16, 30), false, 0)];
        let events: Vec<Event> = apply_corrections(&ev, &c).iter().map(|e| e.event).collect();
        let s = summarize_day(&events, &rule, t(20, 0), true);
        assert_eq!((s.gross_minutes, s.net_minutes), (510, 480));
        assert!(s.anomalies.is_empty());
    }

    #[test]
    fn the_margin_zeroes_a_small_difference_and_never_reduces_a_large_one() {
        // Margin 0 changes nothing.
        assert_eq!(margined_deviation(479, 480, 0), -1);
        assert_eq!(margined_deviation(480, 480, 0), 0);
        // Within the margin, either side, and exactly at it.
        assert_eq!(margined_deviation(479, 480, 5), 0);
        assert_eq!(margined_deviation(485, 480, 5), 0);
        assert_eq!(margined_deviation(475, 480, 5), 0);
        // One over the margin: the full difference.
        assert_eq!(margined_deviation(474, 480, 5), -6);
        assert_eq!(margined_deviation(486, 480, 5), 6);
        // No contract: unaffected.
        assert_eq!(margined_deviation(3, 0, 5), 3);
        assert_eq!(margined_deviation(0, 0, 5), 0);
    }

    #[test]
    fn deviation_is_signed() {
        assert_eq!(deviation_minutes(480, 456), 24);
        assert_eq!(deviation_minutes(400, 456), -56);
        assert_eq!(deviation_minutes(0, 0), 0);
        assert_eq!(deviation_minutes(0, 456), -456);
        assert_eq!(deviation_minutes(u32::MAX, 0), i32::MAX);
    }

    #[test]
    fn contract_follows_the_weekday_monday_first() {
        let schedule = [456, 456, 228, 456, 456, 0, 0];
        let monday = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
        assert_eq!(contract_minutes_on(&schedule, monday), 456);
        assert_eq!(
            contract_minutes_on(&schedule, monday.succ_opt().unwrap().succ_opt().unwrap()),
            228
        );
        let sunday = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        assert_eq!(contract_minutes_on(&schedule, sunday), 0);
    }

    #[test]
    fn personal_break_follows_the_weekday_monday_first() {
        let breaks = [Some(15), None, Some(0), None, None, None, Some(30)];
        let monday = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
        assert_eq!(personal_break_on(&breaks, monday), Some(15));
        assert_eq!(personal_break_on(&breaks, monday.succ_opt().unwrap()), None);
        assert_eq!(
            personal_break_on(&breaks, monday.succ_opt().unwrap().succ_opt().unwrap()),
            Some(0)
        );
        let sunday = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        assert_eq!(personal_break_on(&breaks, sunday), Some(30));
    }

    fn day_events(start_h: u32, start_m: u32, stop_h: u32, stop_m: u32) -> Vec<Event> {
        vec![
            Event {
                kind: EventKind::Start,
                at: t(start_h, start_m),
            },
            Event {
                kind: EventKind::Stop,
                at: t(stop_h, stop_m),
            },
        ]
    }

    const NO_BREAK: BreakRule = BreakRule {
        minutes: 0,
        applies_after_minutes: 0,
    };

    #[test]
    fn a_stop_outside_the_margin_is_early_or_late() {
        // 8 hours contract, worked 7 h 35 and 8 h 40.
        assert_eq!(
            stop_deviation(&day_events(8, 0, 15, 35), &NO_BREAK, 480, 5),
            Some(StopDeviation::Early(25))
        );
        assert_eq!(
            stop_deviation(&day_events(8, 0, 16, 40), &NO_BREAK, 480, 5),
            Some(StopDeviation::Late(40))
        );
    }

    #[test]
    fn exactly_at_the_margin_is_no_signal_and_one_over_is() {
        assert_eq!(
            stop_deviation(&day_events(8, 0, 15, 55), &NO_BREAK, 480, 5),
            None
        );
        assert_eq!(
            stop_deviation(&day_events(8, 0, 16, 5), &NO_BREAK, 480, 5),
            None
        );
        assert_eq!(
            stop_deviation(&day_events(8, 0, 15, 54), &NO_BREAK, 480, 5),
            Some(StopDeviation::Early(6))
        );
        assert_eq!(
            stop_deviation(&day_events(8, 0, 16, 6), &NO_BREAK, 480, 5),
            Some(StopDeviation::Late(6))
        );
        // Without a margin any minute counts.
        assert_eq!(
            stop_deviation(&day_events(8, 0, 15, 59), &NO_BREAK, 480, 0),
            Some(StopDeviation::Early(1))
        );
    }

    #[test]
    fn no_contract_or_an_open_day_gives_no_signal() {
        assert_eq!(
            stop_deviation(&day_events(8, 0, 12, 0), &NO_BREAK, 0, 0),
            None
        );
        let open = [Event {
            kind: EventKind::Start,
            at: t(8, 0),
        }];
        assert_eq!(stop_deviation(&open, &NO_BREAK, 480, 0), None);
        assert_eq!(stop_deviation(&[], &NO_BREAK, 480, 0), None);
    }

    #[test]
    fn breaks_are_deducted_before_comparing() {
        let rule = BreakRule {
            minutes: 30,
            applies_after_minutes: 360,
        };
        // 08:00-16:30 is 8 h 30 gross, 8 h net: on contract.
        assert_eq!(
            stop_deviation(&day_events(8, 0, 16, 30), &rule, 480, 0),
            None
        );
        assert_eq!(
            stop_deviation(&day_events(8, 0, 16, 0), &rule, 480, 0),
            Some(StopDeviation::Early(30))
        );
    }

    #[test]
    fn a_deviation_knows_its_minutes() {
        assert_eq!(StopDeviation::from_difference(0), None);
        assert_eq!(
            StopDeviation::from_difference(-7).map(StopDeviation::minutes),
            Some(7)
        );
        assert_eq!(
            StopDeviation::from_difference(9),
            Some(StopDeviation::Late(9))
        );
    }
}
