//! Days off (school holidays, public holidays, a closed day) behind the `api::days_off` server
//! functions, and the one rule that turns them into contract minutes: on a day off the contract
//! counts as 0, so no missing start, no negative difference and no early or late stop come from
//! it. Worked minutes stay exact. Admins manage them; creation and deletion are audited with ids
//! and field names only.

use chrono::{DateTime, NaiveDate, Utc};
use domain::single_line_allowed;
use sqlx::PgExecutor;
use store::repo::day_off::{self, DayOff};
use store::repo::role::StaffScope;
use store::repo::{RepoError, audit, settings, site};
use uuid::Uuid;

use super::hours::{HoursError, Result};
use super::staff::{self, StaffEnv};
use crate::api::days_off::DayOffDto;

/// How far back the admin list reaches, in days.
const RECENT_DAYS: u64 = 90;

/// The days off that overlap a period, to decide per person and day.
#[derive(Debug, Default, Clone)]
pub struct DaysOff {
    rows: Vec<DayOff>,
}

impl DaysOff {
    pub fn new(rows: Vec<DayOff>) -> Self {
        Self { rows }
    }

    /// The days off that overlap `[from, to]`.
    pub async fn load<'e>(
        db: impl PgExecutor<'e>,
        from: NaiveDate,
        to: NaiveDate,
    ) -> std::result::Result<Self, RepoError> {
        Ok(Self::new(day_off::between(db, from, to).await?))
    }

    /// The day off that makes `date` one for a person, if any. An organisation-wide entry always
    /// counts. Otherwise the school that decides the day (the one of its first effective event,
    /// the same rule as for the margin) must have one; without such an event the day is only off
    /// when it is off for ALL of the person's own schools, so somebody who works at two schools,
    /// one of them open, still gets the signals. A person without schools only has the
    /// organisation-wide entries.
    pub fn covering(
        &self,
        date: NaiveDate,
        deciding_site: Option<Uuid>,
        person_sites: &[Uuid],
    ) -> Option<&DayOff> {
        let covering: Vec<&DayOff> = self
            .rows
            .iter()
            .filter(|r| r.first_day <= date && date <= r.last_day)
            .collect();
        if let Some(all) = covering.iter().find(|r| r.site_id.is_none()) {
            return Some(all);
        }
        let of_site = |site: Uuid| covering.iter().find(|r| r.site_id == Some(site)).copied();
        match deciding_site {
            Some(site) => of_site(site),
            None => person_sites
                .iter()
                .map(|s| of_site(*s))
                .collect::<Option<Vec<&DayOff>>>()?
                .into_iter()
                .next(),
        }
    }

    /// The contract minutes of a person's day: `scheduled` (what the weekday of the contract says),
    /// or 0 on a day off (see [`DaysOff::covering`]). The one place every signal and every
    /// difference gets its contract minutes from.
    pub fn contract_minutes(
        &self,
        scheduled: u32,
        date: NaiveDate,
        deciding_site: Option<Uuid>,
        person_sites: &[Uuid],
    ) -> u32 {
        if self.covering(date, deciding_site, person_sites).is_some() {
            0
        } else {
            scheduled
        }
    }
}

impl From<DayOff> for DayOffDto {
    fn from(d: DayOff) -> Self {
        Self {
            id: d.id,
            site_id: d.site_id,
            first_day: d.first_day,
            last_day: d.last_day,
            label: d.label,
        }
    }
}

/// A label: trimmed, 2 to 80 characters on one line, with the character rule of free text.
fn validate_label(label: &str) -> Result<String> {
    let label = label.trim();
    let n = label.chars().count();
    if !(day_off::LABEL_MIN_CHARS..=day_off::LABEL_MAX_CHARS).contains(&n)
        || !single_line_allowed(label)
    {
        return Err(HoursError::Invalid("label"));
    }
    Ok(label.to_string())
}

/// The first day is not after the last, and both ends together span at most a year (366 days).
fn validate_span(first_day: NaiveDate, last_day: NaiveDate) -> Result<()> {
    let span = (last_day - first_day).num_days();
    if !(0..day_off::MAX_SPAN_DAYS).contains(&span) {
        return Err(HoursError::Invalid("range"));
    }
    Ok(())
}

/// Recent and upcoming days off, earliest first. Admins only.
pub async fn list(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    now: DateTime<Utc>,
) -> Result<Vec<DayOffDto>> {
    staff::require_admin(scope)?;
    let tz = settings::get_settings(env.pool).await?.timezone;
    let today = now.with_timezone(&tz).date_naive();
    let since = today
        .checked_sub_days(chrono::Days::new(RECENT_DAYS))
        .unwrap_or(today);
    Ok(day_off::list_since(env.pool, since)
        .await?
        .into_iter()
        .map(DayOffDto::from)
        .collect())
}

