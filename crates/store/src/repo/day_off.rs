//! Days off: school holidays, public holidays or a closed day, for the whole organisation
//! (`site_id` NULL) or for one site. Both ends are inclusive local dates. Configuration in
//! plaintext, not personal data, and deletable (it is not a time event).

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

use super::Result;

/// Longest label, in characters (database CHECK).
pub const LABEL_MAX_CHARS: usize = 80;
/// Shortest label, in characters (database CHECK).
pub const LABEL_MIN_CHARS: usize = 2;
/// Longest span of one entry, in days, both ends included (database CHECK).
pub const MAX_SPAN_DAYS: i64 = 366;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DayOff {
    pub id: Uuid,
    /// `None`: the whole organisation.
    pub site_id: Option<Uuid>,
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
    pub label: String,
    pub created_at: DateTime<Utc>,
}

macro_rules! columns {
    () => {
        "id, site_id, first_day, last_day, label, created_at"
    };
}

pub async fn create<'e>(
    db: impl PgExecutor<'e>,
    site_id: Option<Uuid>,
    first_day: NaiveDate,
    last_day: NaiveDate,
    label: &str,
    created_by: Uuid,
) -> Result<DayOff> {
    Ok(sqlx::query_as(concat!(
        "INSERT INTO day_off (site_id, first_day, last_day, label, created_by) \
         VALUES ($1, $2, $3, $4, $5) RETURNING ",
        columns!(),
        ""
    ))
    .bind(site_id)
    .bind(first_day)
    .bind(last_day)
    .bind(label)
    .bind(created_by)
    .fetch_one(db)
    .await?)
}

/// Returns false if the entry does not exist.
pub async fn delete<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<bool> {
    let done = sqlx::query("DELETE FROM day_off WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Every entry that ends on or after `since`, earliest first.
pub async fn list_since<'e>(db: impl PgExecutor<'e>, since: NaiveDate) -> Result<Vec<DayOff>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM day_off WHERE last_day >= $1 ORDER BY first_day, last_day, id"
    ))
    .bind(since)
    .fetch_all(db)
    .await?)
}

/// Every entry that overlaps `[from, to]`, for the organisation and for every site.
pub async fn between<'e>(
    db: impl PgExecutor<'e>,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<DayOff>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM day_off WHERE first_day <= $2 AND last_day >= $1 ORDER BY first_day, last_day, id"
    ))
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?)
}

/// Every entry that overlaps `[from, to]` for one site, plus the organisation-wide ones.
pub async fn for_site<'e>(
    db: impl PgExecutor<'e>,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<DayOff>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM day_off WHERE first_day <= $3 AND last_day >= $2 \
         AND (site_id IS NULL OR site_id = $1) ORDER BY first_day, last_day, id"
    ))
    .bind(site_id)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?)
}
