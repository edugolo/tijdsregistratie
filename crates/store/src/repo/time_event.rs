//! Append-only time events. Locations are encrypted; purge only nulls the encrypted location.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use crypto::DataKeys;
use domain::{EventKind, Fix, GeoPoint, ZoneStatus};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::{RepoError, Result};
use crate::crypto_ext::{open_str, seal_str};

const TABLE: &str = "time_event";
const LOCATION_COLUMN: &str = "location";

/// A stored event without its location.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRow {
    pub id: Uuid,
    pub person_id: Uuid,
    pub kind: EventKind,
    pub server_ts: DateTime<Utc>,
    pub site_id: Option<Uuid>,
    pub zone_status: ZoneStatus,
}

/// An event to record.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub person_id: Uuid,
    pub kind: EventKind,
    pub server_ts: DateTime<Utc>,
    pub client_ts: Option<DateTime<Utc>>,
    pub site_id: Option<Uuid>,
    pub location: Option<Fix>,
    pub zone_status: ZoneStatus,
    /// `personal`, `kiosk` or `correction`.
    pub source: &'static str,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    person_id: Uuid,
    kind: String,
    server_ts: DateTime<Utc>,
    site_id: Option<Uuid>,
    zone_status: String,
}

impl Row {
    fn into_event(self) -> Result<EventRow> {
        Ok(EventRow {
            id: self.id,
            person_id: self.person_id,
            kind: self
                .kind
                .parse()
                .map_err(|_| RepoError::InvalidValue("kind"))?,
            server_ts: self.server_ts,
            site_id: self.site_id,
            zone_status: ZoneStatus::from_str(&self.zone_status)
                .map_err(|_| RepoError::InvalidValue("zone_status"))?,
        })
    }
}

macro_rules! columns {
    () => {
        "id, person_id, kind, server_ts, site_id, zone_status"
    };
}

fn encode_fix(fix: &Fix) -> String {
    format!("{};{};{}", fix.point.lat, fix.point.lng, fix.accuracy_m)
}

fn decode_fix(s: &str) -> Option<Fix> {
    let mut parts = s.split(';').map(|p| p.parse::<f64>());
    let (lat, lng, accuracy_m) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    Some(Fix {
        point: GeoPoint {
            lat: lat.ok()?,
            lng: lng.ok()?,
        },
        accuracy_m: accuracy_m.ok()?,
    })
}

/// Stores an event; the id is generated here so the location can be bound to it.
pub async fn append<'e>(
    executor: impl PgExecutor<'e>,
    keys: &DataKeys,
    event: NewEvent,
) -> Result<EventRow> {
    let id = Uuid::new_v4();
    let location_enc = event
        .location
        .as_ref()
        .map(|fix| seal_str(keys, TABLE, LOCATION_COLUMN, id, &encode_fix(fix)))
        .transpose()?;
    let row: Row = sqlx::query_as(concat!(
        "INSERT INTO time_event (id, person_id, kind, server_ts, client_ts, site_id, location_enc, \
         zone_status, source) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING ",
        columns!()
    ))
    .bind(id)
    .bind(event.person_id)
    .bind(event.kind.as_str())
    .bind(event.server_ts)
    .bind(event.client_ts)
    .bind(event.site_id)
    .bind(location_enc)
    .bind(event.zone_status.as_str())
    .bind(event.source)
    .fetch_one(executor)
    .await?;
    row.into_event()
}

/// Serialises clocking per person for the rest of the transaction: take this lock before reading
/// the last event, hold it until the event is inserted and committed. Other transactions asking for
/// the same person block here; other people are unaffected.
pub async fn lock_person(conn: &mut PgConnection, person_id: Uuid) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
        .bind(person_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// The most recent event of a person.
pub async fn last_event<'e>(
    executor: impl PgExecutor<'e>,
    person_id: Uuid,
) -> Result<Option<EventRow>> {
    sqlx::query_as::<_, Row>(concat!(
        "SELECT ",
        columns!(),
        " FROM time_event WHERE person_id = $1 ORDER BY server_ts DESC, created_at DESC LIMIT 1"
    ))
    .bind(person_id)
    .fetch_optional(executor)
    .await?
    .map(Row::into_event)
    .transpose()
}

