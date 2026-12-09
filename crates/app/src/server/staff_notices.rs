//! Notices for managers and HR (Web Push, or e-mail for those without a subscription), see `push`. Three kinds, found by a run
//! every minute (never in a request: clocking does not wait for push):
//!
//! - **An early or late stop** goes to the managers of the school that decides the day (the school
//!   of its first event, else the person's own schools), a few minutes after the stop, so a reason
//!   given on the result screen can be mentioned ("Er is een reden."). HR and admins do not get it
//!   for every stop. The text names the employee, decrypted at send time; it only exists in the
//!   encrypted push payload and is never stored. The reason itself is never part of it. Only
//!   stops of the last two hours are looked at, also the end of yesterday in the first minutes
//!   after midnight; a stop made or moved by a correction is not told about, so a manager is not
//!   told about their own correction.
//! - **A start still open** [`MANAGER_DELAY_MINUTES`] after the employee's own "Nog aan het werk?"
//!   notice (`forgot_stop`) went out without a reaction (for an employee who cannot get notices:
//!   after it would have been due) goes to the managers of the school that decides the day, once
//!   per open start. The text names the employee, decrypted at send time.
//! - **A follow-up period that closed** goes, on the first morning of the next period, to every
//!   manager (for their schools) and HR member (for all) with at least one person outside the
//!   margin, with how many.
//!
//! All are claimed before they are sent (`push_event_notice` per stop or open start, `push_notice_sent` per
//! period), so several app instances never both send one; a claim is given back when nothing could
//! be delivered. One switch per person decides: a person with a subscription gets everything that
//! concerns them, whatever their roles. A manager or HR member without a subscription gets the same
//! notices by e-mail when the admin switched that channel on and they have an address.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeDelta, Timelike, Utc};
use domain::{FollowUpPeriod, StopDeviation};
use i18n_embed_fl::fl;
use push::{Notice, Transport};
use sqlx::PgPool;
use store::repo::push::{self as repo, Channels};
use store::repo::role::{ScopeKind, StaffScope};
use store::repo::{clock_note, correction, person, settings, site, time_event};
use uuid::Uuid;

use super::follow_up::{self, closed_on_eve};
use super::forgot_stop;
use super::hours::{self, local_date};
use super::push::{Deliveries, MAX_PER_RUN, Sender, spawn_scheduler};
use super::signals;
use super::staff::{Result, StaffEnv, StaffError, day_statuses};
use super::state::AppState;
use crate::client::fmt::{day_label, month_name};
use crate::client::i18n::{LANGUAGE_LOADER, format_duration};

/// The kind of the stop notice in `push_event_notice`.
const STOP_KIND: &str = "stop-deviation";
/// The kind of the manager's "forgot to stop" notice in `push_event_notice`.
const FORGOT_KIND: &str = "forgot-stop-manager";
const RUN_EVERY: Duration = Duration::from_secs(60);
const FIRST_RUN_AFTER: Duration = Duration::from_secs(45);
/// A stop is told about this long after it happened, so its reason can be mentioned.
const STOP_DELAY_MINUTES: i64 = 10;
/// The managers hear about an open start this long after the employee's own notice was due.
const MANAGER_DELAY_MINUTES: i64 = 30;
/// Stops older than this are not looked at any more: they were told about or never will be.
const STOP_LOOKBACK_HOURS: i64 = 2;
/// The follow-up notice goes out from this local hour on the first day of the next period.
const FOLLOW_UP_FROM_HOUR: u32 = 7;
const FOLLOW_UP_URL: &str = "/beheer/uren?tab=opvolging";
const PERIODS: [FollowUpPeriod; 3] = [
    FollowUpPeriod::Week,
    FollowUpPeriod::TwoWeeks,
    FollowUpPeriod::Month,
];

/// Starts the background task (`forgot_stop::spawn` logs the channels). Must be called inside the
/// tokio runtime.
pub fn spawn(state: &AppState) {
    let state = state.clone();
    spawn_scheduler("staff-notices", FIRST_RUN_AFTER, RUN_EVERY, move || {
        let state = state.clone();
        let sender = state.sender.clone();
        async move {
            let ctx = StaffEnv::new(&state);
            run(&ctx, &sender, Utc::now()).await
        }
    });
}

/// One run at `now`: all kinds. Returns how many notices were delivered to at least one browser.
async fn run<T: Transport + 'static>(
    ctx: &StaffEnv<'_>,
    sender: &Sender<T>,
    now: DateTime<Utc>,
) -> Result<usize> {
    let stops = run_stop_notices(ctx, sender, now).await;
    let forgotten = run_forgot_stop_notices(ctx, sender, now).await;
    let follow_ups = run_follow_up_notices(ctx, sender, now).await;
    Ok(stops? + forgotten? + follow_ups?)
}

