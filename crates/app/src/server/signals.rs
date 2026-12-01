//! The signal settings of the organisation (A0 "Signalen") and the settings that apply to one
//! person's day: the school's override where it has one, otherwise the organisation's.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use domain::{SignalSettings, parse_hhmm};
use store::repo::audit;
use store::repo::settings;
use store::repo::site::{self, Site};
use store::repo::time_event::EventRow;
use uuid::Uuid;

use store::repo::role::StaffScope;

use super::staff::{Result, StaffEnv, StaffError, require_admin};
use crate::api::setup::SignalSettingsInput;

/// Checks the input the same way the form does: `HH:MM` or `None`, 1 to 1440 minutes.
pub fn validate(input: &SignalSettingsInput) -> Result<SignalSettings> {
    let missing_start_after = input
        .missing_start_after
        .as_deref()
        .map(|t| parse_hhmm(t).ok_or(StaffError::Invalid("missing_start_after")))
        .transpose()?;
    if !(1..=1440).contains(&input.missing_stop_after_minutes) {
        return Err(StaffError::Invalid("missing_stop_after_minutes"));
    }
    Ok(SignalSettings {
        missing_start_after,
        missing_stop_after_minutes: input.missing_stop_after_minutes,
    })
}

/// The signal settings, admin only.
pub async fn settings(env: &StaffEnv<'_>, scope: &StaffScope) -> Result<SignalSettingsInput> {
    require_admin(scope)?;
    let s = settings::get_settings(env.pool).await?.signals;
    Ok(SignalSettingsInput {
        missing_start_after: s.missing_start_after.map(|t| t.format("%H:%M").to_string()),
        missing_stop_after_minutes: s.missing_stop_after_minutes,
    })
}

/// Saves the signal settings and audits which of the two changed (names only, no values). Admin
/// only.
pub async fn save(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    input: SignalSettingsInput,
) -> Result<()> {
    require_admin(scope)?;
    let wanted = validate(&input)?;
    let old = settings::get_settings(env.pool).await?.signals;
    let mut changed = Vec::new();
    if old.missing_start_after != wanted.missing_start_after {
        changed.push("missing_start_after");
    }
    if old.missing_stop_after_minutes != wanted.missing_stop_after_minutes {
        changed.push("missing_stop_after_minutes");
    }
    settings::update_signals(env.pool, &wanted).await?;
    audit::record(
        env.pool,
        Some(scope.person_id),
        "settings.updated",
        "organisation_settings",
        None,
        &changed,
    )
    .await?;
    Ok(())
}

/// The settings that apply at a school: its overrides where it has them, otherwise the
/// organisation's; without a school, the organisation's.
pub(super) fn at(site: Option<&Site>, organisation: &SignalSettings) -> SignalSettings {
    site::signals_at(site, organisation)
}

/// The school whose signal settings apply to a person's day: the school of the day's first
/// recorded event, otherwise the person's first employee school.
pub(super) fn rule_site<'a>(
    events: &[EventRow],
    person_sites: &[Uuid],
    sites: &'a HashMap<Uuid, Site>,
) -> Option<&'a Site> {
    events
        .iter()
        .min_by_key(|e| e.server_ts)
        .and_then(|e| e.site_id)
        .or_else(|| person_sites.first().copied())
        .and_then(|id| sites.get(&id))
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
        }
    }

    #[test]
    fn validation_maps_the_input() {
        assert_eq!(
            validate(&input(Some("09:30"), 600)).unwrap(),
            SignalSettings {
                missing_start_after: NaiveTime::from_hms_opt(9, 30, 0),
                missing_stop_after_minutes: 600,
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
