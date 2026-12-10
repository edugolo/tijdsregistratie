//! Activities: what part of a day was spent on, with a cost centre for the export. Plain
//! configuration, not personal data. An activity that is in use is deactivated, never deleted.
//! Values are validated by the caller with `domain::catalogue`.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

use super::{RepoError, Result};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Activity {
    pub id: Uuid,
    pub key: String,
    pub label: String,
    pub colour: String,
    pub cost_centre: Option<String>,
    pub sort_order: i16,
    pub active: bool,
    pub created_at: DateTime<Utc>,
}

/// The editable fields of an activity. The key is set on creation and never changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityInput {
    pub label: String,
    pub colour: String,
    pub cost_centre: Option<String>,
    pub sort_order: i16,
}

macro_rules! columns {
    () => {
        "id, key, label, colour, cost_centre, sort_order, active, created_at"
    };
}

/// A taken key is `Taken("key")`; the statement is aborted then: the caller rolls back.
fn taken(e: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(db) = &e
        && db.is_unique_violation()
    {
        return RepoError::Taken("key");
    }
    e.into()
}

pub async fn create<'e>(
    db: impl PgExecutor<'e>,
    key: &str,
    input: &ActivityInput,
) -> Result<Activity> {
    sqlx::query_as(concat!(
        "INSERT INTO activity (key, label, colour, cost_centre, sort_order) \
         VALUES ($1, $2, $3, $4, $5) RETURNING ",
        columns!()
    ))
    .bind(key)
    .bind(&input.label)
    .bind(&input.colour)
    .bind(&input.cost_centre)
    .bind(input.sort_order)
    .fetch_one(db)
    .await
    .map_err(taken)
}

/// Replaces every editable field. `NotFound` for an unknown activity.
pub async fn update<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    input: &ActivityInput,
) -> Result<Activity> {
    sqlx::query_as(concat!(
        "UPDATE activity SET label = $2, colour = $3, cost_centre = $4, sort_order = $5 \
         WHERE id = $1 RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(&input.label)
    .bind(&input.colour)
    .bind(&input.cost_centre)
    .bind(input.sort_order)
    .fetch_optional(db)
    .await?
    .ok_or(RepoError::NotFound)
}

/// `NotFound` for an unknown activity.
pub async fn set_active<'e>(db: impl PgExecutor<'e>, id: Uuid, active: bool) -> Result<Activity> {
    sqlx::query_as(concat!(
        "UPDATE activity SET active = $2 WHERE id = $1 RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(active)
    .fetch_optional(db)
    .await?
    .ok_or(RepoError::NotFound)
}

pub async fn get<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<Option<Activity>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM activity WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// Every activity in display order, or only the active ones.
pub async fn list<'e>(db: impl PgExecutor<'e>, active_only: bool) -> Result<Vec<Activity>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM activity WHERE NOT $1 OR active ORDER BY sort_order, lower(label), id"
    ))
    .bind(active_only)
    .fetch_all(db)
    .await?)
}
