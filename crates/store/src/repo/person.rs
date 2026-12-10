//! People. The display name is stored encrypted; `name_index` is a blind index for exact lookups.

use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Utc};
use crypto::{BlindIndexKey, DataKeys, normalize_name};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::Result;
use crate::crypto_ext::{open_str, seal_str};

const TABLE: &str = "person";
const NAME_COLUMN: &str = "display_name";
const PAYROLL_COLUMN: &str = "payroll_number";
const EMAIL_COLUMN: &str = "email";
const PENDING_EMAIL_COLUMN: &str = "email_pending";

#[derive(Clone, PartialEq, Eq)]
pub struct Person {
    pub id: Uuid,
    pub display_name: String,
    pub active: bool,
    pub user_handle: Vec<u8>,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for Person {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Person")
            .field("id", &self.id)
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

#[derive(sqlx::FromRow)]
struct PersonRow {
    id: Uuid,
    webauthn_user_handle: Vec<u8>,
    display_name_enc: Vec<u8>,
    active: bool,
    created_at: DateTime<Utc>,
}

impl PersonRow {
    fn decrypt(self, keys: &DataKeys) -> Result<Person> {
        Ok(Person {
            display_name: open_str(keys, TABLE, NAME_COLUMN, self.id, &self.display_name_enc)?,
            id: self.id,
            active: self.active,
            user_handle: self.webauthn_user_handle,
            created_at: self.created_at,
        })
    }
}

macro_rules! person_columns {
    () => {
        "id, webauthn_user_handle, display_name_enc, active, created_at"
    };
}

fn decrypt_sorted(rows: Vec<PersonRow>, keys: &DataKeys) -> Result<Vec<Person>> {
    let mut people = rows
        .into_iter()
        .map(|r| r.decrypt(keys))
        .collect::<Result<Vec<_>>>()?;
    people.sort_by_cached_key(|p| (p.display_name.to_lowercase(), p.id));
    Ok(people)
}

/// Takes a pool or a transaction.
pub async fn create_person<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    blind: &BlindIndexKey,
    display_name: &str,
    created_by: Option<Uuid>,
) -> Result<Person> {
    let id = Uuid::new_v4();
    // WebAuthn user handle: the 16 bytes of a random v4 UUID (what webauthn-rs expects as user
    // id), never derived from the person's id or data.
    let handle = Uuid::new_v4().as_bytes().to_vec();
    let enc = seal_str(keys, TABLE, NAME_COLUMN, id, display_name)?;
    let index = blind.index(&normalize_name(display_name)).to_vec();
    let row: PersonRow = sqlx::query_as(concat!(
        "INSERT INTO person (id, webauthn_user_handle, display_name_enc, name_index, created_by) \
         VALUES ($1, $2, $3, $4, $5) RETURNING ",
        person_columns!(),
        ""
    ))
    .bind(id)
    .bind(handle)
    .bind(enc)
    .bind(index)
    .bind(created_by)
    .fetch_one(db)
    .await?;
    row.decrypt(keys)
}

/// Changes the display name (encrypted, with its blind index). Returns false if the person does
/// not exist.
pub async fn rename<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    blind: &BlindIndexKey,
    id: Uuid,
    display_name: &str,
) -> Result<bool> {
    let enc = seal_str(keys, TABLE, NAME_COLUMN, id, display_name)?;
    let index = blind.index(&normalize_name(display_name)).to_vec();
    let done =
        sqlx::query("UPDATE person SET display_name_enc = $2, name_index = $3 WHERE id = $1")
            .bind(id)
            .bind(enc)
            .bind(index)
            .execute(db)
            .await?;
    Ok(done.rows_affected() > 0)
}

pub async fn get_person<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    id: Uuid,
) -> Result<Option<Person>> {
    sqlx::query_as::<_, PersonRow>(concat!(
        "SELECT ",
        person_columns!(),
        " FROM person WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?
    .map(|r| r.decrypt(keys))
    .transpose()
}

pub async fn get_person_by_user_handle<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    handle: &[u8],
) -> Result<Option<Person>> {
    sqlx::query_as::<_, PersonRow>(concat!(
        "SELECT ",
        person_columns!(),
        " FROM person WHERE webauthn_user_handle = $1"
    ))
    .bind(handle)
    .fetch_optional(db)
    .await?
    .map(|r| r.decrypt(keys))
    .transpose()
}

/// Returns false if the person does not exist. Takes a pool or a transaction. Deactivating also ends all open sessions of the
/// person (they stay ended when the person is activated again) and removes their push
/// subscriptions (they opt in again after being activated).
pub async fn set_active<'e>(db: impl PgExecutor<'e>, id: Uuid, active: bool) -> Result<bool> {
    let done = sqlx::query(
        "WITH dropped AS (DELETE FROM push_subscription WHERE person_id = $1 AND NOT $2) \
         UPDATE person SET active = $2, \
         sessions_valid_after = CASE WHEN $2 THEN sessions_valid_after ELSE clock_timestamp() END \
         WHERE id = $1",
    )
    .bind(id)
    .bind(active)
    .execute(db)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Whether a session of `person_id` that signed in at `authenticated_at` with `passkey_id` may
/// still be used: the person is active, no revocation or deactivation happened since, and the
/// passkey belongs to the person and is not revoked.
pub async fn session_is_valid(
    pool: &PgPool,
    person_id: Uuid,
    passkey_id: Uuid,
    authenticated_at: DateTime<Utc>,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM person p JOIN passkey k ON k.person_id = p.id \
         WHERE p.id = $1 AND k.id = $2 AND p.active AND k.revoked_at IS NULL \
         AND p.sessions_valid_after <= $3)",
    )
    .bind(person_id)
    .bind(passkey_id)
    .bind(authenticated_at)
    .fetch_one(pool)
    .await?)
}

