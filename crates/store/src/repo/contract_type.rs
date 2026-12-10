//! Contract types (lastenboek 6.7): what kind of contract a person has, for example
//! "Contractueel", "Flexi-job" or "Student". The list differs per organisation, so it is
//! configuration in plaintext, not personal data. Deactivating a type keeps every assignment;
//! only the caller decides that an active type may be assigned.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use super::{RepoError, Result};

/// Longest code, in characters. Letters, digits, `_` and `-` only (database CHECK).
pub const CODE_MAX_CHARS: usize = 20;
/// Longest label, in characters (database CHECK).
pub const LABEL_MAX_CHARS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ContractType {
    pub id: Uuid,
    pub code: String,
    pub label: String,
    /// Whether people of this type clock in and out.
    pub clocks: bool,
    /// Whether their extra hours count as overtime.
    pub accrues_overtime: bool,
    pub active: bool,
    pub created_at: DateTime<Utc>,
}

macro_rules! columns {
    () => {
        "id, code, label, clocks, accrues_overtime, active, created_at"
    };
}

/// The code is stored as given. `Taken("code")` when another type has it (compared without
/// regard to case).
pub async fn create<'e>(
    db: impl PgExecutor<'e>,
    code: &str,
    label: &str,
    clocks: bool,
    accrues_overtime: bool,
) -> Result<ContractType> {
    let row = sqlx::query_as(concat!(
        "INSERT INTO contract_type (code, label, clocks, accrues_overtime) \
         VALUES ($1, $2, $3, $4) RETURNING ",
        columns!(),
        ""
    ))
    .bind(code)
    .bind(label)
    .bind(clocks)
    .bind(accrues_overtime)
    .fetch_one(db)
    .await;
    match row {
        Ok(row) => Ok(row),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(RepoError::Taken("code")),
        Err(e) => Err(e.into()),
    }
}

/// Replaces code, label and flags. `NotFound` when the type does not exist, `Taken("code")` when another
/// type has that code.
pub async fn update<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    code: &str,
    label: &str,
    clocks: bool,
    accrues_overtime: bool,
) -> Result<ContractType> {
    let row = sqlx::query_as(concat!(
        "UPDATE contract_type SET code = $2, label = $3, clocks = $4, accrues_overtime = $5 \
         WHERE id = $1 RETURNING ",
        columns!(),
        ""
    ))
    .bind(id)
    .bind(code)
    .bind(label)
    .bind(clocks)
    .bind(accrues_overtime)
    .fetch_optional(db)
    .await;
    match row {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(RepoError::NotFound),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(RepoError::Taken("code")),
        Err(e) => Err(e.into()),
    }
}

pub async fn get<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<Option<ContractType>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM contract_type WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// Like [`get`], but holds a share lock on the row until the transaction ends, so a concurrent
/// deactivation waits for the caller's commit (like `site::get_site_for_share`).
pub async fn get_for_share(conn: &mut PgConnection, id: Uuid) -> Result<Option<ContractType>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM contract_type WHERE id = $1 FOR SHARE"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?)
}

/// Every type by label (without regard to case) and code, or only the active ones.
pub async fn list<'e>(db: impl PgExecutor<'e>, active_only: bool) -> Result<Vec<ContractType>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM contract_type WHERE NOT $1 OR active ORDER BY lower(label), lower(code), id"
    ))
    .bind(active_only)
    .fetch_all(db)
    .await?)
}

