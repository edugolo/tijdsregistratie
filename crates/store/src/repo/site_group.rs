//! Groups of sites: a school with several campuses, or a region. Organisation configuration in
//! plaintext, not personal data. A site belongs to at most one group; a group with sites cannot
//! be deleted.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::{RepoError, Result};

/// Longest name and cost centre, in characters (database CHECK).
pub const NAME_MAX_CHARS: usize = 100;
pub const COST_CENTRE_MAX_CHARS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SiteGroup {
    pub id: Uuid,
    pub name: String,
    pub cost_centre: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// What [`delete`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    /// The group still has sites; nothing was deleted.
    NotEmpty,
    NotFound,
}

#[derive(sqlx::FromRow)]
struct GroupOfSite {
    site_id: Uuid,
    #[sqlx(flatten)]
    group: SiteGroup,
}

macro_rules! columns {
    () => {
        "id, name, cost_centre, created_at"
    };
}

/// `Taken("name")` when another group has the name (compared without regard to case).
pub async fn create<'e>(
    db: impl PgExecutor<'e>,
    name: &str,
    cost_centre: Option<&str>,
) -> Result<SiteGroup> {
    let row = sqlx::query_as(concat!(
        "INSERT INTO site_group (name, cost_centre) VALUES ($1, $2) RETURNING ",
        columns!(),
        ""
    ))
    .bind(name)
    .bind(cost_centre)
    .fetch_one(db)
    .await;
    match row {
        Ok(row) => Ok(row),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(RepoError::Taken("name")),
        Err(e) => Err(e.into()),
    }
}

/// Replaces name and cost centre. `NotFound` when the group does not exist, `Taken("name")` when
/// another group has the name.
pub async fn update<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    name: &str,
    cost_centre: Option<&str>,
) -> Result<SiteGroup> {
    let row = sqlx::query_as(concat!(
        "UPDATE site_group SET name = $2, cost_centre = $3 WHERE id = $1 RETURNING ",
        columns!(),
        ""
    ))
    .bind(id)
    .bind(name)
    .bind(cost_centre)
    .fetch_optional(db)
    .await;
    match row {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(RepoError::NotFound),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(RepoError::Taken("name")),
        Err(e) => Err(e.into()),
    }
}

/// Deletes an empty group. After [`DeleteOutcome::NotEmpty`] from a concurrent assignment the
/// statement may have failed inside a transaction: the caller rolls back.
pub async fn delete(conn: &mut PgConnection, id: Uuid) -> Result<DeleteOutcome> {
    let done = sqlx::query(
        "DELETE FROM site_group g WHERE g.id = $1 \
         AND NOT EXISTS (SELECT 1 FROM site s WHERE s.group_id = g.id)",
    )
    .bind(id)
    .execute(&mut *conn)
    .await;
    match done {
        Ok(done) if done.rows_affected() > 0 => Ok(DeleteOutcome::Deleted),
        Ok(_) => {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM site_group WHERE id = $1)")
                    .bind(id)
                    .fetch_one(&mut *conn)
                    .await?;
            Ok(if exists {
                DeleteOutcome::NotEmpty
            } else {
                DeleteOutcome::NotFound
            })
        }
        // `ON DELETE RESTRICT` reports restrict_violation (23001), not foreign_key_violation.
        Err(sqlx::Error::Database(e))
            if e.is_foreign_key_violation() || e.code().as_deref() == Some("23001") =>
        {
            Ok(DeleteOutcome::NotEmpty)
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn get<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<Option<SiteGroup>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM site_group WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// Groups sorted by name.
pub async fn list(pool: &PgPool) -> Result<Vec<SiteGroup>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM site_group ORDER BY lower(name), id"
    ))
    .fetch_all(pool)
    .await?)
}

/// Puts a site in a group, or takes it out (`None`). `NotFound` when the site or the group does
/// not exist. Takes a pool or a transaction.
pub async fn set_site_group<'e>(
    db: impl PgExecutor<'e>,
    site_id: Uuid,
    group_id: Option<Uuid>,
) -> Result<()> {
    let done = sqlx::query("UPDATE site SET group_id = $2 WHERE id = $1")
        .bind(site_id)
        .bind(group_id)
        .execute(db)
        .await;
    match done {
        Ok(done) if done.rows_affected() > 0 => Ok(()),
        Ok(_) => Err(RepoError::NotFound),
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => Err(RepoError::NotFound),
        Err(e) => Err(e.into()),
    }
}

/// The group of every site that has one, by site id.
pub async fn groups_by_site(pool: &PgPool) -> Result<HashMap<Uuid, SiteGroup>> {
    let rows: Vec<GroupOfSite> = sqlx::query_as(
        "SELECT s.id AS site_id, g.id, g.name, g.cost_centre, g.created_at \
         FROM site s JOIN site_group g ON g.id = s.group_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| (r.site_id, r.group)).collect())
}

/// The ids of the sites of a group, active ones only when `active_only`.
pub async fn site_ids(pool: &PgPool, group_id: Uuid, active_only: bool) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM site WHERE group_id = $1 AND (NOT $2 OR active) ORDER BY id",
    )
    .bind(group_id)
    .bind(active_only)
    .fetch_all(pool)
    .await?)
}

/// The group of every site that has one, as (group id, site id), sites sorted by id; active
/// sites only when `active_only`.
pub async fn memberships(pool: &PgPool, active_only: bool) -> Result<Vec<(Uuid, Uuid)>> {
    Ok(sqlx::query_as(
        "SELECT group_id, id FROM site WHERE group_id IS NOT NULL AND (NOT $1 OR active) \
         ORDER BY id",
    )
    .bind(active_only)
    .fetch_all(pool)
    .await?)
}