/// Whether the person exists and is active (no decryption needed).
pub async fn is_active<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<bool> {
    let active: Option<bool> = sqlx::query_scalar("SELECT active FROM person WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(active.unwrap_or(false))
}

/// When each of the given people was created (absent people are not in the map), without
/// decrypting anything. The person, not a role row: moving someone to another school replaces
/// the role rows, not the person.
pub async fn created_at(
    pool: &PgPool,
    person_ids: &[Uuid],
) -> Result<HashMap<Uuid, DateTime<Utc>>> {
    Ok(
        sqlx::query_as("SELECT id, created_at FROM person WHERE id = ANY($1)")
            .bind(person_ids)
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect(),
    )
}

/// The ids of the active employees of any of `site_ids`, without decrypting anything.
pub async fn ids_for_sites(pool: &PgPool, site_ids: &[Uuid]) -> Result<Vec<Uuid>> {
    if site_ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_scalar(
        "SELECT p.id FROM person p WHERE p.active AND p.id IN \
         (SELECT person_id FROM role_assignment WHERE role = 'employee' AND site_id = ANY($1))",
    )
    .bind(site_ids)
    .fetch_all(pool)
    .await?)
}

/// The ids among `ids` of people who are active, without decrypting anything.
pub async fn active_ids_among(pool: &PgPool, ids: &[Uuid]) -> Result<Vec<Uuid>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM person WHERE active AND id = ANY($1)")
            .bind(ids)
            .fetch_all(pool)
            .await?,
    )
}

/// Employees of any of `site_ids`, sorted by name.
pub async fn list_people_for_sites(
    pool: &PgPool,
    keys: &DataKeys,
    site_ids: &[Uuid],
) -> Result<Vec<Person>> {
    if site_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_as::<_, PersonRow>(
        "SELECT p.id, p.webauthn_user_handle, p.display_name_enc, p.active, p.created_at \
         FROM person p WHERE p.id IN \
         (SELECT person_id FROM role_assignment WHERE role = 'employee' AND site_id = ANY($1))",
    )
    .bind(site_ids)
    .fetch_all(pool)
    .await?;
    decrypt_sorted(rows, keys)
}

/// The given people (those that exist), sorted by name.
pub async fn list_people_by_ids(
    pool: &PgPool,
    keys: &DataKeys,
    ids: &[Uuid],
) -> Result<Vec<Person>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_as::<_, PersonRow>(concat!(
        "SELECT ",
        person_columns!(),
        " FROM person WHERE id = ANY($1)"
    ))
    .bind(ids)
    .fetch_all(pool)
    .await?;
    decrypt_sorted(rows, keys)
}

/// Display names of the given people, by id; people without a row are left out, and so is one whose
/// name cannot be decrypted (logged by id only), so one bad blob cannot break a whole page or run.
/// Meant for a page's worth of ids (the authors of a list). Never log the result.
pub async fn display_names<'e>(
    executor: impl PgExecutor<'e>,
    keys: &DataKeys,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, String>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query_as::<_, PersonRow>(concat!(
        "SELECT ",
        person_columns!(),
        " FROM person WHERE id = ANY($1)"
    ))
    .bind(ids)
    .fetch_all(executor)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let id = r.id;
            match r.decrypt(keys) {
                Ok(p) => Some((p.id, p.display_name)),
                Err(e) => {
                    tracing::warn!(person_id = %id, error = %e, "person name cannot be decrypted; skipped");
                    None
                }
            }
        })
        .collect())
}

pub async fn list_all_people(pool: &PgPool, keys: &DataKeys) -> Result<Vec<Person>> {
    let rows =
        sqlx::query_as::<_, PersonRow>(concat!("SELECT ", person_columns!(), " FROM person"))
            .fetch_all(pool)
            .await?;
    decrypt_sorted(rows, keys)
}

