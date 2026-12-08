//! Web Push subscriptions and the record of which notice went to whom on which day.
//!
//! The endpoint (a capability URL of the push service) and the keys are personal data: stored
//! encrypted, bound to their row. `endpoint_hash`, an HMAC with the blind index key, finds the row
//! of a browser that subscribes again without storing the endpoint. Nothing here logs an endpoint.

use std::collections::HashMap;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use crypto::{Aad, BlindIndexKey, DataKeys, Encrypted};
use serde::{Deserialize, Serialize};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::{RepoError, Result};
use crate::crypto_ext::{open_str, seal_str};

const TABLE: &str = "push_subscription";
const ENDPOINT_COLUMN: &str = "endpoint";
const KEYS_COLUMN: &str = "keys";

/// A person keeps at most this many subscriptions (browsers); the oldest are dropped.
pub const MAX_PER_PERSON: i64 = 10;
/// A subscription that failed this many sends in a row, without one success between, is dropped.
pub const MAX_FAILURES: i32 = 10;
/// How long a record of a sent notice is kept, in days.
pub const NOTICE_RETENTION_DAYS: i64 = 90;

/// The two keys of a subscription (base64url, as the browser reports them).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct SubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

impl std::fmt::Debug for SubscriptionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubscriptionKeys").finish_non_exhaustive()
    }
}

/// A subscription with its secrets decrypted. Never log it.
pub struct Subscription {
    pub id: Uuid,
    pub endpoint: String,
    pub keys: SubscriptionKeys,
}

/// Blind index of an endpoint, with its own prefix so it can never collide with another index.
fn endpoint_hash(blind: &BlindIndexKey, endpoint: &str) -> Vec<u8> {
    blind
        .index(&format!("push-endpoint\u{1f}{endpoint}"))
        .to_vec()
}

fn seal_keys(keys: &DataKeys, id: Uuid, value: &SubscriptionKeys) -> Result<Vec<u8>> {
    let aad = Aad::new(TABLE, KEYS_COLUMN, id)?;
    Ok(Encrypted::seal(keys, value, &aad)?.into_bytes())
}

/// Stores a subscription for `person_id`. The same browser again (same endpoint) updates its
/// keys and moves to this person (somebody else signed in on that browser), with the failure
/// count reset. A new one that goes over [`MAX_PER_PERSON`] drops the person's oldest.
pub async fn subscribe(
    pool: &PgPool,
    keys: &DataKeys,
    blind: &BlindIndexKey,
    person_id: Uuid,
    endpoint: &str,
    sub_keys: &SubscriptionKeys,
) -> Result<()> {
    let hash = endpoint_hash(blind, endpoint);
    // A concurrent subscribe of the same endpoint can win the insert: look again once.
    for _ in 0..2 {
        let mut tx = pool.begin().await?;
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM push_subscription WHERE endpoint_hash = $1 FOR UPDATE",
        )
        .bind(&hash)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = existing {
            // Subscribing again counts as new: it is the newest of the person it moves to.
            sqlx::query(
                "UPDATE push_subscription SET person_id = $2, keys_enc = $3, failed_count = 0, \
                 created_at = now() WHERE id = $1",
            )
            .bind(id)
            .bind(person_id)
            .bind(seal_keys(keys, id, sub_keys)?)
            .execute(&mut *tx)
            .await?;
            drop_over_cap(&mut tx, person_id).await?;
            tx.commit().await?;
            return Ok(());
        }
        let id = Uuid::new_v4();
        let inserted = sqlx::query(
            "INSERT INTO push_subscription (id, person_id, endpoint_enc, keys_enc, endpoint_hash) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (endpoint_hash) DO NOTHING",
        )
        .bind(id)
        .bind(person_id)
        .bind(seal_str(keys, TABLE, ENDPOINT_COLUMN, id, endpoint)?)
        .bind(seal_keys(keys, id, sub_keys)?)
        .bind(&hash)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 0 {
            tx.rollback().await?;
            continue;
        }
        drop_over_cap(&mut tx, person_id).await?;
        tx.commit().await?;
        return Ok(());
    }
    Err(RepoError::Taken("push_subscription"))
}