/// Returns false if the type does not exist.
pub async fn set_active<'e>(db: impl PgExecutor<'e>, id: Uuid, active: bool) -> Result<bool> {
    let done = sqlx::query("UPDATE contract_type SET active = $2 WHERE id = $1")
        .bind(id)
        .bind(active)
        .execute(db)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// The code of each person's contract type, also of a deactivated one (people without a type are
/// absent). Used by the export and the API.
pub async fn codes_for<'e>(
    db: impl PgExecutor<'e>,
    person_ids: &[Uuid],
) -> Result<HashMap<Uuid, String>> {
    Ok(sqlx::query_as(
        "SELECT p.id, ct.code FROM person p \
         JOIN contract_type ct ON ct.id = p.contract_type_id WHERE p.id = ANY($1)",
    )
    .bind(person_ids)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use sqlx::{PgConnection, PgPool};
    use uuid::Uuid;

    use super::{codes_for, create, get, get_for_share, list, set_active, update};
    use crate::repo::person;
    use crate::repo::{RepoError, Result};

    async fn deactivate(
        conn: &mut PgConnection,
        id: Uuid,
    ) -> std::result::Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
        sqlx::query("UPDATE contract_type SET active = false WHERE id = $1")
            .bind(id)
            .execute(conn)
            .await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn code_is_unique_without_regard_to_case(pool: PgPool) {
        let a = create(&pool, "Contractueel", "Contractueel", true, true)
            .await
            .unwrap();
        assert!(a.active);
        let err = create(&pool, "contractueel", "Tweede", true, true)
            .await
            .unwrap_err();
        assert!(matches!(err, RepoError::Taken("code")), "{err:?}");
        let b = create(&pool, "Flexi_job", "Flexi-job", true, true)
            .await
            .unwrap();
        assert_eq!(
            list(&pool, false).await.unwrap(),
            vec![a.clone(), b.clone()]
        );

        let changed = update(
            &pool,
            a.id,
            "Contractueel",
            "Contractueel statutair",
            true,
            true,
        )
        .await
        .unwrap();
        assert_eq!(
            (changed.code.as_str(), changed.label.as_str()),
            ("Contractueel", "Contractueel statutair")
        );
        let err = update(&pool, a.id, "FLEXI_JOB", "x", true, true)
            .await
            .unwrap_err();
        assert!(matches!(err, RepoError::Taken("code")), "{err:?}");
        let err = update(&pool, Uuid::new_v4(), "x", "y", true, true)
            .await
            .unwrap_err();
        assert!(matches!(err, RepoError::NotFound), "{err:?}");
        assert_eq!(get(&pool, b.id).await.unwrap(), Some(b.clone()));
        assert!(get(&pool, Uuid::new_v4()).await.unwrap().is_none());

        assert!(set_active(&pool, b.id, false).await.unwrap());
        assert!(!set_active(&pool, Uuid::new_v4(), true).await.unwrap());
        assert_eq!(list(&pool, true).await.unwrap(), vec![changed]);
        assert_eq!(list(&pool, false).await.unwrap().len(), 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn flags_default_to_on_and_are_replaced_by_update(pool: PgPool) {
        let kept = create(&pool, "student", "Student", true, true)
            .await
            .unwrap();
        assert!(kept.clocks && kept.accrues_overtime);
        let plain = create(&pool, "volunteer", "Volunteer", false, false)
            .await
            .unwrap();
        assert!(!plain.clocks && !plain.accrues_overtime);
        let changed = update(&pool, kept.id, "student", "Student", true, false)
            .await
            .unwrap();
        assert!(changed.clocks && !changed.accrues_overtime);
        assert_eq!(get(&pool, kept.id).await.unwrap(), Some(changed));
        let defaults: (bool, bool) = sqlx::query_as(
            "INSERT INTO contract_type (code, label) VALUES ('x', 'X') \
             RETURNING clocks, accrues_overtime",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(defaults, (true, true));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deactivating_a_type_keeps_the_assignments(pool: PgPool) {
        let k = (
            DataKeys::parse(&generate_key_line(1)).unwrap(),
            BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        );
        let p = person::create_person(&pool, &k.0, &k.1, "Jan Peeters", None)
            .await
            .unwrap();
        let t = create(&pool, "student", "Student", true, true)
            .await
            .unwrap();
        assert!(
            person::contract_type_ids(&pool, &[p.id])
                .await
                .unwrap()
                .is_empty()
        );

        assert!(
            person::set_contract_type_id(&pool, p.id, Some(t.id))
                .await
                .unwrap()
        );
        set_active(&pool, t.id, false).await.unwrap();
        let kept: HashMap<Uuid, Uuid> = [(p.id, t.id)].into_iter().collect();
        assert_eq!(
            person::contract_type_ids(&pool, &[p.id]).await.unwrap(),
            kept
        );
        assert_eq!(codes_for(&pool, &[p.id]).await.unwrap()[&p.id], "student");

        // An unknown type is refused by the database; clearing always works.
        assert!(
            person::set_contract_type_id(&pool, p.id, Some(Uuid::new_v4()))
                .await
                .is_err()
        );
        assert!(
            person::set_contract_type_id(&pool, p.id, None)
                .await
                .unwrap()
        );
        assert!(
            person::contract_type_ids(&pool, &[p.id])
                .await
                .unwrap()
                .is_empty()
        );
        assert!(codes_for(&pool, &[p.id]).await.unwrap().is_empty());
        let unknown: Result<bool> = person::set_contract_type_id(&pool, Uuid::new_v4(), None).await;
        assert!(!unknown.unwrap());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_share_lock_keeps_a_type_as_it_is_until_the_transaction_ends(pool: PgPool) {
        let t = create(&pool, "student", "Student", true, true)
            .await
            .unwrap();
        // An assignment reads the type under a share lock, in its own transaction.
        let mut assign = pool.begin().await.unwrap();
        assert_eq!(
            get_for_share(&mut assign, t.id).await.unwrap(),
            Some(t.clone())
        );
        assert!(
            get_for_share(&mut assign, Uuid::new_v4())
                .await
                .unwrap()
                .is_none()
        );
        // A concurrent deactivation has to wait for it.
        let mut other = pool.acquire().await.unwrap();
        sqlx::query("SET lock_timeout = '200ms'")
            .execute(&mut *other)
            .await
            .unwrap();
        let err = deactivate(&mut other, t.id).await.unwrap_err();
        let code = err
            .as_database_error()
            .and_then(|e| e.code().map(|c| c.into_owned()))
            .unwrap_or_default();
        assert_eq!(code, "55P03", "{err}");
        assert!(get(&pool, t.id).await.unwrap().unwrap().active);
        // Until the assignment commits: then the deactivation goes through.
        assign.commit().await.unwrap();
        deactivate(&mut other, t.id).await.unwrap();
        assert!(!get(&pool, t.id).await.unwrap().unwrap().active);
    }
}
