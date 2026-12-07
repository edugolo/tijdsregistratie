//! Web Push notices for managers and HR, on the channel of `push`. Two kinds, found by a run
//! every minute (never in a request: clocking does not wait for push):
//!
//! - **An early or late stop** goes to the managers of the school that decides the day (the school
//!   of its first event, else the person's own schools), a few minutes after the stop, so a reason
//!   given on the result screen can be mentioned ("Er is een reden."). HR and admins do not get it
//!   for every stop. The text names the employee, decrypted at send time; it only exists in the
//!   encrypted push payload and is never stored. The reason itself is never part of it.
//! - **A follow-up period that closed** goes, on the first morning of the next period, to every
//!   manager (for their schools) and HR member (for all) with at least one person outside the
//!   margin, with how many.
//!
//! Both are claimed before they are sent (`push_event_notice` per stop, `push_notice_sent` per
//! period), so several app instances never both send one; a claim is given back when nothing could
//! be delivered. One switch per person decides: a person with a subscription gets everything that
//! concerns them, whatever their roles.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeDelta, Timelike, Utc};
use domain::{FollowUpPeriod, StopDeviation};
use i18n_embed_fl::fl;
use push::{Notice, Transport};
use sqlx::PgPool;
use store::repo::push as repo;
use store::repo::role::{ScopeKind, StaffScope};
use store::repo::{clock_note, person, settings, site};
use uuid::Uuid;

use super::follow_up::{self, closed_on_eve};
use super::hours::{self, local_date};
use super::push::{Deliveries, MAX_PER_RUN, Sender, spawn_scheduler};
use super::staff::{Result, StaffEnv, StaffError, day_statuses};
use super::state::AppState;
use crate::client::fmt::{day_label, month_name};
use crate::client::i18n::{LANGUAGE_LOADER, format_duration};

/// The kind of the stop notice in `push_event_notice`.
pub const STOP_KIND: &str = "stop-deviation";
const RUN_EVERY: Duration = Duration::from_secs(60);
const FIRST_RUN_AFTER: Duration = Duration::from_secs(45);
/// A stop is told about this long after it happened, so its reason can be mentioned.
const STOP_DELAY_MINUTES: i64 = 10;
/// The follow-up notice goes out from this local hour on the first day of the next period.
const FOLLOW_UP_FROM_HOUR: u32 = 7;
const FOLLOW_UP_URL: &str = "/beheer/uren?tab=opvolging";
const PERIODS: [FollowUpPeriod; 3] = [
    FollowUpPeriod::Week,
    FollowUpPeriod::TwoWeeks,
    FollowUpPeriod::Month,
];

/// Starts the background task when Web Push is configured (`forgot_stop::spawn` logs when not).
/// Must be called inside the tokio runtime.
pub fn spawn(state: &AppState) {
    let Some(service) = state.push.clone() else {
        return;
    };
    let state = state.clone();
    spawn_scheduler("staff-notices", FIRST_RUN_AFTER, RUN_EVERY, move || {
        let state = state.clone();
        let sender = service.sender.clone();
        async move {
            let env = StaffEnv::new(&state);
            run(&env, &sender, Utc::now()).await
        }
    });
}

/// One run at `now`: both kinds. Returns how many notices were delivered to at least one browser.
pub async fn run<T: Transport + 'static>(
    env: &StaffEnv<'_>,
    sender: &Sender<T>,
    now: DateTime<Utc>,
) -> Result<usize> {
    let stops = run_stop_notices(env, sender, now).await;
    let follow_ups = run_follow_up_notices(env, sender, now).await;
    Ok(stops? + follow_ups?)
}

// --- early or late stop ---

/// The notice for a stop of `name`, which left the day outside the margin. `has_reason` says that
/// the employee gave one; its text never travels. Tapping it opens Vandaag.
pub fn stop_notice(name: &str, deviation: StopDeviation, has_reason: bool, event: Uuid) -> Notice {
    let duration = format_duration(deviation.minutes());
    let (title, mut body) = match deviation {
        StopDeviation::Early(_) => (
            fl!(LANGUAGE_LOADER, "push-stop-early-title"),
            fl!(
                LANGUAGE_LOADER,
                "push-stop-early-body",
                name = name,
                duration = duration
            ),
        ),
        StopDeviation::Late(_) => (
            fl!(LANGUAGE_LOADER, "push-stop-late-title"),
            fl!(
                LANGUAGE_LOADER,
                "push-stop-late-body",
                name = name,
                duration = duration
            ),
        ),
    };
    if has_reason {
        body.push(' ');
        body.push_str(&fl!(LANGUAGE_LOADER, "push-stop-reason"));
    }
    Notice {
        title,
        body,
        url: "/beheer".to_string(),
        tag: format!("{STOP_KIND}-{event}"),
    }
}

