//! Clocking logic: start/stop the working day, zone check and event recording.
//! Takes a person id and the current time so it can be tested without HTTP or a session.

use std::collections::HashMap;

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use crypto::DataKeys;
use dioxus::prelude::ServerFnError;
use domain::{
    BreakRule, Event, EventKind, Fix, GeoPoint, SignalOverrides, SignalSettings, StopDeviation,
    ZoneStatus, apply_corrections, classify, free_text, next_action, summarize_day,
};
use sqlx::{PgConnection, PgExecutor, PgPool};
use store::repo::RepoError;
use store::repo::site::{self, Site, ZonePolicy};
use store::repo::time_event::{self, EventRow, NewEvent};
use store::repo::{clock_note, contract, role, settings, validation};
use uuid::Uuid;

use super::days_off::DaysOff;
use super::hours::raw_pairs;
use super::signals::{StopContext, stop_deviation_of};
use crate::api::clock::{ClockResult, FixDto, TodayDto};

/// A client timestamp further than this from the server time is ignored.
const MAX_CLIENT_SKEW: Duration = Duration::hours(24);

/// Stable codes for refused taps; the client translates them through `i18n/nl-BE/app.ftl`.
const CODE_BLOCKED: &str = "clock-blocked";
const CODE_NO_LOCATION: &str = "clock-no-location";
const CODE_UNCERTAIN: &str = "clock-uncertain";
const CODE_ALREADY_STARTED: &str = "clock-already-started";
const CODE_NOT_STARTED: &str = "clock-not-started";
const CODE_DAY_CLOSED: &str = "clock-day-closed";

#[derive(Debug, thiserror::Error)]
pub enum ClockError {
    /// The person is not an employee of any site.
    #[error("not an employee")]
    NoSites,
    /// No own event of today with this id.
    #[error("not found")]
    NotFound,
    /// The note is too short or too long, or the event was in the zone.
    #[error("invalid note")]
    NoteInvalid,
    /// The event already has a note.
    #[error("note exists")]
    NoteExists,
    /// A manager validated the day of the event; it takes no new note.
    #[error("day closed")]
    DayClosed,
    #[error(transparent)]
    Repo(#[from] RepoError),
}

pub fn to_server_error(e: ClockError) -> ServerFnError {
    let (code, message) = match &e {
        ClockError::NoSites => (403, "forbidden"),
        ClockError::NotFound => (404, "not found"),
        ClockError::NoteInvalid => (400, "invalid input"),
        ClockError::NoteExists | ClockError::DayClosed => (409, "conflict"),
        ClockError::Repo(err) => {
            tracing::error!(error = %err, "clock failed");
            (500, "internal error")
        }
    };
    ServerFnError::ServerError {
        message: message.to_string(),
        code,
        details: None,
    }
}

/// First instant of `date` in `tz`; skips a gap if midnight does not exist there.
fn local_midnight(tz: Tz, date: NaiveDate) -> DateTime<Utc> {
    for hour in 0..24 {
        let naive = date.and_hms_opt(hour, 0, 0).expect("valid time");
        if let Some(t) = tz.from_local_datetime(&naive).earliest() {
            return t.with_timezone(&Utc);
        }
    }
    date.and_hms_opt(0, 0, 0).expect("valid time").and_utc()
}

/// `[start, end)` of the local day in `tz` that contains `now`. Days are 23 or 25 hours long
/// when the clocks change.
pub fn today_bounds(tz: Tz, now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let date = now.with_timezone(&tz).date_naive();
    (
        local_midnight(tz, date),
        local_midnight(tz, date.succ_opt().expect("date in range")),
    )
}

struct Context {
    /// The person's own (employee) sites: break rules, signals and the block policy.
    sites: Vec<Site>,
    /// Every site of the organisation: a person may start at any site (zone check, site names).
    all_sites: Vec<Site>,
    tz: Tz,
    zone: domain::ZoneConfig,
    signals: SignalSettings,
}

async fn context(pool: &PgPool, keys: &DataKeys, person_id: Uuid) -> Result<Context, ClockError> {
    let ids = role::employee_sites(pool, person_id).await?;
    if ids.is_empty() {
        return Err(ClockError::NoSites);
    }
    let all_sites = site::list_sites(pool, keys, false).await?;
    let sites = all_sites
        .iter()
        .filter(|s| ids.contains(&s.id))
        .cloned()
        .collect();
    let org = settings::get_settings(pool).await?;
    Ok(Context {
        sites,
        all_sites,
        tz: org.timezone,
        zone: org.zone,
        signals: org.signals,
    })
}

fn name_of(sites: &[Site], id: Option<Uuid>) -> Option<String> {
    sites
        .iter()
        .find(|s| Some(s.id) == id)
        .map(|s| s.name.clone())
}

async fn events_today<'e>(
    executor: impl PgExecutor<'e>,
    person_id: Uuid,
    tz: Tz,
    now: DateTime<Utc>,
) -> Result<Vec<EventRow>, ClockError> {
    let (from, to) = today_bounds(tz, now);
    Ok(time_event::events_between(executor, &[person_id], from, to).await?)
}

/// Why a start with this zone status is refused under the `block` policy, `None` if it is allowed.
/// Only a confirmed in-zone location may start; "unknown" and "not accurate enough" are refused
/// too, otherwise switching off location would bypass the policy.
fn block_refusal(status: ZoneStatus) -> Option<&'static str> {
    match status {
        ZoneStatus::InZone => None,
        ZoneStatus::OutOfZone => Some(CODE_BLOCKED),
        ZoneStatus::NoLocation => Some(CODE_NO_LOCATION),
        ZoneStatus::Uncertain => Some(CODE_UNCERTAIN),
    }
}

/// Whether the site can block anybody: only an active site with coordinates can be stood in or
/// outside of, so a deactivated or location-less `block` site must not lock people out.
fn blocks(site: &Site) -> bool {
    site.zone_policy == ZonePolicy::Block && site.active && site::to_zone(site).is_some()
}