/// Drops the person's oldest subscriptions beyond [`MAX_PER_PERSON`].
async fn drop_over_cap(tx: &mut sqlx::PgConnection, person_id: Uuid) -> Result<()> {
    sqlx::query(
        "DELETE FROM push_subscription WHERE id IN ( \
             SELECT id FROM push_subscription WHERE person_id = $1 \
             ORDER BY created_at DESC, id OFFSET $2)",
    )
    .bind(person_id)
    .bind(MAX_PER_PERSON)
    .execute(tx)
    .await?;
    Ok(())
}

/// Removes the subscription with this endpoint when it belongs to `person_id`. Returns whether
/// one was removed: somebody else's endpoint is left alone.
pub async fn unsubscribe<'e>(
    db: impl PgExecutor<'e>,
    blind: &BlindIndexKey,
    person_id: Uuid,
    endpoint: &str,
) -> Result<bool> {
    let done =
        sqlx::query("DELETE FROM push_subscription WHERE endpoint_hash = $1 AND person_id = $2")
            .bind(endpoint_hash(blind, endpoint))
            .bind(person_id)
            .execute(db)
            .await?;
    Ok(done.rows_affected() > 0)
}

/// Whether the person has at least one subscription.
pub async fn has_any<'e>(db: impl PgExecutor<'e>, person_id: Uuid) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM push_subscription WHERE person_id = $1)")
            .bind(person_id)
            .fetch_one(db)
            .await?,
    )
}

/// The person's subscriptions, decrypted, oldest first. One that cannot be decrypted (for
/// example after its key version was retired) is useless for good: it is deleted, logged by id.
pub async fn of_person(
    pool: &PgPool,
    keys: &DataKeys,
    person_id: Uuid,
) -> Result<Vec<Subscription>> {
    let rows: Vec<(Uuid, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT id, endpoint_enc, keys_enc FROM push_subscription \
         WHERE person_id = $1 ORDER BY created_at, id",
    )
    .bind(person_id)
    .fetch_all(pool)
    .await?;
    let mut opened = Vec::with_capacity(rows.len());
    let mut unreadable = Vec::new();
    for (id, endpoint_enc, keys_enc) in rows {
        match open_subscription(keys, id, &endpoint_enc, keys_enc) {
            Ok(subscription) => opened.push(subscription),
            // A key version missing from the key file is an operator mistake, not a broken row:
            // keep the row so restoring the key brings it back.
            Err(e @ crypto::CryptoError::UnknownKeyVersion(_)) => {
                tracing::error!(subscription_id = %id, error = %e, "push subscription sealed with a key that is not loaded; kept");
            }
            Err(e) => {
                tracing::warn!(subscription_id = %id, error = %e, "push subscription cannot be decrypted; deleted");
                unreadable.push(id);
            }
        }
    }
    if !unreadable.is_empty() {
        sqlx::query("DELETE FROM push_subscription WHERE id = ANY($1)")
            .bind(&unreadable)
            .execute(pool)
            .await?;
    }
    Ok(opened)
}

fn open_subscription(
    keys: &DataKeys,
    id: Uuid,
    endpoint_enc: &[u8],
    keys_enc: Vec<u8>,
) -> std::result::Result<Subscription, crypto::CryptoError> {
    let endpoint = open_str(keys, TABLE, ENDPOINT_COLUMN, id, endpoint_enc)?;
    let aad = Aad::new(TABLE, KEYS_COLUMN, id)?;
    let sub_keys = Encrypted::<SubscriptionKeys>::from_bytes(keys_enc).open(keys, &aad)?;
    Ok(Subscription {
        id,
        endpoint,
        keys: sub_keys,
    })
}

