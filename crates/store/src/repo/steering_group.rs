//! Steering groups ("sturingsgroepen"): which school the hours of a day belong to for the payroll
//! processing, and the links of people to them. The groups are organisation configuration in
//! plaintext, not personal data. A link is versioned: it is valid from a date, so a change never
//! rewrites a past day. Deactivating a group keeps every link; only the caller decides that an
//! active group may be newly assigned. A manager can also be responsible for a group (see
//! [`managed_by`]): that counts as use too.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use domain::SteeringLink;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use super::{RepoError, Result};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SteeringGroup {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub active: bool,
    pub created_at: DateTime<Utc>,
}

/// What [`update`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Updated {
    Saved(SteeringGroup),
    /// The code differs and a link uses the group: nothing was changed.
    CodeInUse,
}

/// What [`delete_unused`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    /// A link still uses the group; nothing was deleted.
    InUse,
    NotFound,
}

macro_rules! columns {
    () => {
        "id, code, name, active, created_at"
    };
}

/// A violated code or name index says which value was taken; any other violation is an error.
fn taken(e: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(db) = &e
        && db.is_unique_violation()
    {
        match db.constraint() {
            Some("steering_group_code_idx") => return RepoError::Taken("code"),
            Some("steering_group_name_idx") => return RepoError::Taken("name"),
            _ => {}
        }
    }
    e.into()
}

/// The code is stored as given. `Taken("code")` or `Taken("name")` when another group has it
/// (compared without regard to case). The statement is aborted then: the caller rolls back.
pub async fn create<'e>(db: impl PgExecutor<'e>, code: &str, name: &str) -> Result<SteeringGroup> {
    sqlx::query_as(concat!(
        "INSERT INTO steering_group (code, name) VALUES ($1, $2) RETURNING ",
        columns!()
    ))
    .bind(code)
    .bind(name)
    .fetch_one(db)
    .await
    .map_err(taken)
}

/// Replaces code and name. `NotFound` when the group does not exist, `Taken(..)` when another
/// group has the code or the name, [`Updated::CodeInUse`] when the code changes while a link uses
/// the group.
///
/// What is guaranteed: the row is locked first (`FOR UPDATE`), and only then is the use of the
/// group read, in a statement of its own, so it sees every link that was committed before the
/// lock was granted. An assignment reads the group `FOR SHARE` (see [`get_for_share`]) and holds
/// that until it commits, so this update waits for it and then finds its link; an assignment that
/// starts after the lock waits for this transaction instead.
pub async fn update(conn: &mut PgConnection, id: Uuid, code: &str, name: &str) -> Result<Updated> {
    let current = get_for_update(&mut *conn, id)
        .await?
        .ok_or(RepoError::NotFound)?;
    if current.code != code && is_used(&mut *conn, id).await? {
        return Ok(Updated::CodeInUse);
    }
    let row: SteeringGroup = sqlx::query_as(concat!(
        "UPDATE steering_group SET code = $2, name = $3 WHERE id = $1 RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(code)
    .bind(name)
    .fetch_one(conn)
    .await
    .map_err(taken)?;
    Ok(Updated::Saved(row))
}

/// Whether a link or a manager uses the group.
async fn is_used(conn: &mut PgConnection, id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM person_steering_group WHERE steering_group_id = $1) \
             OR EXISTS (SELECT 1 FROM steering_group_manager WHERE steering_group_id = $1)",
    )
    .bind(id)
    .fetch_one(conn)
    .await?)
}

/// Like [`get`], but locks the row until the transaction ends: assignments (which hold it
/// `FOR SHARE`) wait for the caller, and the caller waits for them.
pub async fn get_for_update(conn: &mut PgConnection, id: Uuid) -> Result<Option<SteeringGroup>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM steering_group WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?)
}

pub async fn get<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<Option<SteeringGroup>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM steering_group WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// The group with this code, compared without regard to case.
pub async fn find_by_code<'e>(
    db: impl PgExecutor<'e>,
    code: &str,
) -> Result<Option<SteeringGroup>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM steering_group WHERE lower(code) = lower($1)"
    ))
    .bind(code)
    .fetch_optional(db)
    .await?)
}

/// Like [`get`], but holds a share lock on the row until the transaction ends, so a concurrent
/// deactivation, rename or delete waits for the caller's commit.
pub async fn get_for_share(conn: &mut PgConnection, id: Uuid) -> Result<Option<SteeringGroup>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM steering_group WHERE id = $1 FOR SHARE"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?)
}

