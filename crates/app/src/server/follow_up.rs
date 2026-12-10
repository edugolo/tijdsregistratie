//! The periodic follow-up behind `api::follow_up`: over the last closed period (or one before it)
//! who has too many and who too few hours. The totals are those of the hours overview (day
//! totals, days off and the margin per day are decided there); this module only picks the period
//! and sorts the people whose difference is not within the margin.
//!
//! Which frequency applies: with a school selected, that school's own, else the organisation's;
//! without a school the organisation's applies to everyone in scope, a school's own frequency only
//! shows in the view of that school.

use chrono::{DateTime, NaiveDate, Utc};
use domain::{FollowUpPeriod, previous_period};
use store::repo::role::StaffScope;
use store::repo::{settings, site};
use uuid::Uuid;

use super::hours::{self, HoursError, Result, check_site, local_date};
use super::staff::StaffEnv;
use crate::api::follow_up::{FollowUpDto, FollowUpRowDto, MAX_PERIODS_BACK};
use crate::api::hours::PersonHoursDto;

/// First and last day of the closed period `back` periods before the last closed one, as seen on
/// `today`.
fn closed_period(period: FollowUpPeriod, today: NaiveDate, back: u32) -> (NaiveDate, NaiveDate) {
    let mut range = previous_period(period, today);
    for _ in 0..back {
        range = previous_period(period, range.0);
    }
    range
}

/// The period that closed yesterday, when `today` is the first day of a new period.
pub(super) fn closed_on_eve(
    period: FollowUpPeriod,
    today: NaiveDate,
) -> Option<(NaiveDate, NaiveDate)> {
    let (from, to) = previous_period(period, today);
    (to.succ_opt() == Some(today)).then_some((from, to))
}

/// The people with a contract whose difference is not 0, split in too many and too few hours,
/// each the largest difference first (then by name).
fn split(people: Vec<PersonHoursDto>) -> (Vec<FollowUpRowDto>, Vec<FollowUpRowDto>) {
    let mut rows: Vec<FollowUpRowDto> = people
        .into_iter()
        .filter(|p| p.has_contract && p.deviation_minutes != 0)
        .map(|p| FollowUpRowDto {
            person_id: p.person_id,
            name: p.name,
            worked_minutes: p.worked_minutes,
            contract_minutes: p.contract_minutes,
            deviation_minutes: p.deviation_minutes,
        })
        .collect();
    rows.sort_by(|a, b| {
        b.deviation_minutes
            .unsigned_abs()
            .cmp(&a.deviation_minutes.unsigned_abs())
            .then_with(|| a.name.cmp(&b.name))
    });
    rows.into_iter().partition(|r| r.deviation_minutes > 0)
}

/// The follow-up of the closed period `back` periods before the last one. A manager sees the
/// people of their own sites with all their days and, without a school filter, the people of
/// their steering groups with only the days that belong to those groups; another school is
/// forbidden. Days reached through a single day only never count.
pub async fn follow_up(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Option<Uuid>,
    back: u32,
    now: DateTime<Utc>,
) -> Result<FollowUpDto> {
    if back > MAX_PERIODS_BACK {
        return Err(HoursError::Invalid("back"));
    }
    let org = settings::get_settings(env.pool).await?;
    let own = match site_id {
        Some(id) => {
            check_site(scope, id)?;
            site::get_site(env.pool, env.keys, id)
                .await?
                .ok_or(HoursError::NotFound)?
                .follow_up_period
        }
        None => None,
    };
    let period = own.unwrap_or(org.follow_up_period);
    let (from, to) = closed_period(period, local_date(org.timezone, now), back);
    let overview = hours::hours_of_people(env, scope, from, to, site_id, now).await?;
    let (over, under) = split(overview.people);
    Ok(FollowUpDto {
        period,
        back,
        from,
        to,
        over,
        under,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn person(n: u128, name: &str, has_contract: bool, deviation: i32) -> PersonHoursDto {
        PersonHoursDto {
            person_id: Uuid::from_u128(n),
            name: name.to_string(),
            has_contract,
            days: Vec::new(),
            worked_minutes: 0,
            contract_minutes: 0,
            deviation_minutes: deviation,
        }
    }

    #[test]
    fn the_closed_period_is_the_one_before_today_and_goes_back_per_period() {
        // Tuesday 10 March 2026.
        let today = d(2026, 3, 10);
        assert_eq!(
            closed_period(FollowUpPeriod::Week, today, 0),
            (d(2026, 3, 2), d(2026, 3, 8))
        );
        assert_eq!(
            closed_period(FollowUpPeriod::Week, today, 2),
            (d(2026, 2, 16), d(2026, 2, 22))
        );
        assert_eq!(
            closed_period(FollowUpPeriod::Month, today, 0),
            (d(2026, 2, 1), d(2026, 2, 28))
        );
        assert_eq!(
            closed_period(FollowUpPeriod::Month, today, 2),
            (d(2025, 12, 1), d(2025, 12, 31))
        );
        // On the first day of a period the previous one has just closed.
        assert_eq!(
            closed_period(FollowUpPeriod::Week, d(2026, 3, 9), 0),
            (d(2026, 3, 2), d(2026, 3, 8))
        );
    }

    #[test]
    fn a_period_has_closed_on_the_eve_only_on_the_first_day_of_the_next() {
        // Monday 9 March 2026 starts a week; 1 March starts a month.
        assert_eq!(
            closed_on_eve(FollowUpPeriod::Week, d(2026, 3, 9)),
            Some((d(2026, 3, 2), d(2026, 3, 8)))
        );
        assert_eq!(closed_on_eve(FollowUpPeriod::Week, d(2026, 3, 10)), None);
        assert_eq!(
            closed_on_eve(FollowUpPeriod::Month, d(2026, 3, 1)),
            Some((d(2026, 2, 1), d(2026, 2, 28)))
        );
        assert_eq!(closed_on_eve(FollowUpPeriod::Month, d(2026, 3, 9)), None);
    }

    #[test]
    fn the_rows_split_by_sign_and_sort_by_the_largest_difference() {
        let (over, under) = split(vec![
            person(1, "Bea", true, 10),
            person(2, "Ann", true, 10),
            person(3, "Cor", true, 90),
            person(4, "Dan", true, -30),
            person(5, "Eli", true, -120),
            person(6, "Fay", true, 0),
            person(7, "Gus", false, 500),
        ]);
        let names =
            |rows: &[FollowUpRowDto]| rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>();
        // Equal differences go by name; nobody within the margin or without a contract is listed.
        assert_eq!(names(&over), ["Cor", "Ann", "Bea"]);
        assert_eq!(names(&under), ["Eli", "Dan"]);
    }
}