/// Removes one subscription (the push service said it is gone).
pub async fn delete<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM push_subscription WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Records a send that the push service accepted.
pub async fn record_success<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE push_subscription SET last_success_at = now(), failed_count = 0 WHERE id = $1",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Records a failed send. A subscription that failed [`MAX_FAILURES`] times in a row is removed.
/// Returns whether it was removed.
pub async fn record_failure(pool: &PgPool, id: Uuid) -> Result<bool> {
    let count: Option<i32> = sqlx::query_scalar(
        "UPDATE push_subscription SET failed_count = failed_count + 1 WHERE id = $1 \
         RETURNING failed_count",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    if count.is_some_and(|n| n >= MAX_FAILURES) {
        delete(pool, id).await?;
        return Ok(true);
    }
    Ok(false)
}

/// Which channels a run can use, see [`reachable_people`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Channels {
    /// Web Push is configured: a person with a subscription can be reached.
    pub push: bool,
    /// The e-mail channel is on: a person with an e-mail address can be reached when Web Push
    /// does not reach them (no subscription, or push off).
    pub email: bool,
}

/// SQL: whether the person `$p` can be reached (an address counts only once confirmed), with `$1` = push and `$2` = e-mail of [`Channels`].
/// One definition for every recipient query, so push and e-mail never disagree about who is
/// reachable.
macro_rules! reachable {
    ($p:literal) => {
        concat!(
            "(($1 AND EXISTS (SELECT 1 FROM push_subscription s WHERE s.person_id = ",
            $p,
            ".id)) OR ($2 AND ",
            $p,
            ".email_enc IS NOT NULL AND ",
            $p,
            ".email_verified_at IS NOT NULL))"
        )
    };
}

/// The active people a notice can reach: they have a subscription, or (e-mail on) a confirmed address.
pub async fn reachable_people<'e>(
    db: impl PgExecutor<'e>,
    channels: Channels,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT p.id FROM person p WHERE p.active AND ",
        reachable!("p")
    ))
    .bind(channels.push)
    .bind(channels.email)
    .fetch_all(db)
    .await?)
}

/// The active people who manage a site and can be reached, as `(person, site)` pairs (one per
/// managed site).
pub async fn reachable_managers<'e>(
    db: impl PgExecutor<'e>,
    channels: Channels,
) -> Result<Vec<(Uuid, Uuid)>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ra.person_id, ra.site_id FROM role_assignment ra \
         JOIN person p ON p.id = ra.person_id \
         WHERE ra.role = 'manager' AND ra.site_id IS NOT NULL AND p.active AND ",
        reachable!("p"),
        " ORDER BY ra.person_id, ra.site_id"
    ))
    .bind(channels.push)
    .bind(channels.email)
    .fetch_all(db)
    .await?)
}

/// The active HR members who can be reached.
pub async fn reachable_hr<'e>(db: impl PgExecutor<'e>, channels: Channels) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT p.id FROM person p WHERE p.active \
         AND EXISTS (SELECT 1 FROM role_assignment ra WHERE ra.person_id = p.id AND ra.role = 'hr') \
         AND ",
        reachable!("p"),
        " ORDER BY p.id"
    ))
    .bind(channels.push)
    .bind(channels.email)
    .fetch_all(db)
    .await?)
}

/// Claims the notice `kind` for the `(person, event)` pairs that are not claimed yet, at most
/// `limit` of them (in a fixed order), in one statement, and returns the pairs claimed: the caller
/// sends exactly those. Pairs claimed before (also by another instance) do not count against the
/// limit, so old pairs never starve new ones.
pub async fn claim_event_notices<'e>(
    db: impl PgExecutor<'e>,
    pairs: &[(Uuid, Uuid)],
    kind: &str,
    limit: usize,
) -> Result<Vec<(Uuid, Uuid)>> {
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let (people, events): (Vec<Uuid>, Vec<Uuid>) = pairs.iter().copied().unzip();
    Ok(sqlx::query_as(
        "INSERT INTO push_event_notice (person_id, event_id, kind) \
         SELECT t.person_id, t.event_id, $3 FROM unnest($1::uuid[], $2::uuid[]) \
         AS t(person_id, event_id) \
         WHERE NOT EXISTS (SELECT 1 FROM push_event_notice n WHERE n.person_id = t.person_id \
             AND n.event_id = t.event_id AND n.kind = $3) \
         ORDER BY t.event_id, t.person_id LIMIT $4 \
         ON CONFLICT DO NOTHING RETURNING person_id, event_id",
    )
    .bind(&people)
    .bind(&events)
    .bind(kind)
    .bind(i64::try_from(limit).unwrap_or(i64::MAX))
    .fetch_all(db)
    .await?)
}