// --- early or late stop ---

/// The notice for a stop of `name`, which left the day outside the margin. `has_reason` says that
/// the employee gave one; its text never travels. Tapping it opens Vandaag.
fn stop_notice(name: &str, deviation: StopDeviation, has_reason: bool, event: Uuid) -> Notice {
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

/// Gives the claim of one event notice of `kind` back.
async fn release_event(pool: &PgPool, kind: &str, manager: Uuid, event: Uuid) {
    if let Err(e) = repo::release_event_notice(pool, manager, event, kind).await {
        tracing::warn!(error = %e, kind, "event notice claim not released");
    }
}

/// Gives the claims of all `claimed` `(manager, event)` pairs of `kind` back.
async fn release_events(pool: &PgPool, kind: &str, claimed: &[(Uuid, Uuid)]) {
    for (manager, event) in claimed {
        release_event(pool, kind, *manager, *event).await;
    }
}

/// The managers (of `managed`, `(manager, school)` pairs sorted by manager) who hear about
/// `employee`'s day: those of the school that decides it (`day_site`, when the person still works
/// there; otherwise their current schools `own`), never the employee themselves.
fn deciding_managers(
    managed: &[(Uuid, Uuid)],
    employee: Uuid,
    own: &[Uuid],
    day_site: Option<Uuid>,
) -> Vec<Uuid> {
    let deciding: Vec<Uuid> = match day_site {
        Some(site) if own.contains(&site) => vec![site],
        _ => own.to_vec(),
    };
    let mut managers: Vec<Uuid> = managed
        .iter()
        .filter(|(manager, site)| *manager != employee && deciding.contains(site))
        .map(|(manager, _)| *manager)
        .collect();
    managers.dedup();
    managers
}

/// The names of the employees and the events that have a reason, for the claimed notices. A name
/// that cannot be decrypted is missing from the result (that notice is skipped, claim kept).
async fn stop_texts(
    ctx: &StaffEnv<'_>,
    news: &[&StopNews],
) -> Result<(HashMap<Uuid, String>, HashSet<Uuid>)> {
    let mut employees: Vec<Uuid> = news.iter().map(|n| n.employee).collect();
    employees.sort();
    employees.dedup();
    let mut events: Vec<Uuid> = news.iter().map(|n| n.event).collect();
    events.sort();
    events.dedup();
    let names = person::display_names(ctx.pool, ctx.keys, &employees).await?;
    let with_reason = clock_note::events_with_note(ctx.pool, &events).await?;
    Ok((names, with_reason))
}

/// The moments whose day is scanned for stops: now, and in the first minutes after local midnight
/// also the end of the day before, so a stop just before midnight is still told about.
async fn scan_times(ctx: &StaffEnv<'_>, now: DateTime<Utc>) -> Result<Vec<DateTime<Utc>>> {
    let tz = settings::get_settings(ctx.pool).await?.timezone;
    let (midnight, _) =
        hours::day_bounds(tz, local_date(tz, now)).map_err(|_| StaffError::Internal)?;
    let mut scans = vec![now];
    if now < midnight + TimeDelta::minutes(STOP_DELAY_MINUTES + 5) {
        scans.push(midnight - TimeDelta::seconds(1));
    }
    Ok(scans)
}

/// The early and late stops of the last [`STOP_LOOKBACK_HOURS`] hours that are settled (at least
/// [`STOP_DELAY_MINUTES`] old) and not yet told to the managers of the school that decides the day.
/// A stop made or moved by a correction is not told about. At most [`MAX_PER_RUN`] claim attempts
/// per run, the rest follows in the next one.
async fn run_stop_notices<T: Transport + 'static>(
    ctx: &StaffEnv<'_>,
    sender: &Sender<T>,
    now: DateTime<Utc>,
) -> Result<usize> {
    let channels = sender.channels().await;
    // Sorted by person, so the schools of one manager follow each other.
    let managed = repo::reachable_managers(ctx.pool, channels).await?;
    if managed.is_empty() {
        return Ok(0);
    }
    let mut sites: Vec<Uuid> = managed.iter().map(|(_, site)| *site).collect();
    sites.sort();
    sites.dedup();
    let since = now - TimeDelta::hours(STOP_LOOKBACK_HOURS);
    let everyone = person::ids_for_sites(ctx.pool, &sites).await?;
    // Only people who recorded a stop recently need their day worked out.
    let employees = time_event::people_with_stop_since(ctx.pool, &everyone, since).await?;
    if employees.is_empty() {
        return Ok(0);
    }
    let own_sites = hours::employee_sites_of(ctx.pool, &employees).await?;
    let settled = now - TimeDelta::minutes(STOP_DELAY_MINUTES);

    let mut news: Vec<StopNews> = Vec::new();
    for scan in scan_times(ctx, now).await? {
        let statuses = day_statuses(ctx, &employees, scan).await?;
        for (employee, status) in employees.iter().zip(&statuses) {
            let (Some(deviation), Some(event), Some(at)) =
                (status.stop, status.flagged, status.stop_at)
            else {
                continue;
            };
            if at > settled || at < since {
                continue;
            }
            let own = own_sites.get(employee).map_or(&[][..], Vec::as_slice);
            let managers = deciding_managers(&managed, *employee, own, status.day_site);
            news.extend(managers.into_iter().map(|manager| StopNews {
                manager,
                employee: *employee,
                event,
                deviation,
            }));
        }
    }

    // One statement claims the pairs not claimed yet, at most MAX_PER_RUN of them.
    let pairs: Vec<(Uuid, Uuid)> = news.iter().map(|n| (n.manager, n.event)).collect();
    let claimed = repo::claim_event_notices(ctx.pool, &pairs, STOP_KIND, MAX_PER_RUN).await?;
    if claimed.is_empty() {
        return Ok(0);
    }
    let by_pair: HashMap<(Uuid, Uuid), &StopNews> =
        news.iter().map(|n| ((n.manager, n.event), n)).collect();
    let items: Vec<&StopNews> = claimed
        .iter()
        .filter_map(|pair| by_pair.get(pair).copied())
        .collect();
    let (names, with_reason) = match stop_texts(ctx, &items).await {
        Ok(texts) => texts,
        Err(e) => {
            release_events(ctx.pool, STOP_KIND, &claimed).await;
            return Err(e);
        }
    };

    let mut deliveries = Deliveries::default();
    for item in items {
        let (manager, event) = (item.manager, item.event);
        let Some(name) = names.get(&item.employee) else {
            // A name that cannot be decrypted will not decrypt next time either: the claim stays,
            // so this is logged once and not every minute.
            tracing::warn!(person_id = %item.employee, "stop notice skipped: name unreadable");
            continue;
        };
        let pool = ctx.pool.clone();
        let release = async move { release_event(&pool, STOP_KIND, manager, event).await };
        let notice = stop_notice(name, item.deviation, with_reason.contains(&event), event);
        deliveries.add(sender, manager, notice, release);
    }
    Ok(deliveries.finish().await)
}