/// Every group by code (without regard to case) and name, or only the active ones.
pub async fn list<'e>(db: impl PgExecutor<'e>, active_only: bool) -> Result<Vec<SteeringGroup>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM steering_group WHERE NOT $1 OR active ORDER BY lower(code), lower(name), id"
    ))
    .bind(active_only)
    .fetch_all(db)
    .await?)
}

/// Sets the flag. `None` when the group does not exist, `Some(false)` when it already had that
/// value (nothing changed), `Some(true)` when it changed.
pub async fn set_active<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    active: bool,
) -> Result<Option<bool>> {
    let (found, changed): (i64, i64) = sqlx::query_as(
        "WITH hit AS (SELECT id FROM steering_group WHERE id = $1), \
              upd AS (UPDATE steering_group SET active = $2 \
                      WHERE id = $1 AND active IS DISTINCT FROM $2 RETURNING id) \
         SELECT (SELECT count(*) FROM hit), (SELECT count(*) FROM upd)",
    )
    .bind(id)
    .bind(active)
    .fetch_one(db)
    .await?;
    Ok((found > 0).then_some(changed > 0))
}

/// The groups that at least one link or manager uses.
pub async fn used_ids<'e>(db: impl PgExecutor<'e>) -> Result<HashSet<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT steering_group_id FROM person_steering_group WHERE steering_group_id IS NOT NULL \
         UNION SELECT steering_group_id FROM steering_group_manager",
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .collect())
}

/// Deletes a group that no link or manager uses. After [`DeleteOutcome::InUse`] from a concurrent
/// assignment the statement may have failed inside a transaction: the caller rolls back.
pub async fn delete_unused(conn: &mut PgConnection, id: Uuid) -> Result<DeleteOutcome> {
    let done = sqlx::query(
        "DELETE FROM steering_group g WHERE g.id = $1 \
         AND NOT EXISTS (SELECT 1 FROM person_steering_group l WHERE l.steering_group_id = g.id) \
         AND NOT EXISTS (SELECT 1 FROM steering_group_manager m WHERE m.steering_group_id = g.id)",
    )
    .bind(id)
    .execute(&mut *conn)
    .await;
    match done {
        Ok(done) if done.rows_affected() > 0 => Ok(DeleteOutcome::Deleted),
        Ok(_) => Ok(if get(&mut *conn, id).await?.is_some() {
            DeleteOutcome::InUse
        } else {
            DeleteOutcome::NotFound
        }),
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => Ok(DeleteOutcome::InUse),
        Err(e) => Err(e.into()),
    }
}

/// The people that were ever linked to one of `group_ids`, at a site or as default, whatever the
/// start date, sorted. A person whose later link changed the group is still listed: the days
/// before that change may belong to the group.
pub async fn people_ever_in<'e>(db: impl PgExecutor<'e>, group_ids: &[Uuid]) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT person_id FROM person_steering_group \
         WHERE steering_group_id = ANY($1) ORDER BY person_id",
    )
    .bind(group_ids)
    .fetch_all(db)
    .await?)
}

/// The code and name of every group by id, deleted groups excepted.
pub async fn labels<'e>(db: impl PgExecutor<'e>) -> Result<HashMap<Uuid, (String, String)>> {
    let rows: Vec<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, code, name FROM steering_group")
            .fetch_all(db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, code, name)| (id, (code, name)))
        .collect())
}

/// The day from which the organisation uses steering groups: the earliest start of any link.
/// Days before it are outside the system (nothing was ever said about them); `None` while there
/// is no link at all.
pub async fn first_link_date<'e>(db: impl PgExecutor<'e>) -> Result<Option<NaiveDate>> {
    Ok(
        sqlx::query_scalar("SELECT min(valid_from) FROM person_steering_group")
            .fetch_one(db)
            .await?,
    )
}

/// The groups with these codes, compared without regard to case; `codes` are lower case.
pub async fn find_by_codes<'e>(
    db: impl PgExecutor<'e>,
    codes: &[String],
) -> Result<Vec<SteeringGroup>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM steering_group WHERE lower(code) = ANY($1)"
    ))
    .bind(codes)
    .fetch_all(db)
    .await?)
}