/// A stop to tell one manager about.
struct StopNews {
    manager: Uuid,
    employee: Uuid,
    event: Uuid,
    deviation: StopDeviation,
}

/// Gives the claim of one stop notice back.
async fn release_stop(pool: &PgPool, manager: Uuid, event: Uuid) {
    if let Err(e) = repo::release_event_notice(pool, manager, event, STOP_KIND).await {
        tracing::warn!(error = %e, "stop-deviation claim not released");
    }
}

/// Gives the claims of all `claimed` stop notices back.
async fn release_stops(pool: &PgPool, claimed: &[StopNews]) {
    for item in claimed {
        release_stop(pool, item.manager, item.event).await;
    }
}

/// The names of the employees and the events that have a reason, for the claimed notices.
async fn stop_texts(
    env: &StaffEnv<'_>,
    claimed: &[StopNews],
) -> Result<(HashMap<Uuid, String>, HashSet<Uuid>)> {
    let mut employees: Vec<Uuid> = claimed.iter().map(|n| n.employee).collect();
    employees.sort();
    employees.dedup();
    let mut events: Vec<Uuid> = claimed.iter().map(|n| n.event).collect();
    events.sort();
    events.dedup();
    let names = person::display_names(env.pool, env.keys, &employees).await?;
    let with_reason = clock_note::notes_for_events(env.pool, env.keys, &events)
        .await?
        .into_keys()
        .collect();
    Ok((names, with_reason))
}

/// The early and late stops of today that are settled (at least [`STOP_DELAY_MINUTES`] old) and
/// not yet told to the managers of the school that decides the day. At most [`MAX_PER_RUN`] per
/// run, the rest follows in the next one.
async fn run_stop_notices<T: Transport + 'static>(
    env: &StaffEnv<'_>,
    sender: &Sender<T>,
    now: DateTime<Utc>,
) -> Result<usize> {
    // Sorted by person, so the schools of one manager follow each other.
    let managed = repo::subscribed_managers(env.pool).await?;
    if managed.is_empty() {
        return Ok(0);
    }
    let mut sites: Vec<Uuid> = managed.iter().map(|(_, site)| *site).collect();
    sites.sort();
    sites.dedup();
    let employees = person::ids_for_sites(env.pool, &sites).await?;
    let statuses = day_statuses(env, &employees, now).await?;
    let own_sites = hours::employee_sites_of(env.pool, &employees).await?;
    let settled = now - TimeDelta::minutes(STOP_DELAY_MINUTES);

    let mut news = Vec::new();
    for (employee, status) in employees.iter().zip(&statuses) {
        let (Some(deviation), Some(event), Some(at)) =
            (status.stop, status.flagged, status.stop_at)
        else {
            continue;
        };
        if at > settled {
            continue;
        }
        // The school that decides the day; without a recorded event the person's own schools.
        let deciding: Vec<Uuid> = match status.day_site {
            Some(site) => vec![site],
            None => own_sites.get(employee).cloned().unwrap_or_default(),
        };
        let mut managers: Vec<Uuid> = managed
            .iter()
            .filter(|(manager, site)| manager != employee && deciding.contains(site))
            .map(|(manager, _)| *manager)
            .collect();
        managers.dedup();
        news.extend(managers.into_iter().map(|manager| StopNews {
            manager,
            employee: *employee,
            event,
            deviation,
        }));
    }

    let mut claimed: Vec<StopNews> = Vec::new();
    for item in news {
        if claimed.len() >= MAX_PER_RUN {
            break;
        }
        match repo::claim_event_notice(env.pool, item.manager, item.event, STOP_KIND).await {
            Ok(true) => claimed.push(item),
            Ok(false) => {}
            Err(e) => {
                release_stops(env.pool, &claimed).await;
                return Err(e.into());
            }
        }
    }
    if claimed.is_empty() {
        return Ok(0);
    }
    let (names, with_reason) = match stop_texts(env, &claimed).await {
        Ok(texts) => texts,
        Err(e) => {
            release_stops(env.pool, &claimed).await;
            return Err(e);
        }
    };

    let mut deliveries = Deliveries::default();
    for item in claimed {
        let (manager, event) = (item.manager, item.event);
        let pool = env.pool.clone();
        let release = async move { release_stop(&pool, manager, event).await };
        let Some(name) = names.get(&item.employee) else {
            release.await;
            continue;
        };
        let notice = stop_notice(name, item.deviation, with_reason.contains(&event), event);
        deliveries.add(sender, manager, notice, release);
    }
    Ok(deliveries.finish().await)
}

