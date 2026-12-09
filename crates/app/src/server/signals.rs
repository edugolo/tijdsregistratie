//! The signal settings of the organisation (A0 "Signalen"), the overrides a school may set, and
//! the settings that apply to one person's day.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use domain::{
    BreakRule, EffectiveEvent, Event, MAX_DIFFERENCE_MARGIN_MINUTES, SignalOverrides,
    SignalSettings, StopDeviation, most_lenient, parse_hhmm, settings_at, stop_deviation,
};
use store::repo::audit;
use store::repo::role::StaffScope;
use store::repo::settings;
use store::repo::site::Site;
use store::repo::time_event::EventRow;
use uuid::Uuid;

use super::days_off::DaysOff;
use super::staff::{Result, StaffEnv, StaffError, begin, commit, require_admin};
use crate::api::setup::SignalSettingsInput;
use crate::api::staff::SiteFormDto;

/// Checks the input the same way the form does: `HH:MM` or `None`, 1 to 1440 minutes, a difference
/// margin of 0 to 60 minutes.
pub fn validate(input: &SignalSettingsInput) -> Result<SignalSettings> {
    let missing_start_after = input
        .missing_start_after
        .as_deref()
        .map(|t| parse_hhmm(t).ok_or(StaffError::Invalid("missing_start_after")))
        .transpose()?;
    if !(1..=1440).contains(&input.missing_stop_after_minutes) {
        return Err(StaffError::Invalid("missing_stop_after_minutes"));
    }
    if input.difference_margin_minutes > MAX_DIFFERENCE_MARGIN_MINUTES {
        return Err(StaffError::Invalid("difference_margin_minutes"));
    }
    Ok(SignalSettings {
        missing_start_after,
        missing_stop_after_minutes: input.missing_stop_after_minutes,
        difference_margin_minutes: input.difference_margin_minutes,
    })
}

/// The signal overrides of a school form: off, or a `HH:MM` start time of its own (never both);
/// the stop time, when set, is 1 to 1440 minutes. `None` means "as the organisation".
pub fn validate_school(form: &SiteFormDto) -> Result<SignalOverrides> {
    let missing_start_after = form
        .missing_start_after
        .as_deref()
        .map(|t| parse_hhmm(t).ok_or(StaffError::Invalid("missing_start_after")))
        .transpose()?;
    if form.missing_start_off && missing_start_after.is_some() {
        return Err(StaffError::Invalid("missing_start_after"));
    }
    let missing_stop_after_minutes = form.missing_stop_after_minutes;
    if missing_stop_after_minutes.is_some_and(|m| !(1..=1440).contains(&m)) {
        return Err(StaffError::Invalid("missing_stop_after_minutes"));
    }
    if form
        .difference_margin_minutes
        .is_some_and(|m| m > MAX_DIFFERENCE_MARGIN_MINUTES)
    {
        return Err(StaffError::Invalid("difference_margin_minutes"));
    }
    Ok(SignalOverrides {
        missing_start_off: form.missing_start_off,
        missing_start_after,
        missing_stop_after_minutes,
        difference_margin_minutes: form.difference_margin_minutes,
    })
}

/// The signal settings, admin only.
pub async fn settings(env: &StaffEnv<'_>, scope: &StaffScope) -> Result<SignalSettingsInput> {
    require_admin(scope)?;
    let current = settings::get_settings(env.pool).await?;
    let s = current.signals;
    Ok(SignalSettingsInput {
        missing_start_after: s.missing_start_after.map(|t| t.format("%H:%M").to_string()),
        missing_stop_after_minutes: s.missing_stop_after_minutes,
        difference_margin_minutes: s.difference_margin_minutes,
        follow_up_period: current.follow_up_period,
    })
}