/// The groups the person is responsible for as a manager, by id. Whether the person still holds
/// the manager role is for the caller to check.
pub async fn managed_by<'e>(db: impl PgExecutor<'e>, person_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT steering_group_id FROM steering_group_manager \
         WHERE person_id = $1 ORDER BY steering_group_id",
    )
    .bind(person_id)
    .fetch_all(db)
    .await?)
}

/// Makes `group_ids` the groups the person is responsible for. Returns `(added, removed)`, both
/// sorted; nothing is written for what stays. `NotFound` when a group does not exist. The caller
/// checks the rules (role, active groups) first, in the same transaction; `by` is who changed it.
pub async fn set_managed(
    conn: &mut PgConnection,
    person_id: Uuid,
    group_ids: &[Uuid],
    by: Option<Uuid>,
) -> Result<(Vec<Uuid>, Vec<Uuid>)> {
    let current = managed_by(&mut *conn, person_id).await?;
    let mut wanted = group_ids.to_vec();
    wanted.sort();
    wanted.dedup();
    let added: Vec<Uuid> = wanted
        .iter()
        .copied()
        .filter(|id| !current.contains(id))
        .collect();
    let removed: Vec<Uuid> = current
        .iter()
        .copied()
        .filter(|id| !wanted.contains(id))
        .collect();
    sqlx::query(
        "DELETE FROM steering_group_manager WHERE person_id = $1 AND steering_group_id = ANY($2)",
    )
    .bind(person_id)
    .bind(&removed)
    .execute(&mut *conn)
    .await?;
    for id in &added {
        let done = sqlx::query(
            "INSERT INTO steering_group_manager (person_id, steering_group_id, created_by) \
             VALUES ($1, $2, $3)",
        )
        .bind(person_id)
        .bind(id)
        .bind(by)
        .execute(&mut *conn)
        .await;
        match done {
            Ok(_) => {}
            Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => {
                return Err(RepoError::NotFound);
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok((added, removed))
}

#[derive(sqlx::FromRow)]
struct LinkRow {
    person_id: Uuid,
    #[sqlx(flatten)]
    link: LinkFields,
}

#[derive(sqlx::FromRow)]
struct LinkFields {
    site_id: Option<Uuid>,
    steering_group_id: Option<Uuid>,
    valid_from: NaiveDate,
}

/// Every link of the given people, future ones included, oldest first. People without links are
/// absent.
pub async fn links_of<'e>(
    db: impl PgExecutor<'e>,
    person_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<SteeringLink>>> {
    let rows: Vec<LinkRow> = sqlx::query_as(
        "SELECT person_id, site_id, steering_group_id, valid_from FROM person_steering_group \
         WHERE person_id = ANY($1) ORDER BY person_id, valid_from, id",
    )
    .bind(person_ids)
    .fetch_all(db)
    .await?;
    let mut by_person: HashMap<Uuid, Vec<SteeringLink>> = HashMap::new();
    for row in rows {
        by_person
            .entry(row.person_id)
            .or_default()
            .push(SteeringLink {
                site_id: row.link.site_id,
                group_id: row.link.steering_group_id,
                valid_from: row.link.valid_from,
            });
    }
    Ok(by_person)
}

/// Sets the link of a person at `site` (`None`: the default) from `valid_from`: a new row, or the
/// row of the same (person, site, date) replaced. `group` `None` means "as the default" at a
/// site and "none" for the default. `NotFound` when the person, site or group does not exist. The
/// caller checks the rules (role, scope, open days, active group) first, in the same transaction;
/// `by` is the person who made the change, `None` for an API key.
pub async fn set_link(
    conn: &mut PgConnection,
    person_id: Uuid,
    site_id: Option<Uuid>,
    group: Option<Uuid>,
    valid_from: NaiveDate,
    by: Option<Uuid>,
) -> Result<()> {
    let done = sqlx::query(
        "INSERT INTO person_steering_group \
           (person_id, site_id, steering_group_id, valid_from, created_by) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT ON CONSTRAINT person_steering_group_version_key DO UPDATE SET \
           steering_group_id = EXCLUDED.steering_group_id, \
           created_by = EXCLUDED.created_by, created_at = now()",
    )
    .bind(person_id)
    .bind(site_id)
    .bind(group)
    .bind(valid_from)
    .bind(by)
    .execute(conn)
    .await;
    match done {
        Ok(_) => Ok(()),
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => Err(RepoError::NotFound),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use sqlx::PgPool;
    use uuid::Uuid;

    use super::*;
    use crate::repo::person;
    use crate::repo::site::{self, SiteInput, ZonePolicy};

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, day).unwrap()
    }

    async fn mk_person(pool: &PgPool) -> Uuid {
        let keys = (
            DataKeys::parse(&generate_key_line(1)).unwrap(),
            BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        );
        person::create_person(pool, &keys.0, &keys.1, "Jan Peeters", None)
            .await
            .unwrap()
            .id
    }

    async fn mk_site(pool: &PgPool, name: &str) -> Uuid {
        let keys = DataKeys::parse(&generate_key_line(1)).unwrap();
        let input = SiteInput {
            name: name.to_string(),
            address: None,
            lat: Some(51.0),
            lng: Some(4.0),
            radius_m: 120.0,
            break_minutes: 30,
            break_after_minutes: 360,
            zone_policy: ZonePolicy::Flag,
            active: true,
        };
        site::create_site(pool, &keys, &input).await.unwrap().id
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn code_and_name_are_unique_without_regard_to_case(pool: PgPool) {
        let a = create(&pool, "1234", "Basisschool Noord").await.unwrap();
        assert!(a.active);
        let err = create(&pool, "1234", "Andere").await.unwrap_err();
        assert!(matches!(err, RepoError::Taken("code")), "{err:?}");
        let err = create(&pool, "5678", "basisschool noord")
            .await
            .unwrap_err();
        assert!(matches!(err, RepoError::Taken("name")), "{err:?}");
        let b = create(&pool, "AB-12", "Basisschool Zuid").await.unwrap();
        let err = create(&pool, "ab-12", "Derde").await.unwrap_err();
        assert!(matches!(err, RepoError::Taken("code")), "{err:?}");
        assert_eq!(
            list(&pool, false).await.unwrap(),
            vec![a.clone(), b.clone()]
        );
        assert!(get(&pool, Uuid::new_v4()).await.unwrap().is_none());

        assert_eq!(set_active(&pool, b.id, false).await.unwrap(), Some(true));
        // Nothing changes when it already is so, and an unknown group is `None`.
        assert_eq!(set_active(&pool, b.id, false).await.unwrap(), Some(false));
        assert_eq!(set_active(&pool, Uuid::new_v4(), true).await.unwrap(), None);
        assert_eq!(list(&pool, true).await.unwrap(), vec![a]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_database_refuses_a_bad_code(pool: PgPool) {
        let too_long = "1".repeat(21);
        for bad in ["", "-1", "12 a", "12_a", "é1", too_long.as_str(), "a\n"] {
            assert!(create(&pool, bad, "Naam").await.is_err(), "{bad:?}");
        }
        assert!(create(&pool, &"1".repeat(20), "Naam").await.is_ok());
        assert!(create(&pool, "a-B-1", "").await.is_err());
        assert!(create(&pool, "x", &"n".repeat(101)).await.is_err());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_used_code_cannot_change_but_the_name_can(pool: PgPool) {
        let g = create(&pool, "1234", "Basisschool Noord").await.unwrap();
        let other = create(&pool, "5678", "Basisschool Zuid").await.unwrap();
        let p = mk_person(&pool).await;
        let mut conn = pool.acquire().await.unwrap();

        // Unused: the code may change.
        let Updated::Saved(changed) = update(&mut conn, g.id, "1235", "Basisschool Noord")
            .await
            .unwrap()
        else {
            panic!("an unused code changes");
        };
        assert_eq!(changed.code, "1235");
        assert!(matches!(
            update(&mut conn, g.id, "5678", "x").await.unwrap_err(),
            RepoError::Taken("code")
        ));
        assert!(matches!(
            update(&mut conn, g.id, "1235", "basisschool zuid")
                .await
                .unwrap_err(),
            RepoError::Taken("name")
        ));
        assert!(matches!(
            update(&mut conn, Uuid::new_v4(), "1", "x")
                .await
                .unwrap_err(),
            RepoError::NotFound
        ));

        set_link(&mut conn, p, None, Some(g.id), d(1), Some(p))
            .await
            .unwrap();
        assert_eq!(
            update(&mut conn, g.id, "9999", "Basisschool Noord")
                .await
                .unwrap(),
            Updated::CodeInUse
        );
        let Updated::Saved(renamed) = update(&mut conn, g.id, "1235", "Noord").await.unwrap()
        else {
            panic!("the name of a used group changes");
        };
        assert_eq!(
            (renamed.code.as_str(), renamed.name.as_str()),
            ("1235", "Noord")
        );
        assert_eq!(used_ids(&pool).await.unwrap(), [g.id].into_iter().collect());

        // Delete only while unused.
        assert_eq!(
            delete_unused(&mut conn, g.id).await.unwrap(),
            DeleteOutcome::InUse
        );
        assert_eq!(
            delete_unused(&mut conn, other.id).await.unwrap(),
            DeleteOutcome::Deleted
        );
        assert_eq!(
            delete_unused(&mut conn, other.id).await.unwrap(),
            DeleteOutcome::NotFound
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_database_keeps_a_used_group(pool: PgPool) {
        let g = create(&pool, "1234", "Noord").await.unwrap();
        let p = mk_person(&pool).await;
        let mut conn = pool.acquire().await.unwrap();
        set_link(&mut conn, p, None, Some(g.id), d(1), Some(p))
            .await
            .unwrap();
        // The second guard: the foreign key refuses a plain delete.
        let err = sqlx::query("DELETE FROM steering_group WHERE id = $1")
            .bind(g.id)
            .execute(&pool)
            .await
            .unwrap_err();
        assert!(err.as_database_error().unwrap().is_foreign_key_violation());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn links_are_versioned_and_the_same_day_replaces(pool: PgPool) {
        let g1 = create(&pool, "1", "Een").await.unwrap();
        let g2 = create(&pool, "2", "Twee").await.unwrap();
        let p = mk_person(&pool).await;
        let s = mk_site(&pool, "Campus Noord").await;
        let mut conn = pool.acquire().await.unwrap();

        set_link(&mut conn, p, None, Some(g1.id), d(1), Some(p))
            .await
            .unwrap();
        set_link(&mut conn, p, Some(s), Some(g2.id), d(1), Some(p))
            .await
            .unwrap();
        set_link(&mut conn, p, None, Some(g2.id), d(10), Some(p))
            .await
            .unwrap();
        // The same (person, site, date) replaces, also for the default (site NULL).
        set_link(&mut conn, p, None, None, d(10), Some(p))
            .await
            .unwrap();
        set_link(&mut conn, p, Some(s), None, d(1), Some(p))
            .await
            .unwrap();

        let links = links_of(&pool, &[p]).await.unwrap().remove(&p).unwrap();
        assert_eq!(links.len(), 3);
        assert!(links.contains(&SteeringLink {
            site_id: None,
            group_id: Some(g1.id),
            valid_from: d(1)
        }));
        assert!(links.contains(&SteeringLink {
            site_id: None,
            group_id: None,
            valid_from: d(10)
        }));
        assert!(links.contains(&SteeringLink {
            site_id: Some(s),
            group_id: None,
            valid_from: d(1)
        }));
        assert!(links_of(&pool, &[Uuid::new_v4()]).await.unwrap().is_empty());

        // Unknown person, site or group: not found.
        for (person, site, group) in [
            (Uuid::new_v4(), None, None),
            (p, Some(Uuid::new_v4()), None),
            (p, None, Some(Uuid::new_v4())),
        ] {
            let mut tx = pool.begin().await.unwrap();
            let err = set_link(&mut tx, person, site, group, d(2), Some(p))
                .await
                .unwrap_err();
            assert!(matches!(err, RepoError::NotFound), "{err:?}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_person_with_links_is_deleted_with_them_unless_they_made_one(pool: PgPool) {
        let g = create(&pool, "1234", "Noord").await.unwrap();
        let (set_up, maker) = (mk_person(&pool).await, mk_person(&pool).await);
        let mut conn = pool.acquire().await.unwrap();
        set_link(&mut conn, set_up, None, Some(g.id), d(1), Some(maker))
            .await
            .unwrap();
        // The links of the person go with them.
        assert_eq!(
            person::delete_without_history(&mut conn, set_up)
                .await
                .unwrap(),
            person::DeleteOutcome::Deleted
        );
        assert!(links_of(&pool, &[set_up]).await.unwrap().is_empty());
        // Someone who made a link is part of its history.
        let other = mk_person(&pool).await;
        set_link(&mut conn, other, None, Some(g.id), d(1), Some(maker))
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(
            person::delete_without_history(&mut tx, maker)
                .await
                .unwrap(),
            person::DeleteOutcome::HasHistory
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn labels_name_the_groups_and_the_first_link_date_is_the_earliest_start(pool: PgPool) {
        let north = create(&pool, "1111", "Basisschool Noord").await.unwrap();
        create(&pool, "AB-2", "Basisschool Zuid").await.unwrap();
        let (jan, els) = (mk_person(&pool).await, mk_person(&pool).await);
        let mut conn = pool.acquire().await.unwrap();
        // No link yet: nothing is in use.
        assert_eq!(first_link_date(&pool).await.unwrap(), None);
        // Even a link that says "none" starts the system; a group without links does not.
        set_link(&mut conn, els, None, None, d(9), None)
            .await
            .unwrap();
        set_link(&mut conn, jan, None, Some(north.id), d(4), None)
            .await
            .unwrap();
        assert_eq!(first_link_date(&pool).await.unwrap(), Some(d(4)));

        let labels = labels(&pool).await.unwrap();
        assert_eq!(labels.len(), 2);
        assert_eq!(
            labels[&north.id],
            ("1111".to_string(), "Basisschool Noord".to_string())
        );
        let found = find_by_codes(&pool, &["ab-2".to_string(), "9".to_string()])
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, "AB-2");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_group_with_a_manager_is_in_use_and_the_set_is_replaced(pool: PgPool) {
        let (one, two) = (
            create(&pool, "1", "Een").await.unwrap(),
            create(&pool, "2", "Twee").await.unwrap(),
        );
        let (m, by) = (mk_person(&pool).await, mk_person(&pool).await);
        let mut conn = pool.acquire().await.unwrap();
        let (added, removed) = set_managed(&mut conn, m, &[two.id, one.id, one.id], Some(by))
            .await
            .unwrap();
        assert_eq!((added.len(), removed.len()), (2, 0));
        let (added, removed) = set_managed(&mut conn, m, &[two.id], Some(by))
            .await
            .unwrap();
        assert_eq!((added, removed), (vec![], vec![one.id]));
        assert_eq!(managed_by(&pool, m).await.unwrap(), vec![two.id]);
        // In use for the used list, the code and the delete; the other group is free.
        assert_eq!(
            used_ids(&pool).await.unwrap(),
            [two.id].into_iter().collect()
        );
        assert_eq!(
            delete_unused(&mut conn, two.id).await.unwrap(),
            DeleteOutcome::InUse
        );
        assert!(matches!(
            update(&mut conn, two.id, "9", "Twee").await.unwrap(),
            Updated::CodeInUse
        ));
        assert_eq!(
            delete_unused(&mut conn, one.id).await.unwrap(),
            DeleteOutcome::Deleted
        );
        let mut tx = pool.begin().await.unwrap();
        let err = set_managed(&mut tx, m, &[Uuid::new_v4()], None)
            .await
            .unwrap_err();
        assert!(matches!(err, RepoError::NotFound), "{err:?}");
        // The rows go with the person; whoever made one is history.
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(
            person::delete_without_history(&mut tx, by).await.unwrap(),
            person::DeleteOutcome::HasHistory
        );
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(
            person::delete_without_history(&mut tx, m).await.unwrap(),
            person::DeleteOutcome::Deleted
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_code_cannot_change_under_a_link_that_is_being_made(pool: PgPool) {
        let g = create(&pool, "1234", "Noord").await.unwrap();
        let p = mk_person(&pool).await;
        // An assignment: reads the group under a share lock and inserts the link, not yet
        // committed.
        let mut assign = pool.begin().await.unwrap();
        get_for_share(&mut assign, g.id).await.unwrap().unwrap();
        set_link(&mut assign, p, None, Some(g.id), d(1), Some(p))
            .await
            .unwrap();
        // The code change waits for it.
        let other = pool.clone();
        let change = tokio::spawn(async move {
            let mut conn = other.acquire().await.unwrap();
            update(&mut conn, g.id, "9999", "Noord").await.unwrap()
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!change.is_finished(), "the change waits for the assignment");
        assign.commit().await.unwrap();
        assert_eq!(change.await.unwrap(), Updated::CodeInUse);
        assert_eq!(get(&pool, g.id).await.unwrap().unwrap().code, "1234");
    }
}