// --- a follow-up period that closed ---

/// The kind of the follow-up notice of `period` in `push_notice_sent` (the day is the period's
/// last one).
fn follow_up_kind(period: FollowUpPeriod) -> String {
    format!("follow-up-{}", period.as_str())
}

/// "de week van ma 2 mrt tot zo 8 mrt", "de twee weken van ... tot ..." or "maart".
fn period_label(period: FollowUpPeriod, from: NaiveDate, to: NaiveDate) -> String {
    match period {
        FollowUpPeriod::Week => fl!(
            LANGUAGE_LOADER,
            "push-period-week",
            from = day_label(from),
            to = day_label(to)
        ),
        FollowUpPeriod::TwoWeeks => fl!(
            LANGUAGE_LOADER,
            "push-period-two-weeks",
            from = day_label(from),
            to = day_label(to)
        ),
        FollowUpPeriod::Month => {
            fl!(
                LANGUAGE_LOADER,
                "push-period-month",
                month = month_name(from)
            )
        }
    }
}

/// The notice that `count` people were outside the margin in the period `from` to `to`. Tapping
/// it opens the follow-up tab of Uren.
pub fn follow_up_notice(
    count: u32,
    period: FollowUpPeriod,
    from: NaiveDate,
    to: NaiveDate,
) -> Notice {
    Notice {
        title: fl!(LANGUAGE_LOADER, "push-follow-up-title"),
        body: fl!(
            LANGUAGE_LOADER,
            "push-follow-up-body",
            count = count,
            period = period_label(period, from, to)
        ),
        url: FOLLOW_UP_URL.to_string(),
        tag: format!("follow-up-{to}"),
    }
}

/// Who gets the follow-up notices: every subscribed HR member (all schools) and manager (the
/// schools they manage). Somebody who is both is HR; an admin only gets them as a manager.
async fn follow_up_recipients(env: &StaffEnv<'_>) -> Result<Vec<StaffScope>> {
    let hr = repo::subscribed_hr(env.pool).await?;
    let mut scopes: Vec<StaffScope> = hr
        .iter()
        .map(|&person_id| StaffScope {
            person_id,
            kind: ScopeKind::Hr,
            site_ids: Vec::new(),
        })
        .collect();
    // Sorted by person, so the schools of one manager follow each other.
    for (person_id, site_id) in repo::subscribed_managers(env.pool).await? {
        if hr.contains(&person_id) {
            continue;
        }
        match scopes.last_mut() {
            Some(last) if last.person_id == person_id => last.site_ids.push(site_id),
            _ => scopes.push(StaffScope {
                person_id,
                kind: ScopeKind::Manager,
                site_ids: vec![site_id],
            }),
        }
    }
    Ok(scopes)
}

/// How many people are outside the margin over the period that closed, in `sites` as `scope` sees
/// them.
async fn people_outside_margin(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    sites: &[Uuid],
    now: DateTime<Utc>,
) -> Result<u32> {
    let mut people = HashSet::new();
    for site in sites {
        let closed = follow_up::follow_up(env, scope, Some(*site), 0, now)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "follow-up notice failed");
                StaffError::Internal
            })?;
        people.extend(closed.over.iter().chain(&closed.under).map(|r| r.person_id));
    }
    Ok(u32::try_from(people.len()).unwrap_or(u32::MAX))
}