/// Saves the signal settings and audits which of the fields changed (names only, no values) in one
/// transaction. An unchanged save writes nothing and no audit row. Admin only.
pub async fn save(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    input: SignalSettingsInput,
) -> Result<()> {
    require_admin(scope)?;
    let wanted = validate(&input)?;
    let current = settings::get_settings(env.pool).await?;
    let old = current.signals;
    let mut changed = Vec::new();
    if old.missing_start_after != wanted.missing_start_after {
        changed.push("missing_start_after");
    }
    if old.missing_stop_after_minutes != wanted.missing_stop_after_minutes {
        changed.push("missing_stop_after_minutes");
    }
    if old.difference_margin_minutes != wanted.difference_margin_minutes {
        changed.push("difference_margin_minutes");
    }
    if current.follow_up_period != input.follow_up_period {
        changed.push("follow_up_period");
    }
    if changed.is_empty() {
        return Ok(());
    }
    let mut tx = begin(env).await?;
    settings::update_signals(&mut *tx, &wanted).await?;
    settings::update_follow_up_period(&mut *tx, input.follow_up_period).await?;
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "settings.updated",
        "organisation_settings",
        None,
        &changed,
    )
    .await?;
    commit(tx).await
}

/// The school that decides a person's day: where the day's first effective event was recorded.
/// The one answer behind the signal settings, the margin and the days off of that day.
pub(super) fn day_site(raw: &[EventRow], effective: &[EffectiveEvent]) -> Option<Uuid> {
    effective
        .iter()
        .find_map(|e| raw.iter().find(|r| r.id == e.key)?.site_id)
}

/// The settings that apply to a person's day: those of the school where the day's first recorded
/// effective event happened; without such an event, the most lenient over the person's own employee
/// schools; without schools, the organisation's.
pub(super) fn settings_for(
    raw: &[EventRow],
    effective: &[EffectiveEvent],
    person_sites: &[Uuid],
    overrides: &HashMap<Uuid, SignalOverrides>,
    organisation: &SignalSettings,
) -> SignalSettings {
    match day_site(raw, effective) {
        Some(id) => settings_at(overrides.get(&id).copied(), organisation),
        None => most_lenient(
            &person_sites
                .iter()
                .filter_map(|s| overrides.get(s).copied())
                .collect::<Vec<_>>(),
            organisation,
        ),
    }
}

/// The id of the school whose break rule applies: the school of the day's first recorded event,
/// otherwise the person's first employee school.
fn rule_site_id(events: &[EventRow], person_sites: &[Uuid]) -> Option<Uuid> {
    events
        .iter()
        .min_by_key(|e| e.server_ts)
        .and_then(|e| e.site_id)
        .or_else(|| person_sites.first().copied())
}

/// The school whose break rule applies, see [`rule_site_id`].
pub(super) fn rule_site<'a>(
    events: &[EventRow],
    person_sites: &[Uuid],
    sites: &'a HashMap<Uuid, Site>,
) -> Option<&'a Site> {
    rule_site_id(events, person_sites).and_then(|id| sites.get(&id))
}

/// The break rule that applies to a person's day: that of the school of the day's first recorded
/// event (else the person's first employee school), none without a rule.
pub(super) fn break_rule_of(
    raw: &[EventRow],
    person_sites: &[Uuid],
    rules: &HashMap<Uuid, BreakRule>,
) -> BreakRule {
    rule_site_id(raw, person_sites)
        .and_then(|id| rules.get(&id).copied())
        .unwrap_or(BreakRule {
            minutes: 0,
            applies_after_minutes: 0,
        })
}

/// What the early or late stop of a person's day needs besides the day itself: the break rule and
/// the signal overrides of every school and the organisation's signal settings.
pub(super) struct StopContext<'a> {
    pub rules: &'a HashMap<Uuid, BreakRule>,
    pub overrides: &'a HashMap<Uuid, SignalOverrides>,
    pub organisation: &'a SignalSettings,
    pub days_off: &'a DaysOff,
    /// The person's own break minutes of the day, if given (see [`BreakRule::with_personal`]).
    pub personal_break: Option<u32>,
}

/// The early or late stop of a day, decided on the recorded events `raw` and the effective events
/// as they are (the last of them a stop): the one decision behind the stop screen of the employee
/// and the chips of the staff pages. The break rule and the margin are those of the school that
/// applies to the day, as in the hours overview. `scheduled_minutes` is what the contract says for
/// `date`; on a day off it counts as 0, so nothing is early or late.
pub(super) fn stop_deviation_of(
    raw: &[EventRow],
    effective: &[EffectiveEvent],
    person_sites: &[Uuid],
    context: &StopContext<'_>,
    date: NaiveDate,
    scheduled_minutes: u32,
) -> Option<StopDeviation> {
    let contract_minutes = context.days_off.contract_minutes(
        scheduled_minutes,
        date,
        day_site(raw, effective),
        person_sites,
    );
    let margin = settings_for(
        raw,
        effective,
        person_sites,
        context.overrides,
        context.organisation,
    )
    .difference_margin_minutes;
    let rule =
        break_rule_of(raw, person_sites, context.rules).with_personal(context.personal_break);
    let plain: Vec<Event> = effective.iter().map(|e| e.event).collect();
    stop_deviation(&plain, &rule, contract_minutes, margin)
}