// --- a start that is still open ---

/// The notice that `name` started at `start` (local `HH:MM`) and has not stopped. Tapping it
/// opens Vandaag.
fn forgot_stop_notice(name: &str, start: &str, event: Uuid) -> Notice {
    Notice {
        title: fl!(LANGUAGE_LOADER, "push-forgot-stop-manager-title"),
        body: fl!(
            LANGUAGE_LOADER,
            "push-forgot-stop-manager-body",
            name = name,
            start = start
        ),
        url: "/beheer".to_string(),
        tag: format!("{FORGOT_KIND}-{event}"),
    }
}

/// An open start to tell one manager about.
struct ForgotNews {
    manager: Uuid,
    employee: Uuid,
    /// The effective event that opened the stretch (`DayStatus::open_start`).
    event: Uuid,
    since: DateTime<Utc>,
}

/// The starts of today that are still open [`MANAGER_DELAY_MINUTES`] after the employee was
/// nudged, not yet told to the managers of the school that decides the day. The day status at
/// `now` must say "forgot to stop" about an open start (`forgot_stop` and `open_start`), and then:
///
/// - an employee who can get notices themselves counts from their own notice: it was sent
///   (`push_notice_sent`, once per day) during this open stretch (not before its start) and at
///   least the delay ago. So somebody who got their notice, stopped and came back later is not
///   reported for a stretch they were never nudged about;
/// - an employee who cannot get notices counts from the moment it would have been due: the day
///   status at `now` minus the delay says "forgot to stop" about the same start too, and that start
///   is not younger than that moment (`day_statuses` looks at all events of the local day, also
///   those after the moment it is given, so an earlier answer is only trusted for a start that
///   already existed then).
///
/// Limit: a notice that falls due after 23:30 local time is not sent; the next day's statuses no
/// longer see the open day (it shows as "Niet gestopt" on Vandaag). At most [`MAX_PER_RUN`] claim
/// attempts per run.
async fn run_forgot_stop_notices<T: Transport + 'static>(
    ctx: &StaffEnv<'_>,
    sender: &Sender<T>,
    now: DateTime<Utc>,
) -> Result<usize> {
    let channels = sender.channels().await;
    // Sorted by person, so the schools of one manager follow each other.
    let managed = repo::reachable_managers(ctx.pool, channels).await?;
    if managed.is_empty() {
        return Ok(0);
    }
    let tz = settings::get_settings(ctx.pool).await?.timezone;
    let earlier = now - TimeDelta::minutes(MANAGER_DELAY_MINUTES);
    let today = local_date(tz, now);
    let (midnight, tomorrow) = hours::day_bounds(tz, today).map_err(|_| StaffError::Internal)?;
    let mut sites: Vec<Uuid> = managed.iter().map(|(_, site)| *site).collect();
    sites.sort();
    sites.dedup();
    let everyone = person::ids_for_sites(ctx.pool, &sites).await?;
    // Only people whose last event is a start of today, or who have a correction today (a start
    // added by a correction has no event of its own), need their day worked out.
    let mut employees =
        time_event::people_with_open_start_since(ctx.pool, &everyone, midnight).await?;
    let corrected = correction::between(ctx.pool, &everyone, midnight, tomorrow).await?;
    employees.extend(corrected.iter().map(|c| c.person_id));
    employees.sort();
    employees.dedup();
    if employees.is_empty() {
        return Ok(0);
    }
    let own_sites = hours::employee_sites_of(ctx.pool, &employees).await?;
    let statuses = day_statuses(ctx, &employees, now).await?;
    let reachable: HashSet<Uuid> = repo::reachable_people(ctx.pool, channels)
        .await?
        .into_iter()
        .collect();
    let nudged = repo::notice_sent_at(ctx.pool, &employees, forgot_stop::KIND, today).await?;
    // Those who cannot be nudged themselves: what their day said a delay ago.
    let silent: Vec<Uuid> = employees
        .iter()
        .zip(&statuses)
        .filter(|(employee, status)| !reachable.contains(*employee) && status.forgot_stop.is_some())
        .map(|(employee, _)| *employee)
        .collect();
    let silent_before: HashMap<Uuid, Option<DateTime<Utc>>> = if silent.is_empty() {
        HashMap::new()
    } else {
        let before = day_statuses(ctx, &silent, earlier).await?;
        silent
            .iter()
            .copied()
            .zip(before.into_iter().map(|status| status.forgot_stop))
            .collect()
    };

    let mut news: Vec<ForgotNews> = Vec::new();
    for (employee, status) in employees.iter().zip(&statuses) {
        let (Some(since), Some(event)) = (status.forgot_stop, status.open_start) else {
            continue;
        };
        let due = if reachable.contains(employee) {
            nudged
                .get(employee)
                .is_some_and(|sent| since <= *sent && *sent <= earlier)
        } else {
            since <= earlier && silent_before.get(employee) == Some(&Some(since))
        };
        if !due {
            continue;
        }
        let own = own_sites.get(employee).map_or(&[][..], Vec::as_slice);
        let managers = deciding_managers(&managed, *employee, own, status.day_site);
        news.extend(managers.into_iter().map(|manager| ForgotNews {
            manager,
            employee: *employee,
            event,
            since,
        }));
    }

    // One statement claims the pairs not claimed yet, at most MAX_PER_RUN of them.
    let pairs: Vec<(Uuid, Uuid)> = news.iter().map(|n| (n.manager, n.event)).collect();
    let claimed = repo::claim_event_notices(ctx.pool, &pairs, FORGOT_KIND, MAX_PER_RUN).await?;
    if claimed.is_empty() {
        return Ok(0);
    }
    let by_pair: HashMap<(Uuid, Uuid), &ForgotNews> =
        news.iter().map(|n| ((n.manager, n.event), n)).collect();
    let items: Vec<&ForgotNews> = claimed
        .iter()
        .filter_map(|pair| by_pair.get(pair).copied())
        .collect();
    let mut employees: Vec<Uuid> = items.iter().map(|n| n.employee).collect();
    employees.sort();
    employees.dedup();
    let names = match person::display_names(ctx.pool, ctx.keys, &employees).await {
        Ok(names) => names,
        Err(e) => {
            release_events(ctx.pool, FORGOT_KIND, &claimed).await;
            return Err(e.into());
        }
    };

    let mut deliveries = Deliveries::default();
    for item in items {
        let (manager, event) = (item.manager, item.event);
        let Some(name) = names.get(&item.employee) else {
            // A name that cannot be decrypted will not decrypt next time either: the claim stays.
            tracing::warn!(person_id = %item.employee, "forgot-stop notice skipped: name unreadable");
            continue;
        };
        let pool = ctx.pool.clone();
        let release = async move { release_event(&pool, FORGOT_KIND, manager, event).await };
        let notice = forgot_stop_notice(name, &signals::clock(item.since, tz), event);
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
fn follow_up_notice(count: u32, period: FollowUpPeriod, from: NaiveDate, to: NaiveDate) -> Notice {
    Notice {
        title: fl!(LANGUAGE_LOADER, "push-follow-up-title"),
        body: fl!(
            LANGUAGE_LOADER,
            "push-follow-up-body",
            count = count,
            period = period_label(period, from, to)
        ),
        url: FOLLOW_UP_URL.to_string(),
        tag: format!("{}-{to}", follow_up_kind(period)),
    }
}

/// Who gets the follow-up notices: every HR member (all schools) and manager (the schools they
/// manage) that `channels` can reach. Somebody who is both is HR; an admin only gets them as a
/// manager.
async fn follow_up_recipients(ctx: &StaffEnv<'_>, channels: Channels) -> Result<Vec<StaffScope>> {
    let hr = repo::reachable_hr(ctx.pool, channels).await?;
    let mut scopes: Vec<StaffScope> = hr
        .iter()
        .map(|&person_id| StaffScope {
            person_id,
            kind: ScopeKind::Hr,
            site_ids: Vec::new(),
            steering_group_ids: Vec::new(),
        })
        .collect();
    // Sorted by person, so the schools of one manager follow each other.
    for (person_id, site_id) in repo::reachable_managers(ctx.pool, channels).await? {
        if hr.contains(&person_id) {
            continue;
        }
        match scopes.last_mut() {
            Some(last) if last.person_id == person_id => last.site_ids.push(site_id),
            _ => scopes.push(StaffScope {
                person_id,
                kind: ScopeKind::Manager,
                site_ids: vec![site_id],
                steering_group_ids: Vec::new(),
            }),
        }
    }
    Ok(scopes)
}

/// How many people are outside the margin over the period that closed, in `sites`. The people of
/// a school are worked out once per run (`cache`), whoever asks; a recipient's count is the union
/// of the schools they see.
async fn people_outside_margin(
    ctx: &StaffEnv<'_>,
    cache: &mut HashMap<Uuid, HashSet<Uuid>>,
    sites: &[Uuid],
    now: DateTime<Utc>,
) -> Result<u32> {
    // A scope that sees every school: what a school's people are does not depend on who asks.
    let everything = StaffScope {
        person_id: Uuid::nil(),
        kind: ScopeKind::Hr,
        site_ids: Vec::new(),
        steering_group_ids: Vec::new(),
    };
    let mut people = HashSet::new();
    for site in sites {
        if !cache.contains_key(site) {
            let closed = follow_up::follow_up(ctx, &everything, Some(*site), 0, now)
                .await
                .map_err(|e| {
                    tracing::error!(error = %e, "follow-up notice failed");
                    StaffError::Internal
                })?;
            let outside = closed
                .over
                .iter()
                .chain(&closed.under)
                .map(|r| r.person_id)
                .collect();
            cache.insert(*site, outside);
        }
        people.extend(cache[site].iter().copied());
    }
    Ok(u32::try_from(people.len()).unwrap_or(u32::MAX))
}

/// On the first morning of a new period: tells each recipient who has people outside the margin
/// in their schools. The claim is made before the count and kept when nobody is outside the
/// margin, so the count is made once per recipient and period, not every minute. An error for one
/// recipient is logged and skipped (its claim given back): the notices already queued still go.
async fn run_follow_up_notices<T: Transport + 'static>(
    ctx: &StaffEnv<'_>,
    sender: &Sender<T>,
    now: DateTime<Utc>,
) -> Result<usize> {
    let org = settings::get_settings(ctx.pool).await?;
    if now.with_timezone(&org.timezone).hour() < FOLLOW_UP_FROM_HOUR {
        return Ok(0);
    }
    let today = local_date(org.timezone, now);
    // Each active school with the period that applies to it.
    let periods: Vec<(Uuid, FollowUpPeriod)> = site::follow_up_periods(ctx.pool)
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
    let recipients = follow_up_recipients(ctx, sender.channels().await).await?;

    let mut cache: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    let mut deliveries = Deliveries::default();
    for scope in recipients {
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
            match repo::claim_notice(ctx.pool, person_id, &kind, to).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    tracing::warn!(error = %e, "follow-up claim failed");
                    continue;
                }
            }
            let count = match people_outside_margin(ctx, &mut cache, &sites, now).await {
                Ok(count) => count,
                Err(_) => {
                    if let Err(e) = repo::release_notice(ctx.pool, person_id, &kind, to).await {
                        tracing::warn!(error = %e, "follow-up claim not released");
                    }
                    continue;
                }
            };
            if count == 0 {
                continue;
            }
            let pool = ctx.pool.clone();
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
    use crate::server::mail::testing::{
        RecordingMailer, channel as mail_channel, give_address, switch_on,
    };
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

    #[sqlx::test(migrations = "../../migrations")]
    async fn one_undecryptable_name_does_not_stop_the_others(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        let manager = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        let els = employee(&pool, &f, a, "Els Janssens").await;
        stop_today(&pool, jan, a, 25).await;
        stop_today(&pool, els, a, 25).await;
        sqlx::query("UPDATE person SET display_name_enc = $2 WHERE id = $1")
            .bind(els)
            .bind(vec![0u8; 8])
            .execute(&pool)
            .await
            .unwrap();
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);
        assert_eq!(run_stop_notices(&e, &sender, at(15, 30)).await.unwrap(), 1);
        assert!(payloads(&transport)[0].contains("Jan Peeters"));
        // Els's notice cannot be written and never will: her claim stays (logged once), Jan's too.
        assert_eq!(event_claims(&pool, manager).await, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_stop_just_before_midnight_is_told_after_midnight(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        let manager = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        // 23:55 local on Tuesday 10 March, a late stop.
        stop_today(&pool, jan, a, -475).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        // 00:05 local on Wednesday: the stop is ten minutes old, the day it belongs to is over.
        assert_eq!(
            run_stop_notices(&env(&pool, &f), &sender, at(23, 5))
                .await
                .unwrap(),
            1
        );
        assert_eq!(transport.endpoints(), vec![endpoint_of(manager)]);
        assert!(payloads(&transport)[0].contains("Later gestopt"));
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

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_without_a_subscription_is_told_by_mail_when_the_channel_is_on(pool: PgPool) {
        let f = fixture();
        set_margin(&pool, 15).await;
        let a = mk_site(&pool, &f, "School A").await;
        let pushed = staff(&pool, &f, "Tom Claes", Role::Manager, Some(a)).await;
        let mailed = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        sqlx::query("DELETE FROM push_subscription WHERE person_id = $1")
            .bind(mailed)
            .execute(&pool)
            .await
            .unwrap();
        give_address(&pool, &f.keys, mailed, "sofie@example.org").await;
        give_address(&pool, &f.keys, pushed, "tom@example.org").await;
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        stop_today(&pool, jan, a, 25).await;
        let mailer = RecordingMailer::new(Ok(()));
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&mailer));
        let e = env(&pool, &f);

        // Channel off: only the manager with a subscription is told.
        assert_eq!(run_stop_notices(&e, &sender, at(15, 30)).await.unwrap(), 1);
        assert!(mailer.recipients().is_empty());
        assert_eq!(transport.endpoints(), vec![endpoint_of(pushed)]);
        assert_eq!(event_claims(&pool, mailed).await, 0);

        // Channel on: the other one gets a mail (and the first is not told again, nor mailed).
        switch_on(&pool, &f.keys).await;
        assert_eq!(run_stop_notices(&e, &sender, at(15, 31)).await.unwrap(), 1);
        assert_eq!(mailer.recipients(), vec!["sofie@example.org".to_string()]);
        let mail = mailer.sent.lock().unwrap()[0].clone();
        assert_eq!(mail.subject, "Vroeger gestopt");
        assert!(
            mail.body
                .contains("Jan Peeters stopte 25 min vroeger dan het contract.")
        );
        assert!(mail.body.contains("https://tijd.example.org/beheer"));
        assert_eq!(event_claims(&pool, mailed).await, 1);
        assert_eq!(transport.endpoints().len(), 1);
        assert_eq!(run_stop_notices(&e, &sender, at(15, 32)).await.unwrap(), 0);
    }

    /// An employee of `a` who started at 07:00 UTC today (08:00 local) and has not stopped: their
    /// own notice is due at 15:30 UTC, the managers' at 16:00 UTC.
    async fn open_day(pool: &PgPool, f: &Fixture, a: Uuid) -> Uuid {
        set_margin(pool, 0).await;
        let jan = employee(pool, f, a, "Jan Peeters").await;
        tap(pool, jan, "start", at(7, 0), a).await;
        jan
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_open_day_of_somebody_who_cannot_get_notices_counts_from_when_it_was_due(
        pool: PgPool,
    ) {
        let f = fixture();
        let (a, b) = (
            mk_site(&pool, &f, "School A").await,
            mk_site(&pool, &f, "School B").await,
        );
        let manager_a = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let manager_b = staff(&pool, &f, "Tom Claes", Role::Manager, Some(b)).await;
        let hr = staff(&pool, &f, "Eva Maes", Role::Hr, None).await;
        open_day(&pool, &f, a).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);

        // The employee's own notice is due at 15:30; 29 minutes later it is too early.
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(15, 59))
                .await
                .unwrap(),
            0
        );
        assert!(transport.endpoints().is_empty());
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(16, 0))
                .await
                .unwrap(),
            1
        );
        assert_eq!(transport.endpoints(), vec![endpoint_of(manager_a)]);
        let payload = &payloads(&transport)[0];
        assert!(payload.contains("Nog niet gestopt"));
        assert!(payload.contains("Jan Peeters is om 08:00 gestart en nog niet gestopt."));
        assert!(payload.contains("/beheer"));

        // Claimed once: later runs say nothing more, and nobody else was told.
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(16, 1))
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(17, 0))
                .await
                .unwrap(),
            0
        );
        assert_eq!(transport.endpoints().len(), 1);
        assert_eq!(event_claims(&pool, manager_a).await, 1);
        assert_eq!(event_claims(&pool, manager_b).await, 0);
        assert_eq!(event_claims(&pool, hr).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn someone_who_stopped_is_not_told_about(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        let manager = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let jan = open_day(&pool, &f, a).await;
        tap(&pool, jan, "stop", at(15, 45), a).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(
            run_forgot_stop_notices(&env(&pool, &f), &sender, at(16, 30))
                .await
                .unwrap(),
            0
        );
        assert!(transport.endpoints().is_empty());
        assert_eq!(event_claims(&pool, manager).await, 0);
    }

    /// The employee's own notice of today went out at `sent`.
    async fn nudged(pool: &PgPool, person_id: Uuid, sent: DateTime<Utc>) {
        sqlx::query(
            "INSERT INTO push_notice_sent (person_id, kind, day, sent_at) \
             VALUES ($1, $2, '2026-03-10', $3)",
        )
        .bind(person_id)
        .bind(forgot_stop::KIND)
        .bind(sent)
        .execute(pool)
        .await
        .unwrap();
    }

    /// Gives `id` a push subscription, so the employee's own notice can reach them.
    async fn reachable(pool: &PgPool, f: &Fixture, id: Uuid) {
        channel::subscribe(&env(pool, f), id, &endpoint_of(id), POINT, AUTH)
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_open_day_counts_from_the_employees_own_notice_when_they_can_get_one(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        let manager = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let jan = open_day(&pool, &f, a).await;
        reachable(&pool, &f, jan).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);

        // Jan was never nudged: the managers wait, however late it is.
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(16, 30))
                .await
                .unwrap(),
            0
        );
        // His own notice went out at 15:40: 29 minutes later nothing, after 30 the managers.
        nudged(&pool, jan, at(15, 40)).await;
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(16, 9))
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(16, 10))
                .await
                .unwrap(),
            1
        );
        assert_eq!(transport.endpoints(), vec![endpoint_of(manager)]);
        assert!(payloads(&transport)[0].contains("Jan Peeters is om 08:00 gestart"));
        assert_eq!(event_claims(&pool, manager).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_restart_after_the_own_notice_is_not_reported_to_the_managers(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        let manager = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let jan = open_day(&pool, &f, a).await;
        reachable(&pool, &f, jan).await;
        // The own notice of the first stretch (07:00 to 15:50) went out at 15:35 and was never
        // claimed again; Jan is back from 19:00 (20:00 local) for an evening, past the limit at once.
        nudged(&pool, jan, at(15, 35)).await;
        tap(&pool, jan, "stop", at(15, 50), a).await;
        tap(&pool, jan, "start", at(19, 0), a).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let e = env(&pool, &f);
        for moment in [at(19, 30), at(19, 31), at(21, 0)] {
            assert_eq!(
                run_forgot_stop_notices(&e, &sender, moment).await.unwrap(),
                0
            );
        }
        assert!(transport.endpoints().is_empty());
        assert_eq!(event_claims(&pool, manager).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_start_added_by_a_correction_is_told_about_too(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        let manager = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        set_margin(&pool, 0).await;
        // Jan cannot get notices himself and has no event of his own today, only an added start.
        let jan = employee(&pool, &f, a, "Jan Peeters").await;
        correction::append(
            &pool,
            &f.keys,
            &correction::NewCorrection {
                person_id: jan,
                target: correction::Target::None,
                kind: domain::EventKind::Start,
                corrected_ts: at(7, 0),
                voids_event: false,
                reason: "Vergeten te starten".into(),
                created_by: manager,
            },
        )
        .await
        .unwrap();
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(
            run_forgot_stop_notices(&env(&pool, &f), &sender, at(16, 0))
                .await
                .unwrap(),
            1
        );
        assert_eq!(transport.endpoints(), vec![endpoint_of(manager)]);
        assert!(payloads(&transport)[0].contains("Jan Peeters is om 08:00 gestart"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_is_never_told_about_their_own_open_day(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        set_margin(&pool, 0).await;
        let first = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        let second = staff(&pool, &f, "Tom Claes", Role::Manager, Some(a)).await;
        // The first manager also works at the school, with a contract and a day that is open.
        role::assign(&pool, first, Role::Employee, Some(a), None)
            .await
            .unwrap();
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00' WHERE id = $1")
            .bind(first)
            .execute(&pool)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        contract::set_schedule(&mut conn, first, &[480, 480, 480, 480, 480, 0, 0])
            .await
            .unwrap();
        drop(conn);
        tap(&pool, first, "start", at(7, 0), a).await;
        // The first manager is nudged themselves, so their day qualifies at 16:10.
        nudged(&pool, first, at(15, 40)).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(
            run_forgot_stop_notices(&env(&pool, &f), &sender, at(16, 10))
                .await
                .unwrap(),
            1
        );
        assert_eq!(transport.endpoints(), vec![endpoint_of(second)]);
        assert_eq!(event_claims(&pool, second).await, 1);
        assert_eq!(event_claims(&pool, first).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_of_another_school_hears_nothing(pool: PgPool) {
        let f = fixture();
        let (a, b) = (
            mk_site(&pool, &f, "School A").await,
            mk_site(&pool, &f, "School B").await,
        );
        let manager_b = staff(&pool, &f, "Tom Claes", Role::Manager, Some(b)).await;
        open_day(&pool, &f, a).await;
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(
            run_forgot_stop_notices(&env(&pool, &f), &sender, at(16, 30))
                .await
                .unwrap(),
            0
        );
        assert!(transport.endpoints().is_empty());
        assert_eq!(event_claims(&pool, manager_b).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_without_a_subscription_is_told_by_mail_about_an_open_day(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        let mailed = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        sqlx::query("DELETE FROM push_subscription WHERE person_id = $1")
            .bind(mailed)
            .execute(&pool)
            .await
            .unwrap();
        give_address(&pool, &f.keys, mailed, "sofie@example.org").await;
        open_day(&pool, &f, a).await;
        let mailer = RecordingMailer::new(Ok(()));
        let (sender, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        let sender = sender.with_mail(mail_channel(&mailer));
        let e = env(&pool, &f);

        // Channel off: nobody can be reached.
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(16, 0))
                .await
                .unwrap(),
            0
        );
        assert!(mailer.recipients().is_empty());
        assert_eq!(event_claims(&pool, mailed).await, 0);

        // Channel on: one mail, and not a second one.
        switch_on(&pool, &f.keys).await;
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(16, 1))
                .await
                .unwrap(),
            1
        );
        assert_eq!(mailer.recipients(), vec!["sofie@example.org".to_string()]);
        let mail = mailer.sent.lock().unwrap()[0].clone();
        assert_eq!(mail.subject, "Nog niet gestopt");
        assert!(
            mail.body
                .contains("Jan Peeters is om 08:00 gestart en nog niet gestopt.")
        );
        assert!(mail.body.contains("https://tijd.example.org/beheer"));
        assert!(transport.endpoints().is_empty());
        assert_eq!(
            run_forgot_stop_notices(&e, &sender, at(16, 2))
                .await
                .unwrap(),
            0
        );
        assert_eq!(event_claims(&pool, mailed).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_failed_delivery_of_the_open_day_notice_gives_the_claim_back(pool: PgPool) {
        let f = fixture();
        let a = mk_site(&pool, &f, "School A").await;
        let manager = staff(&pool, &f, "Sofie Vermeulen", Role::Manager, Some(a)).await;
        open_day(&pool, &f, a).await;
        let e = env(&pool, &f);
        let (failing, _) = recording_sender(&pool, &f, Outcome::Failed);
        assert_eq!(
            run_forgot_stop_notices(&e, &failing, at(16, 0))
                .await
                .unwrap(),
            0
        );
        assert_eq!(event_claims(&pool, manager).await, 0);
        let (working, transport) = recording_sender(&pool, &f, Outcome::Delivered);
        assert_eq!(
            run_forgot_stop_notices(&e, &working, at(16, 1))
                .await
                .unwrap(),
            1
        );
        assert_eq!(transport.endpoints().len(), 1);
        assert_eq!(event_claims(&pool, manager).await, 1);
    }

    #[test]
    fn the_forgot_stop_notice_is_dutch_and_names_the_start() {
        let event = Uuid::nil();
        let n = forgot_stop_notice("Jan Peeters", "07:42", event);
        assert_eq!(n.title, "Nog niet gestopt");
        assert_eq!(
            n.body,
            "Jan Peeters is om 07:42 gestart en nog niet gestopt."
        );
        assert_eq!(n.url, "/beheer");
        assert_eq!(n.tag, format!("forgot-stop-manager-{event}"));
    }
}
