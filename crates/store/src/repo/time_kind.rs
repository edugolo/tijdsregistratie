//! Time kinds: the organisation's list of absences, overtime kinds and planned extra work. Plain
//! configuration, not personal data. A kind that is in use is deactivated, never deleted (the
//! foreign keys refuse a delete). Values are validated by the caller with `domain::catalogue`.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use domain::{EnteredBy, KindCategory, Pay};
use sqlx::PgExecutor;
use uuid::Uuid;

use super::{RepoError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeKind {
    pub id: Uuid,
    pub key: String,
    pub label: String,
    pub colour: String,
    pub category: KindCategory,
    pub export_code: Option<String>,
    pub pay: Pay,
    pub entered_by: EnteredBy,
    /// False: the payroll provider fills the kind itself.
    pub exported: bool,
    pub sort_order: i16,
    pub active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The editable fields of a kind. The key is set on creation and never changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeKindInput {
    pub label: String,
    pub colour: String,
    pub category: KindCategory,
    pub export_code: Option<String>,
    pub pay: Pay,
    pub entered_by: EnteredBy,
    pub exported: bool,
    pub sort_order: i16,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    key: String,
    label: String,
    colour: String,
    category: String,
    export_code: Option<String>,
    pay: String,
    entered_by: String,
    exported: bool,
    sort_order: i16,
    active: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<Row> for TimeKind {
    type Error = RepoError;

    fn try_from(r: Row) -> Result<Self> {
        Ok(Self {
            id: r.id,
            key: r.key,
            label: r.label,
            colour: r.colour,
            category: r
                .category
                .parse()
                .map_err(|_| RepoError::InvalidValue("time_kind category"))?,
            export_code: r.export_code,
            pay: r
                .pay
                .parse()
                .map_err(|_| RepoError::InvalidValue("time_kind pay"))?,
            entered_by: r
                .entered_by
                .parse()
                .map_err(|_| RepoError::InvalidValue("time_kind entered_by"))?,
            exported: r.exported,
            sort_order: r.sort_order,
            active: r.active,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

macro_rules! columns {
    () => {
        "id, key, label, colour, category, export_code, pay, entered_by, exported, sort_order, \
         active, created_at, updated_at"
    };
}

/// A violated unique index says what was taken: `key`, or `one_accrue` when a second active
/// accrual kind would exist. Any other violation is an error. The statement is aborted then: the
/// caller rolls back.
fn taken(e: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(db) = &e
        && db.is_unique_violation()
    {
        match db.constraint() {
            Some("time_kind_key_idx") => return RepoError::Taken("key"),
            Some("time_kind_one_accrue_idx") => return RepoError::Taken("one_accrue"),
            _ => {}
        }
    }
    e.into()
}

pub async fn create<'e>(
    db: impl PgExecutor<'e>,
    key: &str,
    input: &TimeKindInput,
) -> Result<TimeKind> {
    sqlx::query_as::<_, Row>(concat!(
        "INSERT INTO time_kind (key, label, colour, category, export_code, pay, entered_by, \
         exported, sort_order) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING ",
        columns!()
    ))
    .bind(key)
    .bind(&input.label)
    .bind(&input.colour)
    .bind(input.category.as_str())
    .bind(&input.export_code)
    .bind(input.pay.as_str())
    .bind(input.entered_by.as_str())
    .bind(input.exported)
    .bind(input.sort_order)
    .fetch_one(db)
    .await
    .map_err(taken)?
    .try_into()
}

/// Replaces every editable field. `NotFound` for an unknown kind, `Taken("one_accrue")` when it
/// would make a second active accrual kind.
pub async fn update<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    input: &TimeKindInput,
) -> Result<TimeKind> {
    sqlx::query_as::<_, Row>(concat!(
        "UPDATE time_kind SET label = $2, colour = $3, category = $4, export_code = $5, pay = $6, \
         entered_by = $7, exported = $8, sort_order = $9, updated_at = now() WHERE id = $1 \
         RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(&input.label)
    .bind(&input.colour)
    .bind(input.category.as_str())
    .bind(&input.export_code)
    .bind(input.pay.as_str())
    .bind(input.entered_by.as_str())
    .bind(input.exported)
    .bind(input.sort_order)
    .fetch_optional(db)
    .await
    .map_err(taken)?
    .ok_or(RepoError::NotFound)?
    .try_into()
}

/// `NotFound` for an unknown kind, `Taken("one_accrue")` when activating a second accrual kind.
pub async fn set_active<'e>(db: impl PgExecutor<'e>, id: Uuid, active: bool) -> Result<TimeKind> {
    sqlx::query_as::<_, Row>(concat!(
        "UPDATE time_kind SET active = $2, updated_at = now() WHERE id = $1 RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(active)
    .fetch_optional(db)
    .await
    .map_err(taken)?
    .ok_or(RepoError::NotFound)?
    .try_into()
}

pub async fn get<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<Option<TimeKind>> {
    sqlx::query_as::<_, Row>(concat!(
        "SELECT ",
        columns!(),
        " FROM time_kind WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?
    .map(TimeKind::try_from)
    .transpose()
}

/// Every kind in display order, or only the active ones.
pub async fn list<'e>(db: impl PgExecutor<'e>, active_only: bool) -> Result<Vec<TimeKind>> {
    sqlx::query_as::<_, Row>(concat!(
        "SELECT ",
        columns!(),
        " FROM time_kind WHERE NOT $1 OR active ORDER BY sort_order, lower(label), id"
    ))
    .bind(active_only)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(TimeKind::try_from)
    .collect()
}

/// The kinds something refers to (a day off today; later day entries). A kind that is in use keeps
/// its category.
pub async fn used_ids<'e>(db: impl PgExecutor<'e>) -> Result<HashSet<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT time_kind_id FROM day_off WHERE time_kind_id IS NOT NULL",
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .collect())
}