/// Stores a **confirmed** e-mail address (encrypted, `email_verified_at` filled in) and clears
/// the pending one; `None` removes both. Only the confirmation of a code (`email_verification`)
/// should call this. Fails with `NotFound` if the person does not exist. Callers write the audit
/// row, in the same transaction.
pub async fn set_email<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    id: Uuid,
    email: Option<&str>,
) -> Result<()> {
    let enc = email
        .map(|e| seal_str(keys, TABLE, EMAIL_COLUMN, id, e))
        .transpose()?;
    let done = sqlx::query(
        "UPDATE person SET email_enc = $2::bytea, \
         email_verified_at = CASE WHEN $2::bytea IS NULL THEN NULL ELSE now() END, \
         email_pending_enc = NULL WHERE id = $1",
    )
    .bind(id)
    .bind(enc)
    .execute(db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(super::RepoError::NotFound);
    }
    Ok(())
}

/// The decrypted **confirmed** e-mail address of a person, `None` when there is none or it was
/// never confirmed. Never log it.
pub async fn email_of<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    id: Uuid,
) -> Result<Option<String>> {
    let blob: Option<Option<Vec<u8>>> = sqlx::query_scalar(
        "SELECT email_enc FROM person WHERE id = $1 AND email_verified_at IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(db)
    .await?;
    blob.flatten()
        .map(|blob| open_str(keys, TABLE, EMAIL_COLUMN, id, &blob))
        .transpose()
        .map_err(Into::into)
}

/// Stores the address that waits for its code (encrypted) and clears the confirmed one, so the
/// old address is not used any more. Fails with `NotFound` if the person does not exist.
pub async fn set_pending_email<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    id: Uuid,
    email: &str,
) -> Result<()> {
    let enc = seal_str(keys, TABLE, PENDING_EMAIL_COLUMN, id, email)?;
    let done = sqlx::query(
        "UPDATE person SET email_pending_enc = $2, email_enc = NULL, email_verified_at = NULL \
         WHERE id = $1",
    )
    .bind(id)
    .bind(enc)
    .execute(db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(super::RepoError::NotFound);
    }
    Ok(())
}

/// The decrypted address that waits for its code, `None` when there is none.
pub async fn pending_email_of<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    id: Uuid,
) -> Result<Option<String>> {
    let blob: Option<Option<Vec<u8>>> =
        sqlx::query_scalar("SELECT email_pending_enc FROM person WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await?;
    blob.flatten()
        .map(|blob| open_str(keys, TABLE, PENDING_EMAIL_COLUMN, id, &blob))
        .transpose()
        .map_err(Into::into)
}

/// Blind index of a payroll number: trimmed and lowercased, with its own prefix so it can never
/// collide with a name index.
fn payroll_index(blind: &BlindIndexKey, number: &str) -> Vec<u8> {
    blind
        .index(&format!("payroll\u{1f}{}", number.trim().to_lowercase()))
        .to_vec()
}

/// Sets or clears (`None`) the payroll number, stored encrypted with a blind index. Returns
/// `false` without changing anything if another person already has that number (compared
/// case-insensitively); the caller must then abandon its transaction, since the database has
/// rejected a statement. Fails with `NotFound` if the person does not exist.
pub async fn set_payroll_number<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    blind: &BlindIndexKey,
    id: Uuid,
    number: Option<&str>,
) -> Result<bool> {
    let enc = number
        .map(|n| seal_str(keys, TABLE, PAYROLL_COLUMN, id, n.trim()))
        .transpose()?;
    let index = number.map(|n| payroll_index(blind, n));
    let result = sqlx::query(
        "UPDATE person SET payroll_number_enc = $2, payroll_number_index = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(enc)
    .bind(index)
    .execute(db)
    .await;
    match result {
        Ok(done) if done.rows_affected() == 0 => Err(super::RepoError::NotFound),
        Ok(_) => Ok(true),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// The decrypted payroll numbers of the given people (people without one are absent). Never log
/// the result.
pub async fn payroll_numbers<'e>(
    db: impl PgExecutor<'e>,
    keys: &DataKeys,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, String>> {
    let rows: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT id, payroll_number_enc FROM person \
         WHERE id = ANY($1) AND payroll_number_enc IS NOT NULL",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|(id, blob)| Ok((id, open_str(keys, TABLE, PAYROLL_COLUMN, id, &blob)?)))
        .collect()
}

/// The person with this payroll number, for API lookups.
pub async fn find_by_payroll_number<'e>(
    db: impl PgExecutor<'e>,
    blind: &BlindIndexKey,
    number: &str,
) -> Result<Option<Uuid>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM person WHERE payroll_number_index = $1")
            .bind(payroll_index(blind, number))
            .fetch_optional(db)
            .await?,
    )
}