/// Adds a day off for the whole organisation (`site_id` `None`) or one school. Admins only.
pub async fn create(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Option<Uuid>,
    first_day: NaiveDate,
    last_day: NaiveDate,
    label: &str,
) -> Result<DayOffDto> {
    staff::require_admin(scope)?;
    validate_span(first_day, last_day)?;
    let label = validate_label(label)?;
    let mut tx = env.pool.begin().await?;
    if let Some(id) = site_id
        && site::get_site_for_share(&mut tx, env.keys, id)
            .await?
            .is_none()
    {
        return Err(HoursError::Invalid("site"));
    }
    let made = day_off::create(
        &mut *tx,
        site_id,
        first_day,
        last_day,
        &label,
        scope.person_id,
    )
    .await?;
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "day_off.created",
        "day_off",
        Some(made.id),
        &["site_id", "first_day", "last_day", "label"],
    )
    .await?;
    tx.commit().await?;
    Ok(made.into())
}

/// Removes a day off. Admins only; 404 for an unknown one.
pub async fn delete(env: &StaffEnv<'_>, scope: &StaffScope, id: Uuid) -> Result<()> {
    staff::require_admin(scope)?;
    let mut tx = env.pool.begin().await?;
    if !day_off::delete(&mut *tx, id).await? {
        return Err(HoursError::NotFound);
    }
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "day_off.deleted",
        "day_off",
        Some(id),
        &[],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, d).unwrap()
    }

    fn entry(site_id: Option<Uuid>, first: u32, last: u32) -> DayOff {
        DayOff {
            id: Uuid::new_v4(),
            site_id,
            first_day: day(first),
            last_day: day(last),
            label: "Studiedag".into(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn an_entry_for_the_organisation_covers_every_person_and_site() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let off = DaysOff::new(vec![entry(None, 3, 5)]);
        for date in [day(3), day(4), day(5)] {
            assert_eq!(off.contract_minutes(456, date, Some(a), &[a]), 0);
            assert_eq!(off.contract_minutes(456, date, None, &[a, b]), 0);
            assert_eq!(off.contract_minutes(456, date, None, &[]), 0);
        }
        assert_eq!(off.contract_minutes(456, day(2), Some(a), &[a]), 456);
        assert_eq!(off.contract_minutes(456, day(6), None, &[a]), 456);
    }

    #[test]
    fn an_entry_for_a_school_only_covers_that_school() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let off = DaysOff::new(vec![entry(Some(a), 3, 3)]);
        assert_eq!(off.contract_minutes(456, day(3), Some(a), &[a]), 0);
        assert_eq!(off.contract_minutes(456, day(3), Some(b), &[b]), 456);
        assert_eq!(off.contract_minutes(456, day(3), None, &[a]), 0);
        assert_eq!(off.contract_minutes(456, day(3), None, &[b]), 456);
        // Without schools only the organisation-wide entries count.
        assert_eq!(off.contract_minutes(456, day(3), None, &[]), 456);
    }

    #[test]
    fn the_school_of_the_first_event_decides_and_otherwise_every_own_school_must_be_off() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let off = DaysOff::new(vec![entry(Some(a), 3, 3)]);
        // Works at two schools, one of them open: still a contract day without events ...
        assert_eq!(off.contract_minutes(456, day(3), None, &[a, b]), 456);
        // ... but the school of the first event decides once there is one.
        assert_eq!(off.contract_minutes(456, day(3), Some(a), &[a, b]), 0);
        assert_eq!(off.contract_minutes(456, day(3), Some(b), &[a, b]), 456);
        // Both schools off: off.
        let both = DaysOff::new(vec![entry(Some(a), 3, 3), entry(Some(b), 2, 4)]);
        assert_eq!(both.contract_minutes(456, day(3), None, &[a, b]), 0);
    }

    #[test]
    fn labels_are_trimmed_short_and_plain() {
        assert_eq!(validate_label("  Kerstvakantie ").unwrap(), "Kerstvakantie");
        assert!(validate_label("ab").is_ok());
        assert!(validate_label(&"x".repeat(80)).is_ok());
        for bad in ["", " a ", "a\nb", "abc\u{200B}", "abc\u{202E}def"] {
            assert_eq!(
                validate_label(bad).unwrap_err(),
                HoursError::Invalid("label"),
                "{bad:?}"
            );
        }
        assert!(validate_label(&"x".repeat(81)).is_err());
    }

    #[test]
    fn a_range_is_forward_and_at_most_a_year() {
        assert!(validate_span(day(3), day(3)).is_ok());
        assert!(validate_span(day(4), day(3)).is_err());
        let first = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let last = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        assert!(validate_span(first, last).is_ok());
        assert!(validate_span(first, NaiveDate::from_ymd_opt(2027, 1, 2).unwrap()).is_err());
    }
}