/// The early or late stop at the end of `events` (the person's events of one day up to and
/// including the stop, in time order): worked time so far against that weekday's contract, with
/// the break rule and margin of the school that applies (the same decision as the staff pages,
/// see [`stop_deviation_of`]).
async fn stop_deviation_at(
    conn: &mut PgConnection,
    ctx: &Context,
    person_id: Uuid,
    events: &[EventRow],
) -> Result<Option<StopDeviation>, ClockError> {
    let Some(stop) = events.last().filter(|e| e.kind == EventKind::Stop) else {
        return Ok(None);
    };
    let date = stop.server_ts.with_timezone(&ctx.tz).date_naive();
    let (scheduled, personal_break) = contract::day_terms(&mut *conn, person_id, date).await?;
    let days_off = DaysOff::load(&mut *conn, date, date).await?;
    let rules: HashMap<Uuid, BreakRule> =
        ctx.sites.iter().map(|s| (s.id, s.break_rule())).collect();
    let overrides: HashMap<Uuid, SignalOverrides> =
        ctx.sites.iter().map(|s| (s.id, s.overrides())).collect();
    let person_sites: Vec<Uuid> = ctx.sites.iter().map(|s| s.id).collect();
    let effective = apply_corrections(&raw_pairs(events), &[]);
    Ok(stop_deviation_of(
        events,
        &effective,
        &person_sites,
        &StopContext {
            rules: &rules,
            overrides: &overrides,
            organisation: &ctx.signals,
            days_off: &days_off,
            personal_break,
        },
        date,
        scheduled,
    ))
}

/// Classifies a fix against every active site. A fix that is in the zone of no site is classified
/// against the person's own sites instead, so a flagged event still names the nearest own site.
fn classify_at(fix: Option<&Fix>, ctx: &Context) -> domain::ZoneResult {
    let zones_of = |sites: &[Site]| -> Vec<_> {
        sites
            .iter()
            .filter(|s| s.active)
            .filter_map(site::to_zone)
            .collect()
    };
    let anywhere = classify(fix, &zones_of(&ctx.all_sites), &ctx.zone);
    if anywhere.status == ZoneStatus::InZone {
        anywhere
    } else {
        classify(fix, &zones_of(&ctx.sites), &ctx.zone)
    }
}