/// Gives an event claim back, so the next run tries again: nothing could be delivered.
pub async fn release_event_notice<'e>(
    db: impl PgExecutor<'e>,
    person_id: Uuid,
    event_id: Uuid,
    kind: &str,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM push_event_notice WHERE person_id = $1 AND event_id = $2 AND kind = $3",
    )
    .bind(person_id)
    .bind(event_id)
    .bind(kind)
    .execute(db)
    .await?;
    Ok(())
}

/// Claims the notice `kind` for `person_id` on `day`: true for the one caller whose insert
/// succeeded, who then sends it; false when it was claimed before (also by another instance).
pub async fn claim_notice<'e>(
    db: impl PgExecutor<'e>,
    person_id: Uuid,
    kind: &str,
    day: NaiveDate,
) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO push_notice_sent (person_id, kind, day) VALUES ($1, $2, $3) \
         ON CONFLICT DO NOTHING",
    )
    .bind(person_id)
    .bind(kind)
    .bind(day)
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// When the notice `kind` of `day` was claimed (sent) for each of `person_ids`; people without
/// one are absent.
pub async fn notice_sent_at<'e>(
    db: impl PgExecutor<'e>,
    person_ids: &[Uuid],
    kind: &str,
    day: NaiveDate,
) -> Result<HashMap<Uuid, DateTime<Utc>>> {
    let rows: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        "SELECT person_id, sent_at FROM push_notice_sent \
         WHERE person_id = ANY($1) AND kind = $2 AND day = $3",
    )
    .bind(person_ids)
    .bind(kind)
    .bind(day)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Gives a claim back, so the next run tries again: nothing could be delivered.
pub async fn release_notice<'e>(
    db: impl PgExecutor<'e>,
    person_id: Uuid,
    kind: &str,
    day: NaiveDate,
) -> Result<()> {
    sqlx::query("DELETE FROM push_notice_sent WHERE person_id = $1 AND kind = $2 AND day = $3")
        .bind(person_id)
        .bind(kind)
        .bind(day)
        .execute(db)
        .await?;
    Ok(())
}

