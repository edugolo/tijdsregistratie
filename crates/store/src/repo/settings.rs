//! Organisation settings (single row, id = 1).

use chrono::NaiveTime;
use chrono_tz::Tz;
use crypto::{Aad, DataKeys};
use domain::{FollowUpPeriod, SignalSettings, SmtpSecurity, ZoneConfig};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::{RepoError, Result};
use crate::crypto_ext::{open_str, seal_str};

const TABLE: &str = "organisation_settings";
const SMTP_USERNAME_COLUMN: &str = "smtp_username";
const SMTP_PASSWORD_COLUMN: &str = "smtp_password";
/// The settings are one row (id 1); encryption wants a uuid as row id, so this is 1 as a uuid.
const ROW_ID: Uuid = Uuid::from_u128(1);

/// The encrypted SMTP columns with the column name used in their associated data. Key rotation
/// walks this list and builds the associated data with [`smtp_secret_aad`]; [`get_smtp`] and
/// [`update_smtp`] use the same table, column and row constants, so the two cannot drift.
pub const SMTP_SECRET_COLUMNS: [(&str, &str); 2] = [
    ("smtp_username_enc", SMTP_USERNAME_COLUMN),
    ("smtp_password_enc", SMTP_PASSWORD_COLUMN),
];

/// The associated data of an SMTP secret: `organisation_settings || aad_column || uuid(1)`.
pub fn smtp_secret_aad(aad_column: &str) -> std::result::Result<Aad<'_>, crypto::CryptoError> {
    Aad::new(TABLE, aad_column, ROW_ID)
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrgSettings {
    pub display_name: String,
    /// Short name for the app header and the installed app.
    pub short_name: String,
    pub has_logo: bool,
    pub brand_color: Option<String>,
    pub retention_days: i32,
    pub zone: ZoneConfig,
    /// Time zone in which a day starts and ends.
    pub timezone: Tz,
    /// From when a missing start or stop counts as a signal.
    pub signals: SignalSettings,
    /// How often a follow-up period closes; a school may override it.
    pub follow_up_period: FollowUpPeriod,
}

#[derive(sqlx::FromRow)]
struct SettingsRow {
    display_name: String,
    short_name: String,
    has_logo: bool,
    brand_color: Option<String>,
    location_retention_days: i32,
    max_accuracy_m: f32,
    tolerance_m: f32,
    timezone: String,
    missing_start_after: Option<NaiveTime>,
    missing_stop_after_minutes: i32,
    difference_margin_minutes: i32,
    follow_up_period: String,
}

/// Reads the settings. A plain read: the default row is inserted by the migrations.
pub async fn get_settings(pool: &PgPool) -> Result<OrgSettings> {
    let row: SettingsRow = sqlx::query_as(
        "SELECT display_name, short_name, logo IS NOT NULL AS has_logo, brand_color, \
         location_retention_days, max_accuracy_m, tolerance_m, timezone, missing_start_after, \
         missing_stop_after_minutes, difference_margin_minutes, follow_up_period \
         FROM organisation_settings \
         WHERE id = 1",
    )
    .fetch_one(pool)
    .await?;
    let timezone = row
        .timezone
        .parse()
        .map_err(|_| RepoError::InvalidValue("timezone"))?;
    Ok(OrgSettings {
        display_name: row.display_name,
        short_name: row.short_name,
        has_logo: row.has_logo,
        brand_color: row.brand_color,
        retention_days: row.location_retention_days,
        zone: ZoneConfig {
            max_accuracy_m: f64::from(row.max_accuracy_m),
            tolerance_m: f64::from(row.tolerance_m),
        },
        timezone,
        signals: SignalSettings {
            missing_start_after: row.missing_start_after,
            missing_stop_after_minutes: u32::try_from(row.missing_stop_after_minutes)
                .map_err(|_| RepoError::InvalidValue("missing_stop_after_minutes"))?,
            difference_margin_minutes: u32::try_from(row.difference_margin_minutes)
                .map_err(|_| RepoError::InvalidValue("difference_margin_minutes"))?,
        },
        follow_up_period: row
            .follow_up_period
            .parse()
            .map_err(|_| RepoError::InvalidValue("follow_up_period"))?,
    })
}

/// Saves how often a follow-up period closes. Callers write the audit row, in the same
/// transaction. Takes a pool or a transaction.
pub async fn update_follow_up_period<'e>(
    db: impl PgExecutor<'e>,
    period: FollowUpPeriod,
) -> Result<()> {
    sqlx::query(
        "UPDATE organisation_settings SET follow_up_period = $1, updated_at = now() WHERE id = 1",
    )
    .bind(period.as_str())
    .execute(db)
    .await?;
    Ok(())
}

