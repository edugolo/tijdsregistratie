//! Record of produced exports (append-only). Ids, period, checksum: never the file and never
//! personal data. The file is regenerated from these inputs.

use chrono::{DateTime, NaiveDate, Utc};
use crypto::DataKeys;
use sqlx::PgExecutor;
use uuid::Uuid;

use super::Result;
use crate::crypto_ext::{open_str, seal_str};

const SUPERSESSION_TABLE: &str = "export_batch_supersession";
const REASON_COLUMN: &str = "reason";

pub struct NewBatch<'a> {
    pub profile: &'a str,
    pub profile_sha256: &'a str,
    pub period_from: NaiveDate,
    pub period_to: NaiveDate,
    /// The selected sites; empty for an export per steering group.
    pub site_ids: &'a [Uuid],
    /// The selected steering groups; `None` for an export per site.
    pub steering_group_ids: Option<&'a [Uuid]>,
    /// The sites whose validations the export relied on: `site_ids` and the sites outside them
    /// where someone worked on an exported day.
    pub validated_site_ids: &'a [Uuid],
    /// `registered` or `contract`.
    pub time_basis: &'a str,
    pub row_count: i32,
    pub sha256: &'a str,
    pub created_by: Option<Uuid>,
    pub api_key_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Batch {
    pub id: Uuid,
    pub profile: String,
    pub profile_sha256: String,
    pub period_from: NaiveDate,
    pub period_to: NaiveDate,
    pub site_ids: Vec<Uuid>,
    /// `None` for an export per site.
    pub steering_group_ids: Option<Vec<Uuid>>,
    /// `None` for batches made before the column existed: `site_ids` then.
    pub validated_site_ids: Option<Vec<Uuid>>,
    pub time_basis: String,
    pub row_count: i32,
    pub sha256: String,
    pub created_by: Option<Uuid>,
    pub api_key_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

macro_rules! columns {
    () => {
        "id, profile, profile_sha256, period_from, period_to, site_ids, steering_group_ids, \
         validated_site_ids, time_basis, row_count, sha256, created_by, api_key_id, created_at"
    };
}

pub async fn insert<'e>(db: impl PgExecutor<'e>, batch: &NewBatch<'_>) -> Result<Batch> {
    Ok(sqlx::query_as(concat!(
        "INSERT INTO export_batch (profile, profile_sha256, period_from, period_to, site_ids, \
         steering_group_ids, validated_site_ids, time_basis, row_count, sha256, created_by, \
         api_key_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING ",
        columns!()
    ))
    .bind(batch.profile)
    .bind(batch.profile_sha256)
    .bind(batch.period_from)
    .bind(batch.period_to)
    .bind(batch.site_ids)
    .bind(batch.steering_group_ids)
    .bind(batch.validated_site_ids)
    .bind(batch.time_basis)
    .bind(batch.row_count)
    .bind(batch.sha256)
    .bind(batch.created_by)
    .bind(batch.api_key_id)
    .fetch_one(db)
    .await?)
}

pub async fn get<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<Option<Batch>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM export_batch WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// Newest first.
pub async fn recent<'e>(db: impl PgExecutor<'e>, limit: i64) -> Result<Vec<Batch>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM export_batch ORDER BY created_at DESC, id LIMIT $1"
    ))
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// What the UI needs to say when a batch was made.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct BatchSummary {
    pub id: Uuid,
    pub period_from: NaiveDate,
    pub period_to: NaiveDate,
    pub created_at: DateTime<Utc>,
}

/// The batches that relied on the site's validations (`validated_site_ids`, or `site_ids` for
/// older batches) and cover part of `[from, to]` and are not superseded yet: the
/// exports a reopen of that period would change the hours of. Oldest first. Call
/// `validation::lock_site` first in the same transaction, so no export of the site runs between
/// this check and the reopen.
pub async fn overlapping<'e>(
    db: impl PgExecutor<'e>,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<BatchSummary>> {
    Ok(sqlx::query_as(
        "SELECT b.id, b.period_from, b.period_to, b.created_at FROM export_batch b \
         WHERE $1 = ANY(COALESCE(b.validated_site_ids, b.site_ids)) AND b.period_from <= $3 AND b.period_to >= $2 \
         AND NOT EXISTS (SELECT 1 FROM export_batch_supersession s WHERE s.batch_id = b.id) \
         ORDER BY b.created_at, b.id",
    )
    .bind(site_id)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?)
}

/// A batch that was superseded, with its decrypted reason. Never log it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supersession {
    pub batch_id: Uuid,
    pub superseded_at: DateTime<Utc>,
    pub superseded_by: Uuid,
    /// `None` when the reason cannot be decrypted (an old key version was removed).
    pub reason: Option<String>,
}

/// Marks a batch as superseded, with an encrypted reason. Returns the id of the new row, or
/// `None` when the batch already was superseded (the first mark stays).
pub async fn supersede<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    batch_id: Uuid,
    by: Uuid,
    reason: &str,
) -> Result<Option<Uuid>> {
    let id = Uuid::new_v4();
    let reason_enc = seal_str(keys, SUPERSESSION_TABLE, REASON_COLUMN, id, reason)?;
    Ok(sqlx::query_scalar(
        "INSERT INTO export_batch_supersession (id, batch_id, superseded_by, reason_enc) \
         VALUES ($1, $2, $3, $4) ON CONFLICT (batch_id) DO NOTHING RETURNING id",
    )
    .bind(id)
    .bind(batch_id)
    .bind(by)
    .bind(reason_enc)
    .fetch_optional(db)
    .await?)
}