/// Handles a start/stop tap of `person_id` at server time `now`.
///
/// Zone policy: a person may start at any site of the organisation, so the zone check looks at
/// all active sites. If ANY of the person's own active sites with coordinates has the `block`
/// policy, a start is only accepted when the status is in-zone, at any site (the safest choice for
/// people who work at several sites). Stopping is
/// never blocked, so nobody is stuck in an open day. The read of the last event and the insert run
/// in one transaction under a per-person advisory lock, so concurrent taps cannot both be accepted.
pub async fn clock_for(
    pool: &PgPool,
    keys: &DataKeys,
    person_id: Uuid,
    kind: EventKind,
    fix: Option<FixDto>,
    client_ts: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<ClockResult, ClockError> {
    let ctx = context(pool, keys, person_id).await?;
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    time_event::lock_person(&mut tx, person_id).await?;
    let events = events_today(&mut *tx, person_id, ctx.tz, now).await?;
    let last = events.last();

    // Defence in depth: validation only covers finished days, but a validated day must never
    // receive a new event, whatever site it would be recorded at.
    let site_ids: Vec<Uuid> = ctx.sites.iter().map(|s| s.id).collect();
    if validation::is_validated(&mut *tx, &site_ids, now.with_timezone(&ctx.tz).date_naive())
        .await?
    {
        return Ok(ClockResult {
            kind: last.map_or(EventKind::Stop, |e| e.kind),
            at: last.map_or(now, |e| e.server_ts),
            zone_status: last.map_or(ZoneStatus::NoLocation, |e| e.zone_status),
            site_name: name_of(&ctx.all_sites, last.and_then(|e| e.site_id)),
            accepted: false,
            event_id: None,
            code: Some(CODE_DAY_CLOSED.to_string()),
            stop_deviation: None,
        });
    }
    let expected = next_action(last.map(|e| e.kind));

    if kind != expected {
        return Ok(ClockResult {
            kind: last.map_or(EventKind::Stop, |e| e.kind),
            at: last.map_or(now, |e| e.server_ts),
            zone_status: last.map_or(ZoneStatus::NoLocation, |e| e.zone_status),
            site_name: name_of(&ctx.all_sites, last.and_then(|e| e.site_id)),
            accepted: false,
            event_id: None,
            stop_deviation: None,
            code: Some(
                match kind {
                    EventKind::Start => CODE_ALREADY_STARTED,
                    EventKind::Stop => CODE_NOT_STARTED,
                }
                .to_string(),
            ),
        });
    }

    let fix = fix
        .map(|f| Fix {
            point: GeoPoint {
                lat: f.lat,
                lng: f.lng,
            },
            accuracy_m: f.accuracy_m,
        })
        .filter(|f| f.point.is_valid());
    let result = classify_at(fix.as_ref(), &ctx);
    let nearest = ctx.all_sites.iter().find(|s| Some(s.id) == result.site_id);

    // A refused start must not leave a trace (the transaction is dropped without commit).
    if kind == EventKind::Start
        && ctx.sites.iter().any(blocks)
        && let Some(message) = block_refusal(result.status)
    {
        return Ok(ClockResult {
            kind: last.map_or(EventKind::Stop, |e| e.kind),
            at: last.map_or(now, |e| e.server_ts),
            zone_status: result.status,
            site_name: nearest.map(|s| s.name.clone()),
            accepted: false,
            event_id: None,
            code: Some(message.to_string()),
            stop_deviation: None,
        });
    }

    let client_ts = client_ts.filter(|t| (*t - now).abs() <= MAX_CLIENT_SKEW);
    let row = time_event::append(
        &mut *tx,
        keys,
        NewEvent {
            person_id,
            kind,
            server_ts: now,
            client_ts,
            site_id: result.site_id,
            location: fix,
            zone_status: result.status,
            source: "personal",
        },
    )
    .await?;
    let stop_deviation = if kind == EventKind::Stop {
        let mut day = events;
        day.push(row.clone());
        stop_deviation_at(&mut tx, &ctx, person_id, &day).await?
    } else {
        None
    };
    tx.commit().await.map_err(RepoError::from)?;
    Ok(ClockResult {
        kind: row.kind,
        at: row.server_ts,
        zone_status: row.zone_status,
        site_name: nearest.map(|s| s.name.clone()),
        accepted: true,
        event_id: Some(row.id),
        code: None,
        stop_deviation,
    })
}

/// Adds the optional note of `person_id` to their own start or stop `event_id` of today (in the
/// organisation time zone) that was not in the zone, or to their stop that was early or late. One
/// note per event, never edited. Another person's event and an event of another day look the same
/// as an unknown one. A validated day takes no note.
pub async fn add_note_for(
    pool: &PgPool,
    keys: &DataKeys,
    person_id: Uuid,
    event_id: Uuid,
    text: &str,
    now: DateTime<Utc>,
) -> Result<(), ClockError> {
    let tz = settings::get_settings(pool).await?.timezone;
    let events = events_today(pool, person_id, tz, now).await?;
    let event = events
        .iter()
        .find(|e| e.id == event_id)
        .cloned()
        .ok_or(ClockError::NotFound)?;
    // A note explains what the manager sees: a start or stop outside the zone, or a stop that
    // was early or late.
    if event.zone_status == ZoneStatus::InZone {
        let ctx = context(pool, keys, person_id).await?;
        let upto: Vec<EventRow> = events
            .into_iter()
            .filter(|e| e.server_ts <= event.server_ts)
            .collect();
        let mut conn = pool.acquire().await.map_err(RepoError::from)?;
        if stop_deviation_at(&mut conn, &ctx, person_id, &upto)
            .await?
            .is_none()
        {
            return Err(ClockError::NoteInvalid);
        }
    }
    let note = free_text(text).ok_or(ClockError::NoteInvalid)?;
    // Like a tap, a note must not change a day a manager already validated: neither at the
    // event's own site nor at any other site of the person.
    let mut site_ids = role::employee_sites(pool, person_id).await?;
    site_ids.extend(event.site_id);
    let day = event.server_ts.with_timezone(&tz).date_naive();
    if validation::is_validated(pool, &site_ids, day).await? {
        return Err(ClockError::DayClosed);
    }
    if clock_note::add(pool, keys, event.id, person_id, note).await? {
        Ok(())
    } else {
        Err(ClockError::NoteExists)
    }
}

/// The day overview of `person_id` at `now`, using the break rule of their first employee site with
/// their own break of the weekday, if given.
pub async fn today_for(
    pool: &PgPool,
    keys: &DataKeys,
    person_id: Uuid,
    now: DateTime<Utc>,
) -> Result<TodayDto, ClockError> {
    let ctx = context(pool, keys, person_id).await?;
    let events = events_today(pool, person_id, ctx.tz, now).await?;
    let first_site = ctx.sites.first().ok_or(ClockError::NoSites)?;
    let (_, personal_break) =
        contract::day_terms(pool, person_id, now.with_timezone(&ctx.tz).date_naive()).await?;
    let rule = first_site.break_rule().with_personal(personal_break);
    let day: Vec<Event> = events
        .iter()
        .map(|e| Event {
            kind: e.kind,
            at: e.server_ts,
        })
        .collect();
    let summary = summarize_day(&day, &rule, now, false);
    let last = events.last();
    let site_id = last.and_then(|e| e.site_id).or(Some(first_site.id));
    // Nothing today but the last event overall is a start: an earlier day was never stopped.
    let stale_open_since = if events.is_empty() {
        time_event::last_event(pool, person_id)
            .await?
            .filter(|e| e.kind == EventKind::Start)
            .map(|e| e.server_ts.timestamp_millis())
    } else {
        None
    };
    Ok(TodayDto {
        next: next_action(last.map(|e| e.kind)),
        started_at: summary.first_start,
        last_stop: summary.last_stop,
        worked_minutes: summary.net_minutes,
        break_minutes: summary.break_minutes,
        break_rule_minutes: rule.minutes,
        break_after_minutes: rule.applies_after_minutes,
        open: summary.open,
        site_name: name_of(&ctx.all_sites, site_id),
        stale_open_since,
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use crypto::{BlindIndexKey, generate_key_line};
    use store::repo::person;
    use store::repo::role::Role;
    use store::repo::site::SiteInput;

    use super::*;

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }

    #[test]
    fn bounds_normal_day() {
        let (s, e) = today_bounds(Tz::Europe__Brussels, utc(2026, 6, 10, 10, 0));
        assert_eq!(s, utc(2026, 6, 9, 22, 0));
        assert_eq!(e, utc(2026, 6, 10, 22, 0));
    }

    #[test]
    fn bounds_use_local_date_not_utc_date() {
        // 23:30 UTC on 9 June is already 10 June in Brussels.
        let (s, _) = today_bounds(Tz::Europe__Brussels, utc(2026, 6, 9, 23, 30));
        assert_eq!(s, utc(2026, 6, 9, 22, 0));
    }

    #[test]
    fn bounds_spring_forward_day_is_23_hours() {
        // Sunday 29 March 2026.
        let (s, e) = today_bounds(Tz::Europe__Brussels, utc(2026, 3, 29, 12, 0));
        assert_eq!(s, utc(2026, 3, 28, 23, 0));
        assert_eq!(e, utc(2026, 3, 29, 22, 0));
        assert_eq!(e - s, Duration::hours(23));
    }

    #[test]
    fn bounds_fall_back_day_is_25_hours() {
        // Sunday 25 October 2026.
        let (s, e) = today_bounds(Tz::Europe__Brussels, utc(2026, 10, 25, 12, 0));
        assert_eq!(s, utc(2026, 10, 24, 22, 0));
        assert_eq!(e, utc(2026, 10, 25, 23, 0));
        assert_eq!(e - s, Duration::hours(25));
    }

    #[test]
    fn bounds_around_the_change_are_contiguous() {
        let tz = Tz::Europe__Brussels;
        let (_, end_sat) = today_bounds(tz, utc(2026, 3, 28, 12, 0));
        let (start_sun, end_sun) = today_bounds(tz, utc(2026, 3, 29, 12, 0));
        let (start_mon, _) = today_bounds(tz, utc(2026, 3, 30, 12, 0));
        assert_eq!(end_sat, start_sun);
        assert_eq!(end_sun, start_mon);
    }

    fn keys() -> DataKeys {
        DataKeys::parse(&generate_key_line(1)).unwrap()
    }

    fn input(policy: ZonePolicy) -> SiteInput {
        SiteInput {
            name: "School Noord".to_string(),
            address: None,
            lat: Some(51.0),
            lng: Some(4.0),
            radius_m: 120.0,
            break_minutes: 30,
            break_after_minutes: 360,
            zone_policy: policy,
            active: true,
        }
    }

    async fn seed(pool: &PgPool, k: &DataKeys, policy: ZonePolicy) -> Uuid {
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        let p = person::create_person(pool, k, &b, "Jan Peeters", None)
            .await
            .unwrap();
        let s = site::create_site(pool, k, &input(policy)).await.unwrap();
        role::assign(pool, p.id, Role::Employee, Some(s.id), None)
            .await
            .unwrap();
        p.id
    }

    fn here() -> Option<FixDto> {
        Some(FixDto {
            lat: 51.0,
            lng: 4.0,
            accuracy_m: 10.0,
        })
    }

    fn far() -> Option<FixDto> {
        Some(FixDto {
            lat: 51.1,
            lng: 4.0,
            accuracy_m: 10.0,
        })
    }

    const T0: fn() -> DateTime<Utc> = || utc(2026, 3, 10, 7, 30);

    async fn tap(
        pool: &PgPool,
        k: &DataKeys,
        p: Uuid,
        kind: EventKind,
        fix: Option<FixDto>,
        at: DateTime<Utc>,
    ) -> ClockResult {
        clock_for(pool, k, p, kind, fix, None, at).await.unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn start_in_zone_is_recorded(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        assert!(r.accepted);
        assert_eq!(r.kind, EventKind::Start);
        assert_eq!(r.at, T0());
        assert_eq!(r.zone_status, ZoneStatus::InZone);
        assert_eq!(r.site_name.as_deref(), Some("School Noord"));
        let audit: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(audit, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn double_start_is_rejected_without_insert(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Start,
            here(),
            T0() + Duration::seconds(2),
        )
        .await;
        assert!(!r.accepted);
        assert_eq!(r.kind, EventKind::Start);
        assert_eq!(r.at, T0());
        assert!(r.code.is_some());
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM time_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stop_without_start_is_rejected(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Stop, here(), T0()).await;
        assert!(!r.accepted);
        assert_eq!(r.kind, EventKind::Stop);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stop_after_start_is_recorded(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        let at = T0() + Duration::hours(4);
        let r = tap(&pool, &k, p, EventKind::Stop, here(), at).await;
        assert!(r.accepted);
        assert_eq!(r.kind, EventKind::Stop);
        // A new day starts again with a start.
        let next = tap(
            &pool,
            &k,
            p,
            EventKind::Start,
            here(),
            T0() + Duration::days(1),
        )
        .await;
        assert!(next.accepted);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn out_of_zone_is_flagged_under_flag_policy(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, far(), T0()).await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::OutOfZone);
        assert_eq!(r.site_name.as_deref(), Some("School Noord"));
    }

    async fn event_count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM time_event")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    fn inaccurate() -> Option<FixDto> {
        Some(FixDto {
            lat: 51.0,
            lng: 4.0,
            accuracy_m: 5000.0,
        })
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn block_policy_refuses_out_of_zone_start(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Block).await;
        let r = tap(&pool, &k, p, EventKind::Start, far(), T0()).await;
        assert!(!r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::OutOfZone);
        assert_eq!(r.code.as_deref(), Some("clock-blocked"));
        assert_eq!(event_count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn block_policy_refuses_start_without_location(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Block).await;
        let r = tap(&pool, &k, p, EventKind::Start, None, T0()).await;
        assert!(!r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::NoLocation);
        assert_eq!(r.code.as_deref(), Some("clock-no-location"));
        assert_eq!(event_count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn block_policy_refuses_uncertain_start(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Block).await;
        let r = tap(&pool, &k, p, EventKind::Start, inaccurate(), T0()).await;
        assert!(!r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::Uncertain);
        assert_eq!(r.code.as_deref(), Some("clock-uncertain"));
        assert_eq!(event_count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn block_policy_accepts_in_zone_start_and_never_blocks_stop(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Block).await;
        assert!(
            tap(&pool, &k, p, EventKind::Start, here(), T0())
                .await
                .accepted
        );
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            None,
            T0() + Duration::hours(1),
        )
        .await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::NoLocation);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn flag_policy_never_refuses(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, None, T0()).await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::NoLocation);
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            inaccurate(),
            T0() + Duration::hours(1),
        )
        .await;
        assert!(r.accepted);
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Start,
            inaccurate(),
            T0() + Duration::hours(2),
        )
        .await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::Uncertain);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn any_blocking_site_makes_the_person_blocked(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        // A second site of the same person, far from the first, with the block policy.
        let mut other = input(ZonePolicy::Block);
        other.name = "School Zuid".to_string();
        other.lat = Some(52.0);
        let s2 = site::create_site(&pool, &k, &other).await.unwrap();
        role::assign(&pool, p, Role::Employee, Some(s2.id), None)
            .await
            .unwrap();
        // Standing at the (flag) first site without a location is still refused.
        let r = tap(&pool, &k, p, EventKind::Start, None, T0()).await;
        assert!(!r.accepted);
        assert_eq!(event_count(&pool).await, 0);
        let r = tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::InZone);
    }

    /// A site of the organisation the person does not work at, north of the person's own site.
    async fn seed_other_site(pool: &PgPool, k: &DataKeys, policy: ZonePolicy) -> Uuid {
        let mut other = input(policy);
        other.name = "School Zuid".to_string();
        other.lat = Some(52.0);
        site::create_site(pool, k, &other).await.unwrap().id
    }

    fn at_other_site() -> Option<FixDto> {
        Some(FixDto {
            lat: 52.0,
            lng: 4.0,
            accuracy_m: 10.0,
        })
    }

    async fn recorded_site(pool: &PgPool) -> Option<Uuid> {
        sqlx::query_scalar("SELECT site_id FROM time_event")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_start_at_another_site_is_in_zone_and_records_that_site(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let other = seed_other_site(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, at_other_site(), T0()).await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::InZone);
        assert_eq!(r.site_name.as_deref(), Some("School Zuid"));
        assert_eq!(recorded_site(&pool).await, Some(other));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn block_policy_accepts_a_start_in_the_zone_of_another_site(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Block).await;
        let other = seed_other_site(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, at_other_site(), T0()).await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::InZone);
        assert_eq!(recorded_site(&pool).await, Some(other));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn block_policy_still_refuses_a_start_outside_every_site(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Block).await;
        seed_other_site(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, far(), T0()).await;
        assert!(!r.accepted);
        assert_eq!(r.code.as_deref(), Some("clock-blocked"));
        assert_eq!(event_count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_block_site_of_someone_else_blocks_nobody_else(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        seed_other_site(&pool, &k, ZonePolicy::Block).await;
        let r = tap(&pool, &k, p, EventKind::Start, far(), T0()).await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::OutOfZone);
    }

    /// Six simultaneous taps of the same kind; returns how many were accepted.
    async fn fire_six(
        pool: &PgPool,
        k: &DataKeys,
        p: Uuid,
        kind: EventKind,
        at: DateTime<Utc>,
    ) -> usize {
        let one = |i: i64| async move {
            clock_for(
                pool,
                k,
                p,
                kind,
                here(),
                None,
                at + Duration::milliseconds(i),
            )
            .await
            .unwrap()
        };
        let results = tokio::join!(one(0), one(1), one(2), one(3), one(4), one(5));
        [
            results.0, results.1, results.2, results.3, results.4, results.5,
        ]
        .iter()
        .filter(|r| r.accepted)
        .count()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_starts_store_exactly_one_event(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        assert_eq!(fire_six(&pool, &k, p, EventKind::Start, T0()).await, 1);
        assert_eq!(event_count(&pool).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_stops_store_exactly_one_event(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        let at = T0() + Duration::hours(1);
        assert_eq!(fire_six(&pool, &k, p, EventKind::Stop, at).await, 1);
        assert_eq!(event_count(&pool).await, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn no_location_is_stored_as_no_location(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, None, T0()).await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::NoLocation);
        let (status, loc): (String, Option<Vec<u8>>) =
            sqlx::query_as("SELECT zone_status, location_enc FROM time_event")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(status, "no_location");
        assert!(loc.is_none());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn person_without_site_is_refused(pool: PgPool) {
        let k = keys();
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        let p = person::create_person(&pool, &k, &b, "Jan Peeters", None)
            .await
            .unwrap();
        let r = clock_for(&pool, &k, p.id, EventKind::Start, here(), None, T0()).await;
        assert!(matches!(r, Err(ClockError::NoSites)));
        assert!(matches!(
            today_for(&pool, &k, p.id, T0()).await,
            Err(ClockError::NoSites)
        ));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn client_ts_is_kept_unless_far_off(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let near = T0() - Duration::minutes(3);
        clock_for(&pool, &k, p, EventKind::Start, here(), Some(near), T0())
            .await
            .unwrap();
        let far_off = T0() + Duration::days(3);
        clock_for(
            &pool,
            &k,
            p,
            EventKind::Stop,
            here(),
            Some(far_off),
            T0() + Duration::hours(1),
        )
        .await
        .unwrap();
        let ts: Vec<Option<DateTime<Utc>>> =
            sqlx::query_scalar("SELECT client_ts FROM time_event ORDER BY server_ts")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(ts, vec![Some(near), None]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stale_open_day_is_reported_but_next_action_stays_start(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        assert_eq!(
            today_for(&pool, &k, p, T0())
                .await
                .unwrap()
                .stale_open_since,
            None
        );
        tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        // Same day: a normal open day, not stale.
        let same = today_for(&pool, &k, p, T0() + Duration::hours(2))
            .await
            .unwrap();
        assert!(same.open);
        assert_eq!(same.stale_open_since, None);
        // Next day, never stopped.
        let next_day = T0() + Duration::days(1);
        let t = today_for(&pool, &k, p, next_day).await.unwrap();
        assert_eq!(t.stale_open_since, Some(T0().timestamp_millis()));
        assert_eq!(t.next, EventKind::Start);
        assert!(!t.open);
        // Starting again today clears the flag from today's view.
        tap(&pool, &k, p, EventKind::Start, here(), next_day).await;
        let t = today_for(&pool, &k, p, next_day + Duration::hours(1))
            .await
            .unwrap();
        assert_eq!(t.stale_open_since, None);
        assert!(t.open);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stopped_previous_day_is_not_stale(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            here(),
            T0() + Duration::hours(4),
        )
        .await;
        let t = today_for(&pool, &k, p, T0() + Duration::days(1))
            .await
            .unwrap();
        assert_eq!(t.stale_open_since, None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn my_today_totals(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let empty = today_for(&pool, &k, p, T0()).await.unwrap();
        assert_eq!(empty.next, EventKind::Start);
        assert!(!empty.open);
        assert_eq!(empty.started_at, None);
        assert_eq!(empty.site_name.as_deref(), Some("School Noord"));

        tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        let open = today_for(&pool, &k, p, T0() + Duration::hours(2))
            .await
            .unwrap();
        assert_eq!(open.next, EventKind::Stop);
        assert!(open.open);
        assert_eq!(open.started_at, Some(T0()));
        assert_eq!(open.worked_minutes, 120);
        assert_eq!(open.break_minutes, 0);

        // 8 hours gross reaches the 6 hour threshold: 30 minutes break deducted.
        let stop = T0() + Duration::hours(8);
        tap(&pool, &k, p, EventKind::Stop, here(), stop).await;
        let done = today_for(&pool, &k, p, stop + Duration::minutes(1))
            .await
            .unwrap();
        assert_eq!(done.next, EventKind::Start);
        assert!(!done.open);
        assert_eq!(done.last_stop, Some(stop));
        assert_eq!(done.break_minutes, 30);
        assert_eq!(done.worked_minutes, 8 * 60 - 30);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deactivated_or_coordinate_less_block_sites_block_nobody(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let mut inactive = input(ZonePolicy::Block);
        inactive.name = "School Oud".to_string();
        inactive.active = false;
        let mut no_coordinates = input(ZonePolicy::Block);
        no_coordinates.name = "School Nieuw".to_string();
        no_coordinates.lat = None;
        no_coordinates.lng = None;
        for extra in [inactive, no_coordinates] {
            let s = site::create_site(&pool, &k, &extra).await.unwrap();
            role::assign(&pool, p, Role::Employee, Some(s.id), None)
                .await
                .unwrap();
        }
        // No location at all: allowed (and flagged), because only the flag site counts.
        let r = tap(&pool, &k, p, EventKind::Start, None, T0()).await;
        assert!(r.accepted);
        assert_eq!(r.zone_status, ZoneStatus::NoLocation);
    }

    const NOTE: &str = "uitstap met de klas";

    #[sqlx::test(migrations = "../../migrations")]
    async fn clock_result_carries_the_event_id_only_when_accepted(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, far(), T0()).await;
        let id: Uuid = sqlx::query_scalar("SELECT id FROM time_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(r.event_id, Some(id));
        let refused = tap(&pool, &k, p, EventKind::Start, far(), T0()).await;
        assert!(!refused.accepted);
        assert_eq!(refused.event_id, None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_note_is_added_once_to_an_own_flagged_event_of_today(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let start = tap(&pool, &k, p, EventKind::Start, None, T0()).await;
        let e = start.event_id.unwrap();
        let later = T0() + Duration::minutes(5);
        add_note_for(&pool, &k, p, e, &format!("  {NOTE} "), later)
            .await
            .unwrap();
        let notes = store::repo::clock_note::notes_for_events(&pool, &k, &[e])
            .await
            .unwrap();
        assert_eq!(notes[&e], NOTE);
        // One note per event; the first one stays.
        assert!(matches!(
            add_note_for(&pool, &k, p, e, "iets anders", later).await,
            Err(ClockError::NoteExists)
        ));
        // A note is no audit row: it is the employee's own action.
        let audit: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(audit, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_note_is_refused_in_zone_for_others_on_other_days_and_when_too_short(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        let other = person::create_person(&pool, &k, &b, "Mia Maes", None)
            .await
            .unwrap()
            .id;
        let in_zone = tap(&pool, &k, p, EventKind::Start, here(), T0())
            .await
            .event_id
            .unwrap();
        let out = tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            far(),
            T0() + Duration::hours(1),
        )
        .await
        .event_id
        .unwrap();
        let soon = T0() + Duration::hours(2);
        assert!(matches!(
            add_note_for(&pool, &k, p, in_zone, NOTE, soon).await,
            Err(ClockError::NoteInvalid)
        ));
        for text in ["ab", "   ", &"x".repeat(501)] {
            assert!(matches!(
                add_note_for(&pool, &k, p, out, text, soon).await,
                Err(ClockError::NoteInvalid)
            ));
        }
        assert!(matches!(
            add_note_for(&pool, &k, other, out, NOTE, soon).await,
            Err(ClockError::NotFound)
        ));
        assert!(matches!(
            add_note_for(&pool, &k, p, Uuid::new_v4(), NOTE, soon).await,
            Err(ClockError::NotFound)
        ));
        // The next local day is too late (Brussels midnight is 23:00 UTC in March).
        assert!(matches!(
            add_note_for(&pool, &k, p, out, NOTE, utc(2026, 3, 10, 23, 0)).await,
            Err(ClockError::NotFound)
        ));
        // Same day, late evening, still fine.
        add_note_for(&pool, &k, p, out, NOTE, utc(2026, 3, 10, 22, 59))
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_note_is_refused_once_the_day_is_validated(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let e = tap(&pool, &k, p, EventKind::Start, far(), T0())
            .await
            .event_id
            .unwrap();
        let site_id = role::employee_sites(&pool, p).await.unwrap()[0];
        let mut conn = pool.acquire().await.unwrap();
        let day = T0().date_naive();
        validation::validate(&mut conn, site_id, day, day, p)
            .await
            .unwrap()
            .unwrap();
        drop(conn);
        let r = add_note_for(&pool, &k, p, e, NOTE, T0() + Duration::minutes(5)).await;
        assert!(
            matches!(r, Err(ClockError::DayClosed)),
            "a validated day takes no note"
        );
        assert!(matches!(
            to_server_error(ClockError::DayClosed),
            ServerFnError::ServerError { code: 409, .. }
        ));
        let notes: i64 = sqlx::query_scalar("SELECT count(*) FROM clock_note")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(notes, 0);
    }

    async fn give_contract(pool: &PgPool, person: Uuid, minutes: u32) {
        let mut conn = pool.acquire().await.unwrap();
        contract::set_schedule(&mut conn, person, &[minutes; 7])
            .await
            .unwrap();
    }

    async fn set_margin(pool: &PgPool, margin: u32) {
        settings::update_signals(
            pool,
            &SignalSettings {
                difference_margin_minutes: margin,
                ..SignalSettings::default()
            },
        )
        .await
        .unwrap();
    }

    /// Starts at 07:30 UTC on `day` of March 2026 and stops at `stop` (UTC); with the 30 minute
    /// break after 6 hours the worked time is the elapsed time less 30 minutes.
    async fn stop_at(
        pool: &PgPool,
        k: &DataKeys,
        p: Uuid,
        day: u32,
        stop: (u32, u32),
    ) -> ClockResult {
        tap(
            pool,
            k,
            p,
            EventKind::Start,
            here(),
            utc(2026, 3, day, 7, 30),
        )
        .await;
        tap(
            pool,
            k,
            p,
            EventKind::Stop,
            here(),
            utc(2026, 3, day, stop.0, stop.1),
        )
        .await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_personal_break_changes_the_stop_deviation_at_clock_time(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        give_contract(&pool, p, 480).await;
        set_margin(&pool, 5).await;
        // Tuesday 10 March: no break at all; Wednesday 11 follows the school's 30 minutes.
        let mut conn = pool.acquire().await.unwrap();
        contract::set_breaks(&mut conn, p, &[None, Some(0), None, None, None, None, None])
            .await
            .unwrap();
        drop(conn);
        // 07:30-16:00 is 510 gross: 510 net without a break (30 late), 480 net with the school's.
        let own = stop_at(&pool, &k, p, 10, (16, 0)).await;
        assert_eq!(own.stop_deviation, Some(StopDeviation::Late(30)));
        let school = stop_at(&pool, &k, p, 11, (16, 0)).await;
        assert_eq!(school.stop_deviation, None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_personal_break_is_used_in_the_day_overview_of_the_employee(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let mut conn = pool.acquire().await.unwrap();
        contract::set_schedule(&mut conn, p, &[480; 7])
            .await
            .unwrap();
        contract::set_breaks(
            &mut conn,
            p,
            &[None, Some(45), None, None, None, None, None],
        )
        .await
        .unwrap();
        drop(conn);
        tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        let stop = T0() + Duration::hours(8);
        tap(&pool, &k, p, EventKind::Stop, here(), stop).await;
        // Tuesday: 480 gross, 45 minutes break instead of the school's 30.
        let t = today_for(&pool, &k, p, stop + Duration::minutes(1))
            .await
            .unwrap();
        assert_eq!(
            (t.break_rule_minutes, t.break_minutes, t.worked_minutes),
            (45, 45, 435)
        );
        // The next day has none of its own: the school's rule.
        let next = today_for(&pool, &k, p, stop + Duration::days(1))
            .await
            .unwrap();
        assert_eq!(next.break_rule_minutes, 30);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_stop_outside_the_margin_says_how_early_or_late(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        give_contract(&pool, p, 480).await;
        set_margin(&pool, 5).await;
        let r = stop_at(&pool, &k, p, 10, (15, 35)).await;
        assert!(r.accepted, "the stop is recorded first");
        assert_eq!(r.stop_deviation, Some(StopDeviation::Early(25)));
        // A start never carries a deviation. Started again, the day's worked time counts all its
        // stops: 07:30-15:35 and 16:00-16:40 is 525 gross, 495 net, 15 over.
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Start,
            here(),
            utc(2026, 3, 10, 16, 0),
        )
        .await;
        assert_eq!(r.stop_deviation, None);
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            here(),
            utc(2026, 3, 10, 16, 40),
        )
        .await;
        assert_eq!(r.stop_deviation, Some(StopDeviation::Late(15)));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_stop_within_the_margin_or_without_contract_gives_no_signal(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        set_margin(&pool, 5).await;
        // No contract: nothing to compare with.
        assert_eq!(stop_at(&pool, &k, p, 9, (12, 0)).await.stop_deviation, None);
        give_contract(&pool, p, 480).await;
        // Exactly at the margin (5 minutes over) is on time.
        assert_eq!(
            stop_at(&pool, &k, p, 10, (16, 5)).await.stop_deviation,
            None
        );
        // Another stop that day makes it 6 over: outside.
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Start,
            here(),
            utc(2026, 3, 10, 16, 6),
        )
        .await;
        assert!(r.accepted);
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            here(),
            utc(2026, 3, 10, 16, 7),
        )
        .await;
        assert_eq!(r.stop_deviation, Some(StopDeviation::Late(6)));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_reason_of_an_early_stop_is_stored_encrypted_and_refused_otherwise(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        give_contract(&pool, p, 480).await;
        set_margin(&pool, 5).await;
        let r = stop_at(&pool, &k, p, 10, (15, 35)).await;
        let stop = r.event_id.unwrap();
        let later = utc(2026, 3, 10, 16, 0);
        // The same checks as for any note: length and characters.
        for text in ["ab", "dok\u{0}ter", "dok\u{202e}ter"] {
            assert!(matches!(
                add_note_for(&pool, &k, p, stop, text, later).await,
                Err(ClockError::NoteInvalid)
            ));
        }
        add_note_for(&pool, &k, p, stop, "dokter", later)
            .await
            .unwrap();
        let raw: Vec<u8> =
            sqlx::query_scalar("SELECT note_enc FROM clock_note WHERE event_id = $1")
                .bind(stop)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!raw.windows(6).any(|w| w == b"dokter"));
        let notes = store::repo::clock_note::notes_for_events(&pool, &k, &[stop])
            .await
            .unwrap();
        assert_eq!(notes[&stop], "dokter");
        assert!(matches!(
            add_note_for(&pool, &k, p, stop, "iets anders", later).await,
            Err(ClockError::NoteExists)
        ));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_stop_within_the_margin_and_a_start_take_no_reason(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        give_contract(&pool, p, 480).await;
        set_margin(&pool, 5).await;
        let start = tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        let stop = tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            here(),
            utc(2026, 3, 10, 16, 0),
        )
        .await;
        assert_eq!(stop.stop_deviation, None);
        let later = utc(2026, 3, 10, 17, 0);
        for id in [start.event_id.unwrap(), stop.event_id.unwrap()] {
            assert!(matches!(
                add_note_for(&pool, &k, p, id, NOTE, later).await,
                Err(ClockError::NoteInvalid)
            ));
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_reason_of_an_early_stop_is_refused_once_the_day_is_validated(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        give_contract(&pool, p, 480).await;
        let stop = stop_at(&pool, &k, p, 10, (15, 35)).await.event_id.unwrap();
        let site_id = role::employee_sites(&pool, p).await.unwrap()[0];
        let mut conn = pool.acquire().await.unwrap();
        let day = T0().date_naive();
        validation::validate(&mut conn, site_id, day, day, p)
            .await
            .unwrap()
            .unwrap();
        drop(conn);
        assert!(matches!(
            add_note_for(&pool, &k, p, stop, NOTE, utc(2026, 3, 10, 16, 0)).await,
            Err(ClockError::DayClosed)
        ));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_early_stop_outside_the_zone_has_both_signals_and_one_note(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        give_contract(&pool, p, 480).await;
        tap(&pool, &k, p, EventKind::Start, here(), T0()).await;
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            far(),
            utc(2026, 3, 10, 15, 35),
        )
        .await;
        assert_eq!(r.zone_status, ZoneStatus::OutOfZone);
        assert_eq!(r.stop_deviation, Some(StopDeviation::Early(25)));
        let stop = r.event_id.unwrap();
        let later = utc(2026, 3, 10, 16, 0);
        add_note_for(&pool, &k, p, stop, NOTE, later).await.unwrap();
        assert!(matches!(
            add_note_for(&pool, &k, p, stop, NOTE, later).await,
            Err(ClockError::NoteExists)
        ));
    }

    /// Every column of every table in the public schema as text, concatenated.
    async fn dump_all_tables(pool: &PgPool) -> String {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables \
             WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        let mut dump = String::new();
        for table in tables {
            let rows: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT string_agg(t::text, ' ') FROM \"{table}\" t"
            )))
            .fetch_one(pool)
            .await
            .unwrap();
            dump.push_str(&rows.unwrap_or_default());
        }
        dump
    }

    const MESSAGE: &str = "Vergeet de oudercontacten van morgen niet";

    #[sqlx::test(migrations = "../../migrations")]
    async fn no_table_holds_the_note_the_name_or_a_message_in_plaintext(pool: PgPool) {
        use crate::api::messages::AudienceDto;
        use crate::server::{messages, staff::StaffEnv};
        use store::repo::role;

        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let r = tap(&pool, &k, p, EventKind::Start, far(), T0()).await;
        add_note_for(&pool, &k, p, r.event_id.unwrap(), NOTE, T0())
            .await
            .unwrap();
        // The reason of an early stop is free text too.
        give_contract(&pool, p, 480).await;
        let stop = tap(
            &pool,
            &k,
            p,
            EventKind::Stop,
            far(),
            utc(2026, 3, 10, 12, 0),
        )
        .await;
        assert!(stop.stop_deviation.is_some());
        add_note_for(
            &pool,
            &k,
            p,
            stop.event_id.unwrap(),
            "tandarts ouderavond",
            utc(2026, 3, 10, 12, 5),
        )
        .await
        .unwrap();
        // HR sends a message of every audience: the body is free text too.
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        let hr = person::create_person(&pool, &k, &b, "Hanna Hr", None)
            .await
            .unwrap()
            .id;
        role::assign(&pool, hr, Role::Hr, None, None).await.unwrap();
        let scope = role::scope_from_roles(hr, &role::roles_of(&pool, hr).await.unwrap()).unwrap();
        let site_id = role::employee_sites(&pool, p).await.unwrap()[0];
        let env = StaffEnv {
            pool: &pool,
            keys: &k,
            blind: &b,
            app_origin: "https://tijd.example.org",
        };
        for audience in [
            AudienceDto::Person { person_id: p },
            AudienceDto::Site { site_id },
            AudienceDto::Organisation,
        ] {
            messages::send(&env, &scope, audience, MESSAGE)
                .await
                .unwrap();
        }
        // An admin supersedes an export: the reason is free text too.
        let batch = store::repo::export_batch::insert(
            &pool,
            &store::repo::export_batch::NewBatch {
                profile: "generic-csv",
                profile_sha256: &"a".repeat(64),
                period_from: chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap(),
                period_to: chrono::NaiveDate::from_ymd_opt(2026, 3, 6).unwrap(),
                site_ids: &[site_id],
                steering_group_ids: None,
                validated_site_ids: &[site_id],
                time_basis: "registered",
                row_count: 1,
                sha256: &"b".repeat(64),
                created_by: Some(hr),
                api_key_id: None,
            },
        )
        .await
        .unwrap();
        store::repo::export_batch::supersede(&pool, &k, batch.id, hr, "heropenreden van payroll")
            .await
            .unwrap();
        // HR links the person to a steering group: ids and dates only.
        let group = store::repo::steering_group::create(&pool, "1234", "Basisschool Noord")
            .await
            .unwrap();
        crate::server::steering_groups::set_person_steering_group(
            &env,
            &scope,
            p,
            Some(site_id),
            Some(group.id),
            None,
            T0(),
        )
        .await
        .unwrap();
        let dump = dump_all_tables(&pool).await.to_lowercase();
        assert!(dump.contains("out_of_zone"), "the dump covers time_event");
        assert!(
            dump.contains("person.steering_group_changed"),
            "the dump covers person_steering_group"
        );
        assert!(dump.contains("generic-csv"), "the dump covers export_batch");
        assert!(dump.contains("message.sent"), "the dump covers audit_log");
        for needle in [
            "uitstap",
            "klas",
            "ouderavond",
            "peeters",
            "oudercontacten",
            "vergeet",
            "heropenreden",
        ] {
            assert!(!dump.contains(needle), "plaintext {needle} in the database");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_validated_day_receives_no_event(pool: PgPool) {
        let k = keys();
        let p = seed(&pool, &k, ZonePolicy::Flag).await;
        let site_id = role::employee_sites(&pool, p).await.unwrap()[0];
        let mut conn = pool.acquire().await.unwrap();
        // Normally unreachable (only finished days are validated); the guard holds regardless.
        let day = T0().date_naive();
        validation::validate(&mut conn, site_id, day, day, p)
            .await
            .unwrap()
            .unwrap();
        drop(conn);
        for kind in [EventKind::Start, EventKind::Stop] {
            let r = tap(&pool, &k, p, kind, here(), T0()).await;
            assert!(!r.accepted);
            assert_eq!(r.code.as_deref(), Some("clock-day-closed"));
        }
        assert_eq!(event_count(&pool).await, 0);
        // The next day is open again.
        let r = tap(
            &pool,
            &k,
            p,
            EventKind::Start,
            here(),
            T0() + Duration::days(1),
        )
        .await;
        assert!(r.accepted);
    }
}