/// For each of the given people the latest event with `server_ts < before` (people without one are
/// absent), ordered by person. Used to spot days that were started but never stopped.
pub async fn last_events_before<'e>(
    executor: impl PgExecutor<'e>,
    person_ids: &[Uuid],
    before: DateTime<Utc>,
) -> Result<Vec<EventRow>> {
    sqlx::query_as::<_, Row>(concat!(
        "SELECT DISTINCT ON (person_id) ",
        columns!(),
        " FROM time_event WHERE person_id = ANY($1) AND server_ts < $2 \
         ORDER BY person_id, server_ts DESC, created_at DESC"
    ))
    .bind(person_ids)
    .bind(before)
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(Row::into_event)
    .collect()
}

/// The people among `person_ids` with a recorded stop at or after `since`.
pub async fn people_with_stop_since<'e>(
    executor: impl PgExecutor<'e>,
    person_ids: &[Uuid],
    since: DateTime<Utc>,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT person_id FROM time_event \
         WHERE kind = 'stop' AND person_id = ANY($1) AND server_ts >= $2 \
         ORDER BY person_id",
    )
    .bind(person_ids)
    .bind(since)
    .fetch_all(executor)
    .await?)
}

/// The people among `person_ids` whose most recent recorded event is a start at or after `since`:
/// a cheap first cut of who may have an open day (corrections are not looked at).
pub async fn people_with_open_start_since<'e>(
    executor: impl PgExecutor<'e>,
    person_ids: &[Uuid],
    since: DateTime<Utc>,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT person_id FROM ( \
             SELECT DISTINCT ON (person_id) person_id, kind, server_ts FROM time_event \
             WHERE person_id = ANY($1) AND server_ts >= $2 \
             ORDER BY person_id, server_ts DESC, created_at DESC \
         ) l WHERE kind = 'start' \
         ORDER BY person_id",
    )
    .bind(person_ids)
    .bind(since)
    .fetch_all(executor)
    .await?)
}

/// The decrypted location of an event, `None` if there is none or it has been purged.
pub async fn event_location(pool: &PgPool, keys: &DataKeys, id: Uuid) -> Result<Option<Fix>> {
    let blob: Option<Option<Vec<u8>>> =
        sqlx::query_scalar("SELECT location_enc FROM time_event WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    let Some(blob) = blob.ok_or(RepoError::NotFound)? else {
        return Ok(None);
    };
    let text = open_str(keys, TABLE, LOCATION_COLUMN, id, &blob)?;
    decode_fix(&text)
        .map(Some)
        .ok_or(RepoError::InvalidValue("location"))
}

/// Events of the given people with `from <= server_ts < to`, ordered by person then time.
pub async fn events_between<'e>(
    executor: impl PgExecutor<'e>,
    person_ids: &[Uuid],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<EventRow>> {
    sqlx::query_as::<_, Row>(concat!(
        "SELECT ",
        columns!(),
        " FROM time_event WHERE person_id = ANY($1) AND server_ts >= $2 AND server_ts < $3 \
         ORDER BY person_id, server_ts, created_at"
    ))
    .bind(person_ids)
    .bind(from)
    .bind(to)
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(Row::into_event)
    .collect()
}

/// The people with an event recorded at one of `site_ids` with `from <= server_ts < to`, sorted.
/// Voided events count: the day was worked there.
pub async fn people_at_sites_between<'e>(
    executor: impl PgExecutor<'e>,
    site_ids: &[Uuid],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT person_id FROM time_event \
         WHERE site_id = ANY($1) AND server_ts >= $2 AND server_ts < $3 \
         ORDER BY person_id",
    )
    .bind(site_ids)
    .bind(from)
    .bind(to)
    .fetch_all(executor)
    .await?)
}