/// Sets (`Some`) or clears (`None`) the person's contract type, an id so no encryption is needed.
/// The caller checks that the type exists and is active. Returns false if the person does not
/// exist; an unknown type is refused by the database.
pub async fn set_contract_type_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    contract_type_id: Option<Uuid>,
) -> Result<bool> {
    let done = sqlx::query("UPDATE person SET contract_type_id = $2 WHERE id = $1")
        .bind(id)
        .bind(contract_type_id)
        .execute(db)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// The contract type of the given people, also of a deactivated type (people without one are
/// absent).
pub async fn contract_type_ids<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Uuid>> {
    Ok(sqlx::query_as(
        "SELECT id, contract_type_id FROM person \
         WHERE id = ANY($1) AND contract_type_id IS NOT NULL",
    )
    .bind(ids)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect())
}

/// What [`delete_without_history`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    /// Something still refers to the person (registrations, corrections, messages, exports, ...):
    /// the transaction is aborted and the caller rolls back; nothing is deleted.
    HasHistory,
    NotFound,
}

/// Tables with rows that only exist because the person was set up: they go with the person.
/// Everything else that refers to a person is history, and the database refuses the delete.
const SETUP_DELETES: [&str; 9] = [
    "DELETE FROM role_assignment WHERE person_id = $1",
    "DELETE FROM enrollment_token WHERE person_id = $1",
    "DELETE FROM passkey WHERE person_id = $1",
    "DELETE FROM push_subscription WHERE person_id = $1",
    "DELETE FROM push_notice_sent WHERE person_id = $1",
    "DELETE FROM work_schedule WHERE person_id = $1",
    "DELETE FROM email_verification WHERE person_id = $1",
    "DELETE FROM person_steering_group WHERE person_id = $1",
    "DELETE FROM steering_group_manager WHERE person_id = $1",
];

/// Things that refer to a person without a foreign key: the audit trail they acted in, and the
/// payroll periods (exported, also per steering group, or validated and not reopened) of the sites
/// they are linked to that end on or after the day they were created: such a period may list them, with contract time.
const HAS_UNLINKED_HISTORY: &str = "\
    SELECT EXISTS (SELECT 1 FROM audit_log WHERE actor_id = $1) \
    OR EXISTS (\
        SELECT 1 FROM export_batch b JOIN person p ON p.id = $1 \
        WHERE b.period_to >= p.created_at::date \
          AND b.site_ids && ARRAY(SELECT site_id FROM role_assignment \
                                  WHERE person_id = $1 AND site_id IS NOT NULL)) \
    OR EXISTS (\
        SELECT 1 FROM export_batch b JOIN person p ON p.id = $1 \
        WHERE b.period_to >= p.created_at::date \
          AND b.steering_group_ids && ARRAY(SELECT steering_group_id FROM person_steering_group \
                                            WHERE person_id = $1 AND steering_group_id IS NOT NULL)) \
    OR EXISTS (\
        SELECT 1 FROM period_validation v JOIN person p ON p.id = $1 \
        WHERE v.reopened_at IS NULL AND v.period_end >= p.created_at::date \
          AND v.site_id IN (SELECT site_id FROM role_assignment \
                            WHERE person_id = $1 AND site_id IS NOT NULL))";

/// Deletes a person that has no history, with their setup rows (roles and site links,
/// enrollment tokens and codes, devices, push subscriptions, work schedule, e-mail check,
/// steering group links). The foreign keys are the guard: any other row that refers to the person makes the delete fail and
/// the answer is [`DeleteOutcome::HasHistory`], as it is for the unlinked history above. The transaction is then aborted: roll back.
pub async fn delete_without_history(conn: &mut PgConnection, id: Uuid) -> Result<DeleteOutcome> {
    let unlinked: bool = sqlx::query_scalar(HAS_UNLINKED_HISTORY)
        .bind(id)
        .fetch_one(&mut *conn)
        .await?;
    if unlinked {
        return Ok(DeleteOutcome::HasHistory);
    }
    for statement in SETUP_DELETES {
        let deleted = sqlx::query(statement).bind(id).execute(&mut *conn).await;
        match deleted {
            Ok(_) => {}
            // Deliberate guard: a table added later that refers to a person blocks the delete.
            Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => {
                return Ok(DeleteOutcome::HasHistory);
            }
            Err(e) => return Err(e.into()),
        }
    }
    match sqlx::query("DELETE FROM person WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
    {
        Ok(done) if done.rows_affected() > 0 => Ok(DeleteOutcome::Deleted),
        Ok(_) => Ok(DeleteOutcome::NotFound),
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => {
            Ok(DeleteOutcome::HasHistory)
        }
        Err(e) => Err(e.into()),
    }
}