/// On the first morning of a new period: tells each recipient who has people outside the margin
/// in their schools. The claim is made before the (heavy) count and kept when nobody is outside
/// the margin, so the count is made once per recipient and period, not every minute.
async fn run_follow_up_notices<T: Transport + 'static>(
    env: &StaffEnv<'_>,
    sender: &Sender<T>,
    now: DateTime<Utc>,
) -> Result<usize> {
    let org = settings::get_settings(env.pool).await?;
    if now.with_timezone(&org.timezone).hour() < FOLLOW_UP_FROM_HOUR {
        return Ok(0);
    }
    let today = local_date(org.timezone, now);
    // Each active school with the period that applies to it.
    let periods: Vec<(Uuid, FollowUpPeriod)> = site::follow_up_periods(env.pool)
        .await?
        .into_iter()
        .map(|(id, own)| (id, own.unwrap_or(org.follow_up_period)))
        .collect();
    let closed: Vec<(FollowUpPeriod, NaiveDate, NaiveDate)> = PERIODS
        .into_iter()
        .filter(|period| periods.iter().any(|(_, p)| p == period))
        .filter_map(|period| closed_on_eve(period, today).map(|(from, to)| (period, from, to)))
        .collect();
    if closed.is_empty() {
        return Ok(0);
    }

    let mut deliveries = Deliveries::default();
    for scope in follow_up_recipients(env).await? {
        for &(period, from, to) in &closed {
            let sites: Vec<Uuid> = periods
                .iter()
                .filter(|(id, p)| {
                    *p == period && (scope.can_view_all_sites() || scope.site_ids.contains(id))
                })
                .map(|(id, _)| *id)
                .collect();
            if sites.is_empty() {
                continue;
            }
            let (person_id, kind) = (scope.person_id, follow_up_kind(period));
            if !repo::claim_notice(env.pool, person_id, &kind, to).await? {
                continue;
            }
            let count = match people_outside_margin(env, &scope, &sites, now).await {
                Ok(count) => count,
                Err(e) => {
                    repo::release_notice(env.pool, person_id, &kind, to).await?;
                    return Err(e);
                }
            };
            if count == 0 {
                continue;
            }
            let pool = env.pool.clone();
            deliveries.add(
                sender,
                person_id,
                follow_up_notice(count, period, from, to),
                async move {
                    if let Err(e) = repo::release_notice(&pool, person_id, &kind, to).await {
                        tracing::warn!(error = %e, "follow-up claim not released");
                    }
                },
            );
        }
    }
    Ok(deliveries.finish().await)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use push::Outcome;
    use store::repo::role::{self, Role};
    use store::repo::site::{SiteInput, ZonePolicy};
    use store::repo::{contract, person};

    use super::*;
    use crate::server::push as channel;
    use crate::server::push::testing::{
        AUTH, Fixture, POINT, Recording, env, fixture, recording_sender,
    };

    /// Tuesday 10 March 2026 at `h:m` UTC (Brussels is UTC+1 then).
    fn at(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 10, h, m, 0).unwrap()
    }

    /// The day on `day` March 2026 at `h:m` UTC.
    fn march(day: u32, h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, day, h, m, 0).unwrap()
    }

    async fn mk_site(pool: &PgPool, f: &Fixture, name: &str) -> Uuid {
        site::create_site(
            pool,
            &f.keys,
            &SiteInput {
                name: name.into(),
                address: None,
                lat: Some(51.0),
                lng: Some(4.0),
                radius_m: 100.0,
                break_minutes: 0,
                break_after_minutes: 0,
                zone_policy: ZonePolicy::Flag,
                active: true,
            },
        )
        .await
        .unwrap()
        .id
    }

    /// A person with one role, who has switched notifications on.
    async fn staff(
        pool: &PgPool,
        f: &Fixture,
        name: &str,
        role: Role,
        site_id: Option<Uuid>,
    ) -> Uuid {
        let id = person::create_person(pool, &f.keys, &f.blind, name, None)
            .await
            .unwrap()
            .id;
        role::assign(pool, id, role, site_id, None).await.unwrap();
        let endpoint = format!("https://push.example.org/send/{id}");
        channel::subscribe(&env(pool, f), id, &endpoint, POINT, AUTH)
            .await
            .unwrap();
        id
    }

    fn endpoint_of(id: Uuid) -> String {
        format!("https://push.example.org/send/{id}")
    }

    /// An employee with a weekday contract of 8 hours, who existed long before the test days.
    async fn employee(pool: &PgPool, f: &Fixture, site_id: Uuid, name: &str) -> Uuid {
        let id = person::create_person(pool, &f.keys, &f.blind, name, None)
            .await
            .unwrap()
            .id;
        role::assign(pool, id, Role::Employee, Some(site_id), None)
            .await
            .unwrap();
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00' WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        contract::set_schedule(&mut conn, id, &[480, 480, 480, 480, 480, 0, 0])
            .await
            .unwrap();
        id
    }

    async fn tap(
        pool: &PgPool,
        person_id: Uuid,
        kind: &str,
        ts: DateTime<Utc>,
        site_id: Uuid,
    ) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO time_event (id, person_id, kind, server_ts, zone_status, site_id) \
             VALUES ($1, $2, $3, $4, 'in_zone', $5)",
        )
        .bind(id)
        .bind(person_id)
        .bind(kind)
        .bind(ts)
        .bind(site_id)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    /// Starts at 07:00 UTC today and stops `minutes_off` before (negative: after) 15:00 UTC, so
    /// the day is 8 hours minus `minutes_off`. Returns the stop event.
    async fn stop_today(pool: &PgPool, person_id: Uuid, site_id: Uuid, minutes_off: i64) -> Uuid {
        tap(pool, person_id, "start", at(7, 0), site_id).await;
        let stop = at(15, 0) - TimeDelta::minutes(minutes_off);
        tap(pool, person_id, "stop", stop, site_id).await
    }

    async fn set_margin(pool: &PgPool, minutes: i32) {
        sqlx::query("UPDATE organisation_settings SET difference_margin_minutes = $1")
            .bind(minutes)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn event_claims(pool: &PgPool, person_id: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM push_event_notice WHERE person_id = $1")
            .bind(person_id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    fn payloads(transport: &Recording) -> Vec<String> {
        transport
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|(_, bytes)| String::from_utf8(bytes.clone()).unwrap())
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_early_stop_reaches_the_managers_of_that_site_once_after_the_delay(pool: PgPool) {
        let f = fixture();
        set_margin(&pool, 15).await;
        let (a, b) = (
            mk_site(&pool, &f, "School A").await,
            mk_site(&pool, &f, "School B").await,
        );
        let manager_a = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let manager_b = staff(&pool, &f, "Tom Claes", Role::Manager, Some(b)).await;
        let hr = staff(&pool, &f, "Eva Maes", Role::Hr, None).await;
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        stop_today(&pool, jan, a, 25).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);

        // The stop was at 14:35: nine minutes later it is too early to say anything.
        assert_eq!(run_stop_notices(&e, &sender, at(14, 44)).await.unwrap(), 0);
        assert!(transport.endpoints().is_empty());
        assert_eq!(run_stop_notices(&e, &sender, at(14, 46)).await.unwrap(), 1);
        assert_eq!(transport.endpoints(), vec![endpoint_of(manager_a)]);
        let payload = &payloads(&transport)[0];
        assert!(payload.contains("Vroeger gestopt"));
        assert!(payload.contains("Jan Peeters stopte 25 min vroeger dan het contract."));
        assert!(!payload.contains("reden"));
        assert!(payload.contains("/beheer"));

        // A stop within the margin (10 minutes early) says nothing, and nothing is sent twice.
        let els = employee(&pool, &f, a, "Els Janssens").await;
        stop_today(&pool, els, a, 10).await;
        assert_eq!(run_stop_notices(&e, &sender, at(15, 5)).await.unwrap(), 0);
        assert_eq!(run_stop_notices(&e, &sender, at(15, 5)).await.unwrap(), 0);
        assert_eq!(transport.endpoints().len(), 1);
        assert_eq!(event_claims(&pool, manager_a).await, 1);
        assert_eq!(event_claims(&pool, manager_b).await, 0);
        assert_eq!(event_claims(&pool, hr).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_reason_is_mentioned_but_its_text_never_travels(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        let stop = stop_today(&pool, jan, a, -40).await;
        clock_note::add(&pool, &f.keys, stop, jan, "Dokter")
            .await
            .unwrap();
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(
            run_stop_notices(&env(&pool, &f), &sender, at(16, 0))
                .await
                .unwrap(),
            1
        );
        let payload = &payloads(&transport)[0];
        assert!(payload.contains("Later gestopt"));
        assert!(
            payload.contains("Jan Peeters stopte 40 min later dan het contract. Er is een reden.")
        );
        assert!(!payload.contains("Dokter"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_failed_delivery_gives_the_claim_back(pool: PgPool) {
        let f = fixture();
        set_margin(&pool, 5).await;
        let a = mk_site(&pool, &f, "School A").await;
        let manager = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        stop_today(&pool, jan, a, 25).await;
        let e = env(&pool, &f);
        let (failing, _) = recording_sender(&pool, &f, Outcome::Failed);
        assert_eq!(run_stop_notices(&e, &failing, at(15, 30)).await.unwrap(), 0);
        assert_eq!(event_claims(&pool, manager).await, 0);
        let (working, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(run_stop_notices(&e, &working, at(15, 31)).await.unwrap(), 1);
        assert_eq!(transport.endpoints().len(), 1);
        assert_eq!(event_claims(&pool, manager).await, 1);
    }

    /// Works the five days of the week of 2 March 2026 from 07:00 UTC for 8 hours plus
    /// `extra_minutes`.
    async fn work_week(pool: &PgPool, person_id: Uuid, site_id: Uuid, extra_minutes: i64) {
        for day in 2..=6 {
            tap(pool, person_id, "start", march(day, 7, 0), site_id).await;
            let stop = march(day, 15, 0) + TimeDelta::minutes(extra_minutes);
            tap(pool, person_id, "stop", stop, site_id).await;
        }
    }

    async fn follow_up_claims(pool: &PgPool, person_id: Uuid) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM push_notice_sent WHERE person_id = $1 AND kind = 'follow-up-week'",
        )
        .bind(person_id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_closed_period_is_told_once_to_those_with_people_outside_the_margin(pool: PgPool) {
        let f = fixture();
        let (a, b) = (
            mk_site(&pool, &f, "School A").await,
            mk_site(&pool, &f, "School B").await,
        );
        let manager_a = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let manager_b = staff(&pool, &f, "Tom Claes", Role::Manager, Some(b)).await;
        let hr = staff(&pool, &f, "Eva Maes", Role::Hr, None).await;
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        let els = employee(&pool, &f, b, "Els Janssens").await;
        work_week(&pool, jan, a, 60).await;
        work_week(&pool, els, b, 0).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);

        // Monday 9 March starts a new week; before 07:00 local nothing goes.
        assert_eq!(
            run_follow_up_notices(&e, &sender, march(9, 5, 59))
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            run_follow_up_notices(&e, &sender, march(9, 6, 0))
                .await
                .unwrap(),
            2
        );
        let mut got = transport.endpoints();
        got.sort();
        let mut want = vec![endpoint_of(manager_a), endpoint_of(hr)];
        want.sort();
        assert_eq!(got, want);
        let payload = &payloads(&transport)[0];
        assert!(payload.contains("Opvolging klaar"));
        assert!(payload.contains(
            "1 persoon werkte te veel of te weinig in de week van ma 2 mrt tot zo 8 mrt."
        ));
        assert!(payload.contains("/beheer/uren?tab=opvolging"));

        // Once only, also later that day; and on the other days there is nothing to tell.
        assert_eq!(
            run_follow_up_notices(&e, &sender, march(9, 9, 0))
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            run_follow_up_notices(&e, &sender, march(10, 9, 0))
                .await
                .unwrap(),
            0
        );
        assert_eq!(transport.endpoints().len(), 2);
        assert_eq!(follow_up_claims(&pool, manager_a).await, 1);
        assert_eq!(follow_up_claims(&pool, manager_b).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn nothing_is_sent_when_everyone_is_within_the_margin(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        staff(&pool, &f, "Eva Maes", Role::Hr, None).await;
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        work_week(&pool, jan, a, 0).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);
        assert_eq!(
            run_follow_up_notices(&e, &sender, march(9, 6, 0))
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            run_follow_up_notices(&e, &sender, march(9, 6, 1))
                .await
                .unwrap(),
            0
        );
        assert!(transport.endpoints().is_empty());
    }

    #[test]
    fn the_stop_notice_is_dutch_and_names_the_difference() {
        let n = stop_notice("Jan Peeters", StopDeviation::Early(25), false, Uuid::nil());
        assert_eq!(n.title, "Vroeger gestopt");
        assert_eq!(
            n.body,
            "Jan Peeters stopte 25 min vroeger dan het contract."
        );
        assert_eq!(n.url, "/beheer");
        let n = stop_notice("Jan Peeters", StopDeviation::Late(65), true, Uuid::nil());
        assert_eq!(n.title, "Later gestopt");
        assert_eq!(
            n.body,
            "Jan Peeters stopte 1 u 05 later dan het contract. Er is een reden."
        );
    }
}