/// Removes the records of notices (per day and per event) older than [`NOTICE_RETENTION_DAYS`]
/// before `today` (the organisation's local date). Returns how many.
pub async fn purge_notices<'e>(db: impl PgExecutor<'e>, today: NaiveDate) -> Result<u64> {
    let cutoff = today - Duration::days(NOTICE_RETENTION_DAYS);
    let removed: i64 = sqlx::query_scalar(
        "WITH days AS (DELETE FROM push_notice_sent WHERE day < $1 RETURNING 1), \
         events AS (DELETE FROM push_event_notice WHERE sent_at < $1::date RETURNING 1) \
         SELECT (SELECT count(*) FROM days) + (SELECT count(*) FROM events)",
    )
    .bind(cutoff)
    .fetch_one(db)
    .await?;
    Ok(u64::try_from(removed).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use crypto::generate_key_line;

    use super::*;
    use crate::repo::person;

    const ENDPOINT: &str = "https://push.example.org/send/zeer-geheim-token-123";

    struct Fixture {
        keys: DataKeys,
        blind: BlindIndexKey,
    }

    fn fixture() -> Fixture {
        Fixture {
            keys: DataKeys::parse(&generate_key_line(1)).unwrap(),
            blind: BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        }
    }

    fn sub_keys(tag: &str) -> SubscriptionKeys {
        SubscriptionKeys {
            p256dh: format!("p256dh-{tag}"),
            auth: format!("auth-{tag}"),
        }
    }

    async fn person_id(pool: &PgPool, f: &Fixture, name: &str) -> Uuid {
        person::create_person(pool, &f.keys, &f.blind, name, None)
            .await
            .unwrap()
            .id
    }

    async fn count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM push_subscription")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_subscription_is_encrypted_bound_to_its_row_and_round_trips(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        subscribe(&pool, &f.keys, &f.blind, p, ENDPOINT, &sub_keys("a"))
            .await
            .unwrap();
        let (id, endpoint_enc, keys_enc, whole): (Uuid, Vec<u8>, Vec<u8>, String) =
            sqlx::query_as("SELECT id, endpoint_enc, keys_enc, s::text FROM push_subscription s")
                .fetch_one(&pool)
                .await
                .unwrap();
        let contains =
            |hay: &[u8], needle: &str| hay.windows(needle.len()).any(|w| w == needle.as_bytes());
        assert!(!contains(&endpoint_enc, "geheim") && !contains(&keys_enc, "p256dh-a"));
        assert!(!whole.contains("geheim") && !whole.contains("p256dh-a"));
        assert!(open_str(&f.keys, TABLE, ENDPOINT_COLUMN, id, &endpoint_enc).is_ok());
        assert!(
            open_str(
                &f.keys,
                TABLE,
                ENDPOINT_COLUMN,
                Uuid::new_v4(),
                &endpoint_enc
            )
            .is_err()
        );
        let listed = of_person(&pool, &f.keys, p).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].endpoint, ENDPOINT);
        assert_eq!(listed[0].keys, sub_keys("a"));
        assert!(has_any(&pool, p).await.unwrap());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn subscribing_the_same_endpoint_again_updates_instead_of_adding(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        for tag in ["a", "b"] {
            subscribe(&pool, &f.keys, &f.blind, p, ENDPOINT, &sub_keys(tag))
                .await
                .unwrap();
        }
        assert_eq!(count(&pool).await, 1);
        let listed = of_person(&pool, &f.keys, p).await.unwrap();
        assert_eq!(listed[0].keys, sub_keys("b"));
        // The same browser, another person signed in: the subscription moves.
        let q = person_id(&pool, &f, "Els").await;
        subscribe(&pool, &f.keys, &f.blind, q, ENDPOINT, &sub_keys("c"))
            .await
            .unwrap();
        assert_eq!(count(&pool).await, 1);
        assert!(!has_any(&pool, p).await.unwrap());
        assert_eq!(
            of_person(&pool, &f.keys, q).await.unwrap()[0].keys,
            sub_keys("c")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_oldest_subscription_goes_over_the_cap(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        let cap = usize::try_from(MAX_PER_PERSON).unwrap();
        for n in 0..=cap {
            subscribe(
                &pool,
                &f.keys,
                &f.blind,
                p,
                &format!("https://push.example.org/{n}"),
                &sub_keys("a"),
            )
            .await
            .unwrap();
        }
        let listed = of_person(&pool, &f.keys, p).await.unwrap();
        assert_eq!(listed.len(), cap);
        assert!(
            listed
                .iter()
                .all(|s| s.endpoint != "https://push.example.org/0")
        );
        assert!(
            listed
                .iter()
                .any(|s| s.endpoint == format!("https://push.example.org/{cap}"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn moving_an_endpoint_to_a_person_at_the_cap_drops_their_oldest(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        let q = person_id(&pool, &f, "Els").await;
        let cap = usize::try_from(MAX_PER_PERSON).unwrap();
        for n in 0..cap {
            let endpoint = format!("https://push.example.org/p/{n}");
            subscribe(&pool, &f.keys, &f.blind, p, &endpoint, &sub_keys("a"))
                .await
                .unwrap();
        }
        subscribe(&pool, &f.keys, &f.blind, q, ENDPOINT, &sub_keys("b"))
            .await
            .unwrap();
        subscribe(&pool, &f.keys, &f.blind, p, ENDPOINT, &sub_keys("c"))
            .await
            .unwrap();
        let listed = of_person(&pool, &f.keys, p).await.unwrap();
        assert_eq!(listed.len(), cap);
        assert!(
            listed.iter().any(|s| s.endpoint == ENDPOINT),
            "the moved one stays"
        );
        assert!(
            listed
                .iter()
                .all(|s| s.endpoint != "https://push.example.org/p/0")
        );
        assert!(!has_any(&pool, q).await.unwrap());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_undecryptable_subscription_is_deleted(pool: PgPool) {
        let f = fixture();
        let retired = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        subscribe(&pool, &f.keys, &f.blind, p, ENDPOINT, &sub_keys("a"))
            .await
            .unwrap();
        subscribe(
            &pool,
            &retired.keys,
            &f.blind,
            p,
            "https://push.example.org/other",
            &sub_keys("b"),
        )
        .await
        .unwrap();
        let listed = of_person(&pool, &f.keys, p).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].endpoint, ENDPOINT);
        assert_eq!(count(&pool).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unsubscribe_only_removes_the_own_endpoint(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        let q = person_id(&pool, &f, "Els").await;
        subscribe(&pool, &f.keys, &f.blind, p, ENDPOINT, &sub_keys("a"))
            .await
            .unwrap();
        assert!(!unsubscribe(&pool, &f.blind, q, ENDPOINT).await.unwrap());
        assert_eq!(count(&pool).await, 1);
        assert!(unsubscribe(&pool, &f.blind, p, ENDPOINT).await.unwrap());
        assert_eq!(count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn failures_count_up_and_remove_the_subscription_at_the_limit(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        subscribe(&pool, &f.keys, &f.blind, p, ENDPOINT, &sub_keys("a"))
            .await
            .unwrap();
        let id = of_person(&pool, &f.keys, p).await.unwrap()[0].id;
        for _ in 1..MAX_FAILURES {
            assert!(!record_failure(&pool, id).await.unwrap());
        }
        record_success(&pool, id).await.unwrap();
        let (failed, ok): (i32, bool) = sqlx::query_as(
            "SELECT failed_count, last_success_at IS NOT NULL FROM push_subscription",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((failed, ok), (0, true));
        for _ in 1..MAX_FAILURES {
            assert!(!record_failure(&pool, id).await.unwrap());
        }
        assert!(record_failure(&pool, id).await.unwrap());
        assert_eq!(count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deactivating_a_person_removes_their_subscriptions(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        subscribe(&pool, &f.keys, &f.blind, p, ENDPOINT, &sub_keys("a"))
            .await
            .unwrap();
        let push_only = Channels {
            push: true,
            email: false,
        };
        assert_eq!(reachable_people(&pool, push_only).await.unwrap(), vec![p]);
        person::set_active(&pool, p, false).await.unwrap();
        assert!(!has_any(&pool, p).await.unwrap());
        assert!(reachable_people(&pool, push_only).await.unwrap().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_address_makes_somebody_reachable_only_with_the_email_channel_on(pool: PgPool) {
        let f = fixture();
        let pushed = person_id(&pool, &f, "Jan").await;
        let mailed = person_id(&pool, &f, "Els").await;
        let nobody = person_id(&pool, &f, "Piet").await;
        subscribe(&pool, &f.keys, &f.blind, pushed, ENDPOINT, &sub_keys("a"))
            .await
            .unwrap();
        person::set_email(&pool, &f.keys, mailed, Some("els@example.org"))
            .await
            .unwrap();
        // An address that was never confirmed does not count.
        person::set_pending_email(&pool, &f.keys, nobody, "piet@example.org")
            .await
            .unwrap();
        person::set_email(&pool, &f.keys, pushed, Some("jan@example.org"))
            .await
            .unwrap();
        let sorted = |mut v: Vec<Uuid>| {
            v.sort();
            v
        };
        let mut both = vec![pushed, mailed];
        both.sort();
        let channels = |push, email| Channels { push, email };
        assert_eq!(
            reachable_people(&pool, channels(true, false))
                .await
                .unwrap(),
            vec![pushed]
        );
        assert_eq!(
            sorted(reachable_people(&pool, channels(true, true)).await.unwrap()),
            both
        );
        // Web Push off: the address is all there is.
        let mut by_address = vec![pushed, mailed];
        by_address.sort();
        assert_eq!(
            sorted(
                reachable_people(&pool, channels(false, true))
                    .await
                    .unwrap()
            ),
            by_address
        );
        assert!(
            reachable_people(&pool, channels(false, false))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(!both.contains(&nobody));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_notice_is_claimed_once_per_person_kind_and_day(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        let q = person_id(&pool, &f, "Els").await;
        let day = Utc::now().date_naive();
        assert!(claim_notice(&pool, p, "forgot-stop", day).await.unwrap());
        assert!(!claim_notice(&pool, p, "forgot-stop", day).await.unwrap());
        assert!(claim_notice(&pool, q, "forgot-stop", day).await.unwrap());
        assert!(claim_notice(&pool, p, "other", day).await.unwrap());
        assert!(
            claim_notice(&pool, p, "forgot-stop", day.succ_opt().unwrap())
                .await
                .unwrap()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_moment_a_notice_was_claimed_is_known_per_person_and_day(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        let q = person_id(&pool, &f, "Els").await;
        let day = Utc::now().date_naive();
        assert!(claim_notice(&pool, p, "forgot-stop", day).await.unwrap());
        assert!(claim_notice(&pool, q, "other", day).await.unwrap());
        let found = notice_sent_at(&pool, &[p, q], "forgot-stop", day)
            .await
            .unwrap();
        assert_eq!(found.keys().copied().collect::<Vec<_>>(), vec![p]);
        let other_day = day.succ_opt().unwrap();
        assert!(
            notice_sent_at(&pool, &[p, q], "forgot-stop", other_day)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn old_notice_records_are_purged(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        let today = Utc::now().date_naive();
        let old = today - Duration::days(NOTICE_RETENTION_DAYS + 1);
        let recent = today - Duration::days(NOTICE_RETENTION_DAYS - 1);
        for day in [old, recent] {
            assert!(claim_notice(&pool, p, "forgot-stop", day).await.unwrap());
        }
        assert_eq!(purge_notices(&pool, today).await.unwrap(), 1);
        let days: Vec<NaiveDate> = sqlx::query_scalar("SELECT day FROM push_notice_sent")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(days, vec![recent]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_event_notice_is_claimed_once_released_and_purged(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f, "Jan").await;
        let q = person_id(&pool, &f, "Els").await;
        let event = Uuid::new_v4();
        let other = Uuid::new_v4();
        let claimed = claim_event_notices(&pool, &[(p, event), (q, event), (p, other)], "stop", 10)
            .await
            .unwrap();
        assert_eq!(claimed.len(), 3);
        // The same pairs again: nothing new, also with one new pair in the batch.
        let again = claim_event_notices(&pool, &[(p, event), (q, other)], "stop", 10)
            .await
            .unwrap();
        assert_eq!(again, vec![(q, other)]);
        // The limit counts unclaimed pairs only: with the cap full of old pairs, the new one is
        // still claimed.
        let fresh = Uuid::new_v4();
        let capped = claim_event_notices(
            &pool,
            &[(p, event), (q, event), (p, other), (q, other), (q, fresh)],
            "stop",
            2,
        )
        .await
        .unwrap();
        assert_eq!(capped, vec![(q, fresh)]);
        release_event_notice(&pool, p, event, "stop").await.unwrap();
        assert_eq!(
            claim_event_notices(&pool, &[(p, event)], "stop", 10)
                .await
                .unwrap(),
            vec![(p, event)]
        );

        sqlx::query("UPDATE push_event_notice SET sent_at = now() - interval '100 days' WHERE person_id = $1 AND event_id = $2")
            .bind(q)
            .bind(event)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            purge_notices(&pool, Utc::now().date_naive()).await.unwrap(),
            1
        );
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM push_event_notice")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 4);
    }
}