/// Saves the signal settings and the margin on the daily difference. `None` for the start time switches that signal off. Callers write
/// the audit row, in the same transaction. Takes a pool or a transaction.
pub async fn update_signals<'e>(db: impl PgExecutor<'e>, signals: &SignalSettings) -> Result<()> {
    sqlx::query(
        "UPDATE organisation_settings SET missing_start_after = $1, missing_stop_after_minutes = $2, \
         difference_margin_minutes = $3, updated_at = now() WHERE id = 1",
    )
    .bind(signals.missing_start_after)
    .bind(i32::try_from(signals.missing_stop_after_minutes).map_err(|_| {
        RepoError::InvalidValue("missing_stop_after_minutes")
    })?)
    .bind(
        i32::try_from(signals.difference_margin_minutes)
            .map_err(|_| RepoError::InvalidValue("difference_margin_minutes"))?,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// The SMTP configuration of the e-mail channel with its secrets decrypted. Never log it and
/// never send it to a browser: the password stays on the server.
#[derive(Clone, PartialEq, Eq)]
pub struct SmtpSettings {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    pub username: Option<String>,
    pub password: Option<String>,
    pub from_address: String,
    pub from_name: String,
}

impl std::fmt::Debug for SmtpSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpSettings")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl SmtpSettings {
    /// A server and a sender are filled in (enough for a test mail).
    pub fn is_configured(&self) -> bool {
        !self.host.is_empty() && !self.from_address.is_empty()
    }

    /// Notices may go out by e-mail: switched on, with a server and a sender.
    pub fn is_usable(&self) -> bool {
        self.enabled && self.is_configured()
    }
}

/// What to do with the SMTP password when saving. Debug never shows the password.
#[derive(Clone, PartialEq, Eq)]
pub enum PasswordChange {
    /// Leave the stored password as it is.
    Keep,
    Set(String),
    Clear,
}

impl std::fmt::Debug for PasswordChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Keep => "PasswordChange::Keep",
            Self::Set(_) => "PasswordChange::Set(<redacted>)",
            Self::Clear => "PasswordChange::Clear",
        })
    }
}

/// The SMTP configuration to store. `password` decides what happens to the stored one. Debug
/// shows neither the user name nor the password.
#[derive(Clone, PartialEq, Eq)]
pub struct SmtpUpdate {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    pub username: Option<String>,
    pub password: PasswordChange,
    pub from_address: String,
    pub from_name: String,
}

impl std::fmt::Debug for SmtpUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpUpdate")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("password", &self.password)
            .finish_non_exhaustive()
    }
}

#[derive(sqlx::FromRow)]
struct SmtpRow {
    smtp_enabled: bool,
    smtp_host: String,
    smtp_port: i32,
    smtp_security: String,
    smtp_username_enc: Option<Vec<u8>>,
    smtp_password_enc: Option<Vec<u8>>,
    smtp_from_address: String,
    smtp_from_name: String,
}

/// Reads and decrypts the SMTP configuration. A stored secret that cannot be decrypted is an error.
pub async fn get_smtp(pool: &PgPool, keys: &DataKeys) -> Result<SmtpSettings> {
    let row: SmtpRow = sqlx::query_as(
        "SELECT smtp_enabled, smtp_host, smtp_port, smtp_security, smtp_username_enc, \
         smtp_password_enc, smtp_from_address, smtp_from_name \
         FROM organisation_settings WHERE id = 1",
    )
    .fetch_one(pool)
    .await?;
    let open = |column, blob: Option<Vec<u8>>| {
        blob.map(|blob| open_str(keys, TABLE, column, ROW_ID, &blob))
            .transpose()
    };
    Ok(SmtpSettings {
        enabled: row.smtp_enabled,
        host: row.smtp_host,
        port: u16::try_from(row.smtp_port).map_err(|_| RepoError::InvalidValue("smtp_port"))?,
        security: row
            .smtp_security
            .parse()
            .map_err(|_| RepoError::InvalidValue("smtp_security"))?,
        username: open(SMTP_USERNAME_COLUMN, row.smtp_username_enc)?,
        password: open(SMTP_PASSWORD_COLUMN, row.smtp_password_enc)?,
        from_address: row.smtp_from_address,
        from_name: row.smtp_from_name,
    })
}