/// The supersessions of the given batches, reasons decrypted. A reason that cannot be decrypted
/// is skipped (logged with the ids only): the supersession itself still counts.
pub async fn supersessions<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    batch_ids: &[Uuid],
) -> Result<Vec<Supersession>> {
    let rows: Vec<SupersessionRow> = sqlx::query_as(
        "SELECT id, batch_id, superseded_at, superseded_by, reason_enc \
         FROM export_batch_supersession WHERE batch_id = ANY($1)",
    )
    .bind(batch_ids)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let reason = match open_str(
                keys,
                SUPERSESSION_TABLE,
                REASON_COLUMN,
                row.id,
                &row.reason_enc,
            ) {
                Ok(reason) => Some(reason),
                Err(e) => {
                    tracing::warn!(
                        supersession_id = %row.id,
                        batch_id = %row.batch_id,
                        error = %e,
                        "supersession reason cannot be decrypted; skipped"
                    );
                    None
                }
            };
            Supersession {
                batch_id: row.batch_id,
                superseded_at: row.superseded_at,
                superseded_by: row.superseded_by,
                reason,
            }
        })
        .collect())
}

#[derive(sqlx::FromRow)]
struct SupersessionRow {
    id: Uuid,
    batch_id: Uuid,
    superseded_at: DateTime<Utc>,
    superseded_by: Uuid,
    reason_enc: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use crypto::{BlindIndexKey, generate_key_line};
    use sqlx::PgPool;

    use super::*;
    use crate::repo::person;

    const REASON: &str = "payroll got a wrong total";

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, d).unwrap()
    }

    async fn mk_site(pool: &PgPool) -> Uuid {
        sqlx::query_scalar("INSERT INTO site (name, radius_m) VALUES ('Site', 100) RETURNING id")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn mk_batch(pool: &PgPool, sites: &[Uuid], from: u32, to: u32) -> Batch {
        insert(
            pool,
            &NewBatch {
                profile: "generic-csv",
                profile_sha256: &"a".repeat(64),
                period_from: day(from),
                period_to: day(to),
                site_ids: sites,
                steering_group_ids: None,
                validated_site_ids: sites,
                time_basis: "registered",
                row_count: 1,
                sha256: &"b".repeat(64),
                created_by: None,
                api_key_id: None,
            },
        )
        .await
        .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn overlap_needs_the_site_and_the_dates_and_skips_superseded(pool: PgPool) {
        let keys = DataKeys::parse(&generate_key_line(1)).unwrap();
        let blind = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        let admin = person::create_person(&pool, &keys, &blind, "Ada Admin", None)
            .await
            .unwrap()
            .id;
        let (a, b) = (mk_site(&pool).await, mk_site(&pool).await);
        let both = mk_batch(&pool, &[a, b], 2, 6).await;
        let only_b = mk_batch(&pool, &[b], 2, 6).await;

        let hits = overlapping(&pool, a, day(6), day(9)).await.unwrap();
        assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), [both.id]);
        assert!(
            overlapping(&pool, a, day(7), day(9))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            overlapping(&pool, a, day(1), day(1))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            overlapping(&pool, b, day(3), day(3)).await.unwrap().len(),
            2
        );

        assert!(
            supersede(&pool, &keys, both.id, admin, REASON)
                .await
                .unwrap()
                .is_some()
        );
        let hits = overlapping(&pool, b, day(3), day(3)).await.unwrap();
        assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), [only_b.id]);
        assert!(
            overlapping(&pool, a, day(3), day(3))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_supersession_is_encrypted_once_and_append_only(pool: PgPool) {
        let keys = DataKeys::parse(&generate_key_line(1)).unwrap();
        let blind = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        let admin = person::create_person(&pool, &keys, &blind, "Ada Admin", None)
            .await
            .unwrap()
            .id;
        let site = mk_site(&pool).await;
        let batch = mk_batch(&pool, &[site], 2, 6).await;

        let id = supersede(&pool, &keys, batch.id, admin, REASON)
            .await
            .unwrap()
            .unwrap();
        // The second mark is ignored: the first reason stays.
        assert!(
            supersede(&pool, &keys, batch.id, admin, "other")
                .await
                .unwrap()
                .is_none()
        );
        let found = supersessions(&pool, &keys, &[batch.id]).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].reason.as_deref(), Some(REASON));
        assert_eq!(found[0].superseded_by, admin);

        let blob: Vec<u8> =
            sqlx::query_scalar("SELECT reason_enc FROM export_batch_supersession WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!blob.windows(REASON.len()).any(|w| w == REASON.as_bytes()));
        // Bound to its row: another id cannot open it.
        assert!(
            open_str(
                &keys,
                SUPERSESSION_TABLE,
                REASON_COLUMN,
                Uuid::new_v4(),
                &blob
            )
            .is_err()
        );

        for sql in [
            "UPDATE export_batch_supersession SET reason_enc = '\\x00'",
            "DELETE FROM export_batch_supersession",
            "TRUNCATE export_batch_supersession",
        ] {
            assert!(sqlx::query(sql).execute(&pool).await.is_err(), "{sql}");
        }
    }
}
