//! The retention purge: removes `time_event.location_enc` and `clock_note.note_enc` after the
//! location retention period and `message.body_enc` after the message retention period, each in
//! its own statement but in one transaction, and records the last run. It also removes the records
//! of sent push notices after their retention period and the e-mail confirmation codes a day after
//! they expired. Shared by the server's
//! daily task and the `admin purge-locations` CLI.

use chrono::{DateTime, Duration, Utc};
use sqlx::{PgExecutor, PgPool};

use super::{Result, clock_note, email_verification, message, push, time_event};

/// Advisory lock key ("tijdloc" as bytes) so only one instance purges at a time.
pub const LOCK_KEY: i64 = 0x0074_696a_646c_6f63;

/// The outcome of one purge run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PurgeRun {
    pub cutoff: DateTime<Utc>,
    /// Events whose coordinates were removed.
    pub locations: u64,
    /// Clock notes whose text was removed.
    pub notes: u64,
    /// Messages older than this had their body removed.
    pub message_cutoff: DateTime<Utc>,
    /// Messages whose text was removed.
    pub messages: u64,
}

/// The last recorded purge, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastPurge {
    pub at: DateTime<Utc>,
    pub locations: i64,
    pub notes: i64,
    pub messages: i64,
}

/// Purges coordinates and clock notes of events older than `before`, or by default older than the
/// location retention period, and message bodies older than the message retention period, whatever
/// `before` is (read from the settings). Notes follow the server time of their event, so an
/// event's coordinates and its note disappear together. Records the run. Returns `None` when
/// another instance holds the lock; nothing is done then.
pub async fn run_location_purge(
    pool: &PgPool,
    now: DateTime<Utc>,
    before: Option<DateTime<Utc>>,
) -> Result<Option<PurgeRun>> {
    let mut tx = pool.begin().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .fetch_one(&mut *tx)
        .await?;
    if !locked {
        return Ok(None);
    }
    let (location_days, message_days, timezone): (i32, i32, String) = sqlx::query_as(
        "SELECT location_retention_days, message_retention_days, timezone \
         FROM organisation_settings WHERE id = 1",
    )
    .fetch_one(&mut *tx)
    .await?;
    let retention_cutoff = |days: i32| now - Duration::days(i64::from(days));
    let cutoff = before.unwrap_or_else(|| retention_cutoff(location_days));
    let message_cutoff = retention_cutoff(message_days);
    let run = PurgeRun {
        cutoff,
        locations: time_event::purge_locations(&mut *tx, cutoff).await?,
        notes: clock_note::purge_notes(&mut *tx, cutoff).await?,
        message_cutoff,
        messages: message::purge_bodies(&mut *tx, message_cutoff).await?,
    };
    // Records of sent push notices follow the same daily run; they are not reported in the run.
    let tz: chrono_tz::Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    push::purge_notices(&mut *tx, now.with_timezone(&tz).date_naive()).await?;
    // Spent e-mail confirmation codes too.
    email_verification::purge_expired(&mut *tx, now).await?;
    record_run(&mut *tx, now, &run).await?;
    tx.commit().await?;
    Ok(Some(run))
}

/// Records a purge run in the settings row.
async fn record_run<'e>(
    executor: impl PgExecutor<'e>,
    at: DateTime<Utc>,
    run: &PurgeRun,
) -> Result<()> {
    sqlx::query(
        "UPDATE organisation_settings SET last_location_purge_at = $1, \
         last_location_purge_count = $2, last_note_purge_count = $3, \
         last_message_purge_count = $4 WHERE id = 1",
    )
    .bind(at)
    .bind(i64::try_from(run.locations).unwrap_or(i64::MAX))
    .bind(i64::try_from(run.notes).unwrap_or(i64::MAX))
    .bind(i64::try_from(run.messages).unwrap_or(i64::MAX))
    .execute(executor)
    .await?;
    Ok(())
}

/// `last_location_purge_at`, `last_location_purge_count`, `last_note_purge_count`,
/// `last_message_purge_count`.
type LastPurgeRow = (Option<DateTime<Utc>>, Option<i64>, Option<i64>, Option<i64>);