/// Saves the SMTP configuration, encrypting the user name and the password. Callers write the
/// audit row, in the same transaction. Takes a pool or a transaction.
pub async fn update_smtp<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    update: &SmtpUpdate,
) -> Result<()> {
    let username = update
        .username
        .as_deref()
        .map(|u| seal_str(keys, TABLE, SMTP_USERNAME_COLUMN, ROW_ID, u))
        .transpose()?;
    let (change_password, password) = match &update.password {
        PasswordChange::Keep => (false, None),
        PasswordChange::Set(p) => (
            true,
            Some(seal_str(keys, TABLE, SMTP_PASSWORD_COLUMN, ROW_ID, p)?),
        ),
        PasswordChange::Clear => (true, None),
    };
    sqlx::query(
        "UPDATE organisation_settings SET smtp_enabled = $1, smtp_host = $2, smtp_port = $3, \
         smtp_security = $4, smtp_username_enc = $5, \
         smtp_password_enc = CASE WHEN $6 THEN $7 ELSE smtp_password_enc END, \
         smtp_from_address = $8, smtp_from_name = $9, updated_at = now() WHERE id = 1",
    )
    .bind(update.enabled)
    .bind(&update.host)
    .bind(i32::from(update.port))
    .bind(update.security.as_str())
    .bind(username)
    .bind(change_password)
    .bind(password)
    .bind(&update.from_address)
    .bind(&update.from_name)
    .execute(db)
    .await?;
    Ok(())
}

/// The organisation fields an admin can edit (setup wizard and A0).
#[derive(Debug, Clone, PartialEq)]
pub struct OrgProfile {
    pub display_name: String,
    pub short_name: String,
    pub brand_color: String,
    pub timezone: Tz,
}

/// Saves the organisation profile, inserting the settings row first if it is missing.
pub async fn update_profile(pool: &PgPool, profile: &OrgProfile) -> Result<()> {
    sqlx::query(
        "INSERT INTO organisation_settings (id, display_name, short_name, brand_color, timezone) \
         VALUES (1, $1, $2, $3, $4) \
         ON CONFLICT (id) DO UPDATE SET display_name = $1, short_name = $2, brand_color = $3, \
         timezone = $4, updated_at = now()",
    )
    .bind(&profile.display_name)
    .bind(&profile.short_name)
    .bind(&profile.brand_color)
    .bind(profile.timezone.name())
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrations = "../../migrations")]
    async fn signals_default_to_ten_and_twelve_hours_and_can_be_changed(pool: PgPool) {
        let s = get_settings(&pool).await.unwrap().signals;
        assert_eq!(s, SignalSettings::default());
        update_signals(
            &pool,
            &SignalSettings {
                missing_start_after: None,
                missing_stop_after_minutes: 90,
                difference_margin_minutes: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            get_settings(&pool).await.unwrap().signals,
            SignalSettings {
                missing_start_after: None,
                missing_stop_after_minutes: 90,
                difference_margin_minutes: 0,
            }
        );
        // The database refuses a stop time outside 1 to 1440 minutes.
        assert!(matches!(
            update_signals(
                &pool,
                &SignalSettings {
                    missing_start_after: NaiveTime::from_hms_opt(9, 30, 0),
                    missing_stop_after_minutes: 0,
                    difference_margin_minutes: 0,
                }
            )
            .await
            .unwrap_err(),
            RepoError::Db(_)
        ));
        // The database refuses a margin above 60 minutes.
        assert!(matches!(
            update_signals(
                &pool,
                &SignalSettings {
                    difference_margin_minutes: 61,
                    ..SignalSettings::default()
                }
            )
            .await
            .unwrap_err(),
            RepoError::Db(_)
        ));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_follow_up_period_defaults_to_a_week_and_can_be_changed(pool: PgPool) {
        assert_eq!(
            get_settings(&pool).await.unwrap().follow_up_period,
            FollowUpPeriod::Week
        );
        update_follow_up_period(&pool, FollowUpPeriod::Month)
            .await
            .unwrap();
        assert_eq!(
            get_settings(&pool).await.unwrap().follow_up_period,
            FollowUpPeriod::Month
        );
        // The database refuses a value outside the three periods.
        let bad = sqlx::query("UPDATE organisation_settings SET follow_up_period = 'daily'")
            .execute(&pool)
            .await;
        assert!(bad.is_err());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn get_settings_only_reads(pool: PgPool) {
        // The migration inserts the row; reading must not (re)create it.
        sqlx::query("DELETE FROM organisation_settings")
            .execute(&pool)
            .await
            .unwrap();
        assert!(get_settings(&pool).await.is_err());
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM organisation_settings")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
    }
}
