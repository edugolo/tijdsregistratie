//! Impersonation: an admin looks along as an employee or manager (view-only). One row per
//! session of looking along. The reason is free text and encrypted; the row can only be ended,
//! once (the database refuses every other change).

use chrono::{DateTime, Utc};
use crypto::DataKeys;
use sqlx::PgExecutor;
use uuid::Uuid;

use super::role::{self, Role};
use super::{RepoError, Result, person};
use crate::crypto_ext::{open_str, seal_str};

const TABLE: &str = "impersonation";
const REASON_COLUMN: &str = "reason";

/// Why an impersonation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// The admin stopped it.
    Ended,
    /// The time limit passed.
    Expired,
    /// A newer start of the same admin closed it before its time limit.
    Replaced,
    /// The admin lost the admin role or the target stopped being eligible.
    Revoked,
    /// The admin signed out.
    Logout,
}

impl EndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ended => "ended",
            Self::Expired => "expired",
            Self::Replaced => "replaced",
            Self::Revoked => "revoked",
            Self::Logout => "logout",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "ended" => Ok(Self::Ended),
            "expired" => Ok(Self::Expired),
            "replaced" => Ok(Self::Replaced),
            "revoked" => Ok(Self::Revoked),
            "logout" => Ok(Self::Logout),
            _ => Err(RepoError::InvalidValue("end_reason")),
        }
    }
}

/// What kind of screens an eligible target gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    /// Only employee roles: the employee home.
    Employee,
    /// Manages a site: the staff home.
    Manager,
}

/// The kind of `target_id`, or `None` when nobody may look along as them: unknown or inactive
/// people, people without a role, and everyone who is (also) HR or admin.
pub async fn target_kind(pool: &sqlx::PgPool, target_id: Uuid) -> Result<Option<TargetKind>> {
    if !person::is_active(pool, target_id).await? {
        return Ok(None);
    }
    let roles = role::roles_of(pool, target_id).await?;
    if roles.is_empty()
        || roles
            .iter()
            .any(|r| !matches!(r.role, Role::Employee | Role::Manager))
    {
        return Ok(None);
    }
    Ok(Some(if roles.iter().any(|r| r.role == Role::Manager) {
        TargetKind::Manager
    } else {
        TargetKind::Employee
    }))
}

/// A new impersonation. `reason` is the validated plain text.
pub struct NewImpersonation<'a> {
    pub admin_id: Uuid,
    pub target_id: Uuid,
    pub reason: &'a str,
    pub started_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// Stores the impersonation (reason encrypted) and returns its id.
pub async fn start<'e>(
    executor: impl PgExecutor<'e>,
    keys: &DataKeys,
    new: NewImpersonation<'_>,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let reason_enc = seal_str(keys, TABLE, REASON_COLUMN, id, new.reason)?;
    sqlx::query(
        "INSERT INTO impersonation (id, admin_id, target_id, reason_enc, started_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(new.admin_id)
    .bind(new.target_id)
    .bind(reason_enc)
    .bind(new.started_at)
    .bind(new.expires_at)
    .execute(executor)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(db) if db.is_unique_violation() => RepoError::Taken("impersonation"),
        e => e.into(),
    })?;
    Ok(id)
}

/// Closes every open impersonation of `admin_id` at `at` (a new start replaces them): `expired`
/// when its time limit had passed, else `replaced`. Returns the target and how each ended, so the
/// caller can audit them.
pub async fn close_open_of_admin<'e>(
    executor: impl PgExecutor<'e>,
    admin_id: Uuid,
    at: DateTime<Utc>,
) -> Result<Vec<(Uuid, EndReason)>> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "UPDATE impersonation SET ended_at = $2, \
         end_reason = CASE WHEN expires_at <= $2 THEN 'expired' ELSE 'replaced' END \
         WHERE admin_id = $1 AND ended_at IS NULL RETURNING target_id, end_reason",
    )
    .bind(admin_id)
    .bind(at)
    .fetch_all(executor)
    .await?;
    rows.into_iter()
        .map(|(target, reason)| Ok((target, EndReason::parse(&reason)?)))
        .collect()
}

/// Ends the impersonation. Returns false when it was already ended (the first end stays).
pub async fn end<'e>(
    executor: impl PgExecutor<'e>,
    id: Uuid,
    at: DateTime<Utc>,
    reason: EndReason,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE impersonation SET ended_at = $2, end_reason = $3 \
         WHERE id = $1 AND ended_at IS NULL",
    )
    .bind(id)
    .bind(at)
    .bind(reason.as_str())
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// An impersonation without its reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Impersonation {
    pub id: Uuid,
    pub admin_id: Uuid,
    pub target_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub end_reason: Option<EndReason>,
}