/// Sets `location_enc` to NULL for events older than `before`. Returns the number of rows purged.
pub async fn purge_locations<'e>(
    executor: impl PgExecutor<'e>,
    before: DateTime<Utc>,
) -> Result<u64> {
    let done = sqlx::query(
        "UPDATE time_event SET location_enc = NULL \
         WHERE server_ts < $1 AND location_enc IS NOT NULL",
    )
    .bind(before)
    .execute(executor)
    .await?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use crypto::{BlindIndexKey, generate_key_line};

    use super::*;
    use crate::repo::person;

    const LAT: f64 = 51.054321;
    const LNG: f64 = 3.721987;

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

    fn fix() -> Fix {
        Fix {
            point: GeoPoint { lat: LAT, lng: LNG },
            accuracy_m: 12.5,
        }
    }

    fn new_event(person_id: Uuid, kind: EventKind, at: DateTime<Utc>) -> NewEvent {
        NewEvent {
            person_id,
            kind,
            server_ts: at,
            client_ts: None,
            site_id: None,
            location: Some(fix()),
            zone_status: ZoneStatus::InZone,
            source: "personal",
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn append_encrypts_location_and_round_trips(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let ev = append(&pool, &k, new_event(p, EventKind::Start, Utc::now()))
            .await
            .unwrap();
        assert_eq!(ev.kind, EventKind::Start);
        assert_eq!(ev.zone_status, ZoneStatus::InZone);

        let raw: String = sqlx::query_scalar("SELECT t::text FROM time_event t WHERE id = $1")
            .bind(ev.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        for needle in [LAT.to_string(), LNG.to_string(), "12.5".to_string()] {
            assert!(!raw.contains(&needle), "plaintext {needle} in row");
        }
        let blob: Vec<u8> = sqlx::query_scalar("SELECT location_enc FROM time_event WHERE id = $1")
            .bind(ev.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!blob.windows(5).any(|w| w == b"51.05"));

        let got = event_location(&pool, &k, ev.id).await.unwrap();
        assert_eq!(got, Some(fix()));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn append_without_location_has_none(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let mut e = new_event(p, EventKind::Start, Utc::now());
        e.location = None;
        e.zone_status = ZoneStatus::NoLocation;
        let ev = append(&pool, &k, e).await.unwrap();
        assert_eq!(event_location(&pool, &k, ev.id).await.unwrap(), None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn people_with_an_open_start_since_are_found(pool: PgPool) {
        let k = keys();
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        let mut ids = Vec::new();
        for name in ["Jan Peeters", "Els Janssens", "Tom Claes"] {
            ids.push(
                person::create_person(&pool, &k, &b, name, None)
                    .await
                    .unwrap()
                    .id,
            );
        }
        let (open, stopped, old) = (ids[0], ids[1], ids[2]);
        let now = Utc::now();
        let since = now - Duration::hours(1);
        append(&pool, &k, new_event(open, EventKind::Start, now))
            .await
            .unwrap();
        append(
            &pool,
            &k,
            new_event(stopped, EventKind::Start, now - Duration::minutes(30)),
        )
        .await
        .unwrap();
        append(
            &pool,
            &k,
            new_event(stopped, EventKind::Stop, now - Duration::minutes(10)),
        )
        .await
        .unwrap();
        append(
            &pool,
            &k,
            new_event(old, EventKind::Start, now - Duration::hours(2)),
        )
        .await
        .unwrap();
        let found = people_with_open_start_since(&pool, &ids, since)
            .await
            .unwrap();
        assert_eq!(found, vec![open]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last_event_is_the_latest(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        assert_eq!(last_event(&pool, p).await.unwrap(), None);
        let t = Utc::now();
        append(&pool, &k, new_event(p, EventKind::Start, t))
            .await
            .unwrap();
        let stop = append(
            &pool,
            &k,
            new_event(p, EventKind::Stop, t + Duration::hours(1)),
        )
        .await
        .unwrap();
        assert_eq!(last_event(&pool, p).await.unwrap(), Some(stop));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn events_between_is_half_open_and_per_person(pool: PgPool) {
        let k = keys();
        let a = person_id(&pool, &k).await;
        let b = person_id(&pool, &k).await;
        let t = Utc::now();
        let e0 = append(&pool, &k, new_event(a, EventKind::Start, t))
            .await
            .unwrap();
        let e1 = append(
            &pool,
            &k,
            new_event(a, EventKind::Stop, t + Duration::hours(1)),
        )
        .await
        .unwrap();
        append(
            &pool,
            &k,
            new_event(b, EventKind::Start, t + Duration::minutes(5)),
        )
        .await
        .unwrap();
        let got = events_between(&pool, &[a], t, t + Duration::hours(1))
            .await
            .unwrap();
        assert_eq!(got, vec![e0.clone()]);
        let got = events_between(&pool, &[a], t, t + Duration::hours(2))
            .await
            .unwrap();
        assert_eq!(got, vec![e0, e1]);
        assert!(
            events_between(&pool, &[], t, t + Duration::hours(2))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last_events_before_returns_one_event_per_person(pool: PgPool) {
        let k = keys();
        let a = person_id(&pool, &k).await;
        let b = person_id(&pool, &k).await;
        let t = Utc::now();
        append(&pool, &k, new_event(a, EventKind::Start, t))
            .await
            .unwrap();
        let a_stop = append(
            &pool,
            &k,
            new_event(a, EventKind::Stop, t + Duration::hours(1)),
        )
        .await
        .unwrap();
        let b_start = append(
            &pool,
            &k,
            new_event(b, EventKind::Start, t + Duration::minutes(5)),
        )
        .await
        .unwrap();
        // Later than the cut-off: ignored.
        append(
            &pool,
            &k,
            new_event(b, EventKind::Stop, t + Duration::hours(5)),
        )
        .await
        .unwrap();
        let mut got = last_events_before(&pool, &[a, b], t + Duration::hours(2))
            .await
            .unwrap();
        got.sort_by_key(|e| e.server_ts);
        assert_eq!(got, vec![b_start, a_stop]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn truncate_is_refused(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        append(&pool, &k, new_event(p, EventKind::Start, Utc::now()))
            .await
            .unwrap();
        assert!(
            sqlx::query("TRUNCATE time_event")
                .execute(&pool)
                .await
                .is_err()
        );
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM time_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn purge_nulls_only_old_locations_and_trigger_still_blocks_updates(pool: PgPool) {
        let k = keys();
        let p = person_id(&pool, &k).await;
        let now = Utc::now();
        let old = append(
            &pool,
            &k,
            new_event(p, EventKind::Start, now - Duration::days(40)),
        )
        .await
        .unwrap();
        let recent = append(&pool, &k, new_event(p, EventKind::Stop, now))
            .await
            .unwrap();
        let n = purge_locations(&pool, now - Duration::days(31))
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(event_location(&pool, &k, old.id).await.unwrap(), None);
        assert_eq!(
            event_location(&pool, &k, recent.id).await.unwrap(),
            Some(fix())
        );
        assert_eq!(
            purge_locations(&pool, now - Duration::days(31))
                .await
                .unwrap(),
            0
        );
        let err = sqlx::query(
            "UPDATE time_event SET zone_status = 'in_zone', kind = 'stop' WHERE id = $1",
        )
        .bind(old.id)
        .execute(&pool)
        .await;
        assert!(err.is_err());
        let err = sqlx::query("DELETE FROM time_event WHERE id = $1")
            .bind(old.id)
            .execute(&pool)
            .await;
        assert!(err.is_err());
    }
}