/// The last recorded purge, or `None` when it never ran. A run recorded before the message
/// count existed (a database upgraded since) reads as 0 messages, like the other counts that are
/// missing.
pub async fn last_purge(pool: &PgPool) -> Result<Option<LastPurge>> {
    let row: Option<LastPurgeRow> = sqlx::query_as(
        "SELECT last_location_purge_at, last_location_purge_count, last_note_purge_count, \
         last_message_purge_count FROM organisation_settings WHERE id = 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((Some(at), locations, notes, messages)) => Some(LastPurge {
            at,
            locations: locations.unwrap_or(0),
            notes: notes.unwrap_or(0),
            messages: messages.unwrap_or(0),
        }),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use domain::{EventKind, Fix, GeoPoint, ZoneStatus};
    use uuid::Uuid;

    use super::*;
    use crate::repo::message::{self, Audience};
    use crate::repo::time_event::{self, NewEvent};
    use crate::repo::{clock_note, person};

    fn keys() -> DataKeys {
        DataKeys::parse(&generate_key_line(1)).unwrap()
    }

    async fn person_id(pool: &PgPool, k: &DataKeys) -> Uuid {
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        person::create_person(pool, k, &b, "Jan Peeters", None)
            .await
            .unwrap()
            .id
    }

    async fn event(
        pool: &PgPool,
        k: &DataKeys,
        person: Uuid,
        kind: EventKind,
        at: DateTime<Utc>,
    ) -> Uuid {
        let e = NewEvent {
            person_id: person,
            kind,
            server_ts: at,
            client_ts: None,
            site_id: None,
            location: Some(Fix {
                point: GeoPoint {
                    lat: 51.0,
                    lng: 3.7,
                },
                accuracy_m: 10.0,
            }),
            zone_status: ZoneStatus::InZone,
            source: "personal",
        };
        time_event::append(pool, k, e).await.unwrap().id
    }

    type Row = (Uuid, String, DateTime<Utc>, String, String);

    async fn other_columns(pool: &PgPool, id: Uuid) -> Row {
        sqlx::query_as(
            "SELECT person_id, kind::text, server_ts, zone_status::text, source \
             FROM time_event WHERE id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn has_location(pool: &PgPool, id: Uuid) -> bool {
        sqlx::query_scalar("SELECT location_enc IS NOT NULL FROM time_event WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn purges_old_keeps_recent_and_records_the_run(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let now = Utc::now();
        let old = event(&pool, &k, p, EventKind::Start, now - Duration::days(40)).await;
        let recent = event(&pool, &k, p, EventKind::Stop, now - Duration::days(1)).await;
        let before = other_columns(&pool, old).await;
        assert_eq!(last_purge(&pool).await.unwrap(), None);

        let run = run_location_purge(&pool, now, None).await.unwrap().unwrap();
        assert_eq!(run.locations, 1);
        assert_eq!(run.cutoff, now - Duration::days(31));
        assert!(!has_location(&pool, old).await);
        assert!(has_location(&pool, recent).await);
        assert_eq!(other_columns(&pool, old).await, before);

        let last = last_purge(&pool).await.unwrap().unwrap();
        assert_eq!(last.locations, 1);
        assert!(last.at >= now - Duration::seconds(1));

        let again = run_location_purge(&pool, now, None).await.unwrap().unwrap();
        assert_eq!(again.locations, 0);
        assert_eq!(last_purge(&pool).await.unwrap().unwrap().locations, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn uses_the_configured_retention(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let now = Utc::now();
        let e = event(&pool, &k, p, EventKind::Start, now - Duration::days(5)).await;
        sqlx::query("UPDATE organisation_settings SET location_retention_days = 3")
            .execute(&pool)
            .await
            .unwrap();
        let run = run_location_purge(&pool, now, None).await.unwrap().unwrap();
        assert_eq!(run.locations, 1);
        assert!(!has_location(&pool, e).await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn skips_while_another_instance_holds_the_lock(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let now = Utc::now();
        let old = event(&pool, &k, p, EventKind::Start, now - Duration::days(40)).await;

        let mut other = pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK_KEY)
            .execute(&mut *other)
            .await
            .unwrap();
        assert_eq!(run_location_purge(&pool, now, None).await.unwrap(), None);
        assert!(has_location(&pool, old).await);
        assert_eq!(last_purge(&pool).await.unwrap(), None);

        other.commit().await.unwrap();
        let run = run_location_purge(&pool, now, None).await.unwrap().unwrap();
        assert_eq!(run.locations, 1);
    }

    async fn has_note(pool: &PgPool, event: Uuid) -> bool {
        sqlx::query_scalar("SELECT note_enc IS NOT NULL FROM clock_note WHERE event_id = $1")
            .bind(event)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn has_body(pool: &PgPool, id: Uuid) -> bool {
        sqlx::query_scalar("SELECT body_enc IS NOT NULL FROM message WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn message_at(pool: &PgPool, k: &DataKeys, author: Uuid, at: DateTime<Utc>) -> Uuid {
        message::insert_backdated(
            pool,
            k,
            author,
            Audience::Person(author),
            "oudercontacten overmorgen",
            at,
        )
        .await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn purges_message_bodies_after_their_own_retention(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let now = Utc::now();
        // 40 days old: its coordinates go (31 days), its body stays (365 days).
        let old = event(&pool, &k, p, EventKind::Start, now - Duration::days(40)).await;
        let body_recent = message_at(&pool, &k, p, now - Duration::days(40)).await;
        let body_old = message_at(&pool, &k, p, now - Duration::days(400)).await;
        let body_fresh = message_at(&pool, &k, p, now - Duration::days(1)).await;

        let run = run_location_purge(&pool, now, None).await.unwrap().unwrap();
        assert_eq!(run.cutoff, now - Duration::days(31));
        assert_eq!(run.message_cutoff, now - Duration::days(365));
        assert_eq!((run.locations, run.notes, run.messages), (1, 0, 1));
        assert!(!has_location(&pool, old).await);
        assert!(has_body(&pool, body_recent).await);
        assert!(!has_body(&pool, body_old).await);
        assert!(has_body(&pool, body_fresh).await);
        let last = last_purge(&pool).await.unwrap().unwrap();
        assert_eq!((last.locations, last.notes, last.messages), (1, 0, 1));

        // Lowering the message retention reaches the 40-day-old body in the next run.
        sqlx::query("UPDATE organisation_settings SET message_retention_days = 30")
            .execute(&pool)
            .await
            .unwrap();
        let run = run_location_purge(&pool, now, None).await.unwrap().unwrap();
        assert_eq!(run.message_cutoff, now - Duration::days(30));
        assert_eq!((run.locations, run.notes, run.messages), (0, 0, 1));
        assert!(!has_body(&pool, body_recent).await);
        assert!(has_body(&pool, body_fresh).await);
        assert_eq!(last_purge(&pool).await.unwrap().unwrap().messages, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn purges_old_notes_in_the_same_run_and_records_both_counts(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let now = Utc::now();
        let old = event(&pool, &k, p, EventKind::Start, now - Duration::days(40)).await;
        let recent = event(&pool, &k, p, EventKind::Stop, now - Duration::days(1)).await;
        for e in [old, recent] {
            assert!(
                clock_note::add(&pool, &k, e, p, "uitstap met de klas")
                    .await
                    .unwrap()
            );
        }

        let run = run_location_purge(&pool, now, None).await.unwrap().unwrap();
        assert_eq!((run.locations, run.notes), (1, 1));
        assert!(!has_note(&pool, old).await);
        assert!(has_note(&pool, recent).await);
        let notes = clock_note::notes_for_events(&pool, &k, &[old, recent])
            .await
            .unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes.contains_key(&recent));
        let last = last_purge(&pool).await.unwrap().unwrap();
        assert_eq!((last.locations, last.notes), (1, 1));

        let again = run_location_purge(&pool, now, None).await.unwrap().unwrap();
        assert_eq!((again.locations, again.notes), (0, 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_explicit_cutoff_applies_to_locations_and_notes_only(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let now = Utc::now();
        let e = event(&pool, &k, p, EventKind::Start, now - Duration::days(5)).await;
        assert!(
            clock_note::add(&pool, &k, e, p, "uitstap met de klas")
                .await
                .unwrap()
        );
        // Ten days old: before the cutoff, but well inside the message retention period.
        let body = message_at(&pool, &k, p, now - Duration::days(10)).await;
        let before = now - Duration::days(2);
        let run = run_location_purge(&pool, now, Some(before))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.cutoff, before);
        assert_eq!(run.message_cutoff, now - Duration::days(365));
        assert_eq!((run.locations, run.notes, run.messages), (1, 1, 0));
        assert!(!has_location(&pool, e).await);
        assert!(!has_note(&pool, e).await);
        assert!(has_body(&pool, body).await);
        let last = last_purge(&pool).await.unwrap().unwrap();
        assert_eq!((last.locations, last.notes, last.messages), (1, 1, 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_upgraded_database_reads_zero_messages_for_a_run_from_before_messages(pool: PgPool) {
        // The purge ran before the message column existed: the row has the time and the counts
        // of locations and notes, but no message count.
        run_location_purge(&pool, Utc::now(), None).await.unwrap();
        sqlx::query("UPDATE organisation_settings SET last_message_purge_count = NULL")
            .execute(&pool)
            .await
            .unwrap();
        let last = last_purge(&pool).await.unwrap().unwrap();
        assert_eq!((last.locations, last.notes, last.messages), (0, 0, 0));

        // Without a recorded run there is still no last purge.
        sqlx::query("UPDATE organisation_settings SET last_location_purge_at = NULL")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(last_purge(&pool).await.unwrap(), None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_daily_purge_removes_expired_email_codes(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        email_verification::start(&pool, &k, p, "jan@example.org", b"x")
            .await
            .unwrap();
        let now = Utc::now();
        run_location_purge(&pool, now, None).await.unwrap().unwrap();
        let count = || async {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM email_verification")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        // The code is still valid: kept.
        assert_eq!(count().await, 1);
        sqlx::query("UPDATE email_verification SET expires_at = now() - interval '2 days'")
            .execute(&pool)
            .await
            .unwrap();
        run_location_purge(&pool, Utc::now(), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(count().await, 0);
    }
}