/// `HH:MM` in `tz` (the label of a start that is still open today).
pub(super) fn clock(at: DateTime<Utc>, tz: Tz) -> String {
    at.with_timezone(&tz).format("%H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveTime, TimeZone};
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use sqlx::PgPool;
    use store::repo::role::{self, Role};

    use domain::{Event, FollowUpPeriod};

    use super::*;

    struct Keys(DataKeys, BlindIndexKey);

    fn keys() -> Keys {
        Keys(
            DataKeys::parse(&generate_key_line(1)).unwrap(),
            BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        )
    }

    fn env<'a>(pool: &'a PgPool, k: &'a Keys) -> StaffEnv<'a> {
        StaffEnv {
            pool,
            keys: &k.0,
            blind: &k.1,
            app_origin: "https://tijd.example.org",
        }
    }

    fn input(start: Option<&str>, minutes: u32) -> SignalSettingsInput {
        SignalSettingsInput {
            missing_start_after: start.map(str::to_string),
            missing_stop_after_minutes: minutes,
            difference_margin_minutes: 0,
            follow_up_period: FollowUpPeriod::Week,
        }
    }

    fn with_margin(margin: u32) -> SignalSettingsInput {
        SignalSettingsInput {
            difference_margin_minutes: margin,
            ..input(None, 720)
        }
    }

    #[test]
    fn validation_maps_the_input() {
        assert_eq!(
            validate(&input(Some("09:30"), 600)).unwrap(),
            SignalSettings {
                missing_start_after: NaiveTime::from_hms_opt(9, 30, 0),
                missing_stop_after_minutes: 600,
                difference_margin_minutes: 0,
            }
        );
        assert_eq!(validate(&input(None, 1)).unwrap().missing_start_after, None);
        for bad in ["9:30", "24:00", "", "09:3", "09:30:00"] {
            assert_eq!(
                validate(&input(Some(bad), 720)).unwrap_err(),
                StaffError::Invalid("missing_start_after"),
                "{bad}"
            );
        }
        for bad in [0, 1441] {
            assert_eq!(
                validate(&input(None, bad)).unwrap_err(),
                StaffError::Invalid("missing_stop_after_minutes")
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn signal_settings_are_admin_only_and_saves_are_audited(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let admin_id = store::repo::person::create_person(&pool, &k.0, &k.1, "Ada Admin", None)
            .await
            .unwrap()
            .id;
        role::assign(&pool, admin_id, Role::Admin, None, None)
            .await
            .unwrap();
        let admin =
            role::scope_from_roles(admin_id, &role::roles_of(&pool, admin_id).await.unwrap())
                .unwrap();
        let hr_id = store::repo::person::create_person(&pool, &k.0, &k.1, "Hanna Hr", None)
            .await
            .unwrap()
            .id;
        role::assign(&pool, hr_id, Role::Hr, None, None)
            .await
            .unwrap();
        let hr =
            role::scope_from_roles(hr_id, &role::roles_of(&pool, hr_id).await.unwrap()).unwrap();

        // HR (and so a manager or employee) neither reads nor changes the settings.
        assert_eq!(settings(&e, &hr).await.unwrap_err(), StaffError::Forbidden);
        assert_eq!(
            save(&e, &hr, input(None, 60)).await.unwrap_err(),
            StaffError::Forbidden
        );
        assert_eq!(
            settings::get_settings(&pool).await.unwrap().signals,
            SignalSettings::default()
        );

        let current = settings(&e, &admin).await.unwrap();
        assert_eq!(current, input(Some("10:00"), 720));
        save(&e, &admin, input(Some("09:15"), 600)).await.unwrap();
        assert_eq!(
            settings(&e, &admin).await.unwrap(),
            input(Some("09:15"), 600)
        );
        assert_eq!(
            settings::get_settings(&pool).await.unwrap().signals,
            SignalSettings {
                missing_start_after: NaiveTime::from_hms_opt(9, 15, 0),
                missing_stop_after_minutes: 600,
                difference_margin_minutes: 0,
            }
        );
        let rows: Vec<(String, Vec<String>)> =
            sqlx::query_as("SELECT action, changed_fields FROM audit_log WHERE actor_id = $1")
                .bind(admin_id)
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            rows,
            [(
                "settings.updated".to_string(),
                vec![
                    "missing_start_after".to_string(),
                    "missing_stop_after_minutes".to_string()
                ]
            )]
        );
        // Only the changed field is named.
        save(&e, &admin, input(Some("09:15"), 480)).await.unwrap();
        let fields: Vec<String> = sqlx::query_scalar(
            "SELECT changed_fields FROM audit_log WHERE actor_id = $1 ORDER BY at DESC LIMIT 1",
        )
        .bind(admin_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(fields, ["missing_stop_after_minutes"]);
        // An unchanged save writes nothing and no audit row.
        let before = audit_count(&pool, admin_id).await;
        save(&e, &admin, input(Some("09:15"), 480)).await.unwrap();
        assert_eq!(audit_count(&pool, admin_id).await, before);
        // Refused input changes nothing.
        assert_eq!(
            save(&e, &admin, input(Some("25:00"), 480))
                .await
                .unwrap_err(),
            StaffError::Invalid("missing_start_after")
        );
        assert_eq!(
            save(&e, &admin, input(None, 0)).await.unwrap_err(),
            StaffError::Invalid("missing_stop_after_minutes")
        );
        // The follow-up frequency saves with the signal settings and is audited by name.
        assert_eq!(
            settings(&e, &admin).await.unwrap().follow_up_period,
            FollowUpPeriod::Week
        );
        let monthly = SignalSettingsInput {
            follow_up_period: FollowUpPeriod::Month,
            ..input(Some("09:15"), 480)
        };
        save(&e, &admin, monthly.clone()).await.unwrap();
        assert_eq!(settings(&e, &admin).await.unwrap(), monthly);
        assert_eq!(
            settings::get_settings(&pool)
                .await
                .unwrap()
                .follow_up_period,
            FollowUpPeriod::Month
        );
        let fields: Vec<String> = sqlx::query_scalar(
            "SELECT changed_fields FROM audit_log WHERE actor_id = $1 ORDER BY at DESC LIMIT 1",
        )
        .bind(admin_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(fields, ["follow_up_period"]);
        // Saving the same value again writes no audit row.
        let before = audit_count(&pool, admin_id).await;
        save(&e, &admin, monthly).await.unwrap();
        assert_eq!(audit_count(&pool, admin_id).await, before);
    }

    async fn audit_count(pool: &PgPool, actor: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE actor_id = $1")
            .bind(actor)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    fn site_form(start: Option<&str>, off: bool, stop: Option<u32>) -> SiteFormDto {
        SiteFormDto {
            id: None,
            name: "School".into(),
            address: String::new(),
            lat: 0.0,
            lng: 0.0,
            radius_m: 100,
            break_minutes: 30,
            break_after_minutes: 360,
            missing_start_after: start.map(str::to_string),
            missing_start_off: off,
            missing_stop_after_minutes: stop,
            difference_margin_minutes: None,
            follow_up_period: None,
        }
    }

    #[test]
    fn the_difference_margin_is_zero_to_sixty_minutes() {
        for ok in [0, 5, 60] {
            assert_eq!(
                validate(&with_margin(ok))
                    .unwrap()
                    .difference_margin_minutes,
                ok
            );
        }
        assert_eq!(
            validate(&with_margin(61)).unwrap_err(),
            StaffError::Invalid("difference_margin_minutes")
        );
        let mut form = site_form(None, false, None);
        assert_eq!(
            validate_school(&form).unwrap().difference_margin_minutes,
            None
        );
        form.difference_margin_minutes = Some(0);
        assert_eq!(
            validate_school(&form).unwrap().difference_margin_minutes,
            Some(0)
        );
        form.difference_margin_minutes = Some(61);
        assert_eq!(
            validate_school(&form).unwrap_err(),
            StaffError::Invalid("difference_margin_minutes")
        );
    }

    #[test]
    fn a_school_form_is_off_or_has_a_time() {
        assert_eq!(
            validate_school(&site_form(None, false, None)).unwrap(),
            SignalOverrides::default()
        );
        assert_eq!(
            validate_school(&site_form(Some("08:45"), false, Some(600))).unwrap(),
            SignalOverrides {
                missing_start_off: false,
                missing_start_after: NaiveTime::from_hms_opt(8, 45, 0),
                missing_stop_after_minutes: Some(600),
                difference_margin_minutes: None,
            }
        );
        let off = validate_school(&site_form(None, true, None)).unwrap();
        assert!(off.missing_start_off && off.missing_start_after.is_none());
        assert_eq!(
            validate_school(&site_form(Some("08:45"), true, None)).unwrap_err(),
            StaffError::Invalid("missing_start_after")
        );
        assert_eq!(
            validate_school(&site_form(Some("8:45"), false, None)).unwrap_err(),
            StaffError::Invalid("missing_start_after")
        );
        assert_eq!(
            validate_school(&site_form(None, false, Some(0))).unwrap_err(),
            StaffError::Invalid("missing_stop_after_minutes")
        );
    }

    fn effective(
        kind: domain::EventKind,
        at: chrono::DateTime<Utc>,
        key: Uuid,
        corrected: bool,
    ) -> EffectiveEvent {
        EffectiveEvent {
            key,
            corrected,
            event: Event { kind, at },
        }
    }

    #[test]
    fn the_first_recorded_effective_event_decides_the_school_else_the_most_lenient() {
        let organisation = SignalSettings::default();
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut overrides = HashMap::new();
        overrides.insert(
            b,
            SignalOverrides {
                missing_start_after: NaiveTime::from_hms_opt(13, 30, 0),
                ..SignalOverrides::default()
            },
        );
        overrides.insert(
            c,
            SignalOverrides {
                missing_start_off: true,
                ..SignalOverrides::default()
            },
        );
        let at = |h: u32| Utc.with_ymd_and_hms(2026, 3, 10, h, 0, 0).unwrap();
        let raw = |id: Uuid, site: Option<Uuid>, h: u32| EventRow {
            id,
            person_id: Uuid::nil(),
            kind: domain::EventKind::Start,
            server_ts: at(h),
            site_id: site,
            zone_status: domain::ZoneStatus::InZone,
        };
        let (r1, r2, add) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        // The first effective event is an addition without a school: the next recorded one decides.
        let events = vec![raw(r1, Some(a), 9), raw(r2, Some(b), 10)];
        let eff = vec![
            effective(domain::EventKind::Start, at(8), add, true),
            effective(domain::EventKind::Start, at(9), r1, false),
            effective(domain::EventKind::Start, at(10), r2, true),
        ];
        assert_eq!(
            settings_for(&events, &eff, &[b], &overrides, &organisation),
            organisation
        );
        // A replaced event keeps its school: school B's time applies when its event comes first.
        let eff = vec![
            effective(domain::EventKind::Start, at(9), r2, true),
            effective(domain::EventKind::Start, at(10), r1, false),
        ];
        assert_eq!(
            settings_for(&events, &eff, &[b], &overrides, &organisation).missing_start_after,
            NaiveTime::from_hms_opt(13, 30, 0)
        );
        // Only additions: no recorded event, so the most lenient of the person's schools.
        let eff = vec![effective(domain::EventKind::Start, at(8), add, true)];
        assert_eq!(
            settings_for(&events, &eff, &[b], &overrides, &organisation).missing_start_after,
            NaiveTime::from_hms_opt(13, 30, 0)
        );
        assert_eq!(
            settings_for(&events, &eff, &[a, c], &overrides, &organisation).missing_start_after,
            None
        );
        assert_eq!(
            settings_for(&[], &[], &[], &overrides, &organisation),
            organisation
        );
    }

    #[test]
    fn clock_is_local_time() {
        let bru: Tz = chrono_tz::Europe::Brussels;
        assert_eq!(
            clock(Utc.with_ymd_and_hms(2026, 3, 10, 6, 5, 0).unwrap(), bru),
            "07:05"
        );
    }
}