type Row = (
    Uuid,
    Uuid,
    Uuid,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<String>,
);

/// The impersonation with this id.
pub async fn get<'e>(executor: impl PgExecutor<'e>, id: Uuid) -> Result<Option<Impersonation>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, admin_id, target_id, started_at, expires_at, ended_at, end_reason \
         FROM impersonation WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(executor)
    .await?;
    row.map(
        |(id, admin_id, target_id, started_at, expires_at, ended_at, end_reason)| {
            Ok(Impersonation {
                id,
                admin_id,
                target_id,
                started_at,
                expires_at,
                ended_at,
                end_reason: end_reason.as_deref().map(EndReason::parse).transpose()?,
            })
        },
    )
    .transpose()
}

/// The decrypted reason. Never log it.
pub async fn reason<'e>(
    executor: impl PgExecutor<'e>,
    keys: &DataKeys,
    id: Uuid,
) -> Result<String> {
    let blob: Vec<u8> = sqlx::query_scalar("SELECT reason_enc FROM impersonation WHERE id = $1")
        .bind(id)
        .fetch_optional(executor)
        .await?
        .ok_or(RepoError::NotFound)?;
    Ok(open_str(keys, TABLE, REASON_COLUMN, id, &blob)?)
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use crypto::{BlindIndexKey, generate_key_line};
    use sqlx::PgPool;

    use super::*;

    fn keys() -> DataKeys {
        DataKeys::parse(&generate_key_line(1)).unwrap()
    }

    async fn mk_person(pool: &PgPool, k: &DataKeys, name: &str, roles: &[Role]) -> Uuid {
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        let p = person::create_person(pool, k, &b, name, None)
            .await
            .unwrap()
            .id;
        let site = Uuid::new_v4();
        sqlx::query("INSERT INTO site (id, name, radius_m) VALUES ($1, 'School', 100)")
            .bind(site)
            .execute(pool)
            .await
            .unwrap();
        for role in roles {
            let at = matches!(role, Role::Employee | Role::Manager).then_some(site);
            role::assign(pool, p, *role, at, None).await.unwrap();
        }
        p
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_reason_is_encrypted_and_the_row_ends_only_once(pool: PgPool) {
        let k = keys();
        let admin = mk_person(&pool, &k, "Beheerder", &[Role::Admin]).await;
        let target = mk_person(&pool, &k, "Jan", &[]).await;
        let now = Utc::now();
        let id = start(
            &pool,
            &k,
            NewImpersonation {
                admin_id: admin,
                target_id: target,
                reason: "geheime reden",
                started_at: now,
                expires_at: now + Duration::minutes(30),
            },
        )
        .await
        .unwrap();
        let blob: Vec<u8> = sqlx::query_scalar("SELECT reason_enc FROM impersonation")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&blob).contains("geheime"));
        assert_eq!(reason(&pool, &k, id).await.unwrap(), "geheime reden");

        assert!(end(&pool, id, now, EndReason::Logout).await.unwrap());
        assert!(!end(&pool, id, now, EndReason::Ended).await.unwrap());
        let row = get(&pool, id).await.unwrap().unwrap();
        assert_eq!(row.end_reason, Some(EndReason::Logout));
        for sql in [
            "UPDATE impersonation SET ended_at = NULL, end_reason = NULL",
            "UPDATE impersonation SET target_id = admin_id",
            "UPDATE impersonation SET expires_at = expires_at + interval '1 hour'",
            "DELETE FROM impersonation",
            "TRUNCATE impersonation",
        ] {
            assert!(sqlx::query(sql).execute(&pool).await.is_err(), "{sql}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_active_employees_and_managers_are_targets(pool: PgPool) {
        let k = keys();
        let employee = mk_person(&pool, &k, "Een", &[Role::Employee]).await;
        let both = mk_person(&pool, &k, "Twee", &[Role::Employee, Role::Manager]).await;
        let hr = mk_person(&pool, &k, "Drie", &[Role::Employee, Role::Hr]).await;
        let admin = mk_person(&pool, &k, "Vier", &[Role::Admin]).await;
        let none = mk_person(&pool, &k, "Vijf", &[]).await;
        assert_eq!(
            target_kind(&pool, employee).await.unwrap(),
            Some(TargetKind::Employee)
        );
        assert_eq!(
            target_kind(&pool, both).await.unwrap(),
            Some(TargetKind::Manager)
        );
        for p in [hr, admin, none, Uuid::new_v4()] {
            assert_eq!(target_kind(&pool, p).await.unwrap(), None);
        }
        sqlx::query("UPDATE person SET active = false WHERE id = $1")
            .bind(employee)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(target_kind(&pool, employee).await.unwrap(), None);
    }
}
