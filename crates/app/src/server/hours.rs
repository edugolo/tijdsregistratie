//! Hours: the per-day overview, day detail, corrections, period validation and contract data
//! behind the `api::hours` server functions, and the signed-in person's own hours behind
//! `api::my_hours`. Every function takes an explicit [`StaffScope`] and checks site and person
//! scope itself, except `my_hours`, which takes a person id and reads nobody else's data.
//! Mutations run in one transaction together with their audit row; audit rows hold ids and field
//! names only, never a reason, a payroll number or a name. Errors are generic towards the client.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use dioxus::prelude::ServerFnError;
use domain::{
    BreakRule, CorrectionHistory, DaySummary, EffectiveEvent, Event, MAX_BREAK_MINUTES,
    MissingSignal, SignalOverrides, SignalSettings, SteeringLink, StopDeviation, ZoneStatus,
    apply_corrections, bearing_and_distance, contract_minutes_on, correction_history,
    day_steering_group, free_text, has_link_in_force, margined_deviation, missing_signal,
    personal_break_on, single_line_allowed, summarize_day,
};
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};
use store::repo::clock_note;
use store::repo::contract::{self, Breaks, Schedule};
use store::repo::contract_type::{self, ContractType};
use store::repo::correction::{self, CorrectionRow, NewCorrection, Target};
use store::repo::export_batch::{self, BatchSummary};
use store::repo::role::{self, Role, ScopeKind, StaffScope};
use store::repo::site::{self, Site};
use store::repo::steering_group;
use store::repo::time_event::{self, EventRow};
use store::repo::{RepoError, audit, person, settings, validation};
use uuid::Uuid;

use super::clock::today_bounds;
use super::days_off::DaysOff;
use super::signals::{self, StopContext, rule_site, stop_deviation_of};
use super::staff::{self, StaffEnv};
use crate::api::hours::{
    ContractDto, ContractTypeDto, CorrectionChangeDto, CorrectionDto, CorrectionKindDto,
    DayDetailDto, DayFlagsDto, DayHoursDto, EffectiveEventDto, ExportedBatchDto, HoursDto,
    LocationHintDto, PersonHoursDto, RawEventDto, ValidationDto,
};
use crate::api::my_hours::{MyDayDto, MyHoursDto, MyWeekDto};

/// Longest range of the overview, in days.
pub const MAX_RANGE_DAYS: i64 = 62;
/// Longest period that can be validated or reopened in one call, in days.
pub const MAX_PERIOD_DAYS: i64 = 366;
pub const PAYROLL_NUMBER_MAX_CHARS: usize = 20;
pub const COST_CENTRE_MAX_CHARS: usize = 50;
const MAX_CONTRACT_MINUTES: u32 = 1440;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum HoursError {
    #[error("forbidden")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("invalid input: {0}")]
    Invalid(&'static str),
    /// The day lies in a validated period.
    #[error("period validated")]
    PeriodValidated,
    /// A replacement to the minute its target already has: it would change nothing.
    #[error("same time")]
    SameTime,
    #[error("conflict: {0}")]
    Conflict(&'static str),
    /// The period was exported for payroll: only an admin reopens it, with a reason
    /// ([`reopen_exported_period`]). Carries the exports, so the screen can say when.
    #[error("period exported")]
    Exported { batches: Vec<ExportedBatchDto> },
    #[error("internal error")]
    Internal,
}

pub type Result<T> = std::result::Result<T, HoursError>;

impl From<RepoError> for HoursError {
    fn from(e: RepoError) -> Self {
        match e {
            RepoError::NotFound => Self::NotFound,
            // Repository errors carry no personal data, so they may be logged.
            e => {
                tracing::error!(error = %e, "hours operation failed");
                Self::Internal
            }
        }
    }
}

impl From<sqlx::Error> for HoursError {
    fn from(e: sqlx::Error) -> Self {
        RepoError::from(e).into()
    }
}

impl From<staff::StaffError> for HoursError {
    fn from(e: staff::StaffError) -> Self {
        match e {
            staff::StaffError::Forbidden => Self::Forbidden,
            staff::StaffError::NotFound => Self::NotFound,
            // Staff errors carry no personal data, so they may be logged.
            e => {
                tracing::error!(error = %e, "staff operation failed");
                Self::Internal
            }
        }
    }
}

impl From<HoursError> for ServerFnError {
    fn from(e: HoursError) -> Self {
        let (code, message) = match &e {
            HoursError::Forbidden => (403, "forbidden"),
            HoursError::NotFound => (404, "not found"),
            HoursError::Invalid(_) => (400, "invalid input"),
            HoursError::PeriodValidated => (409, "period validated"),
            HoursError::SameTime => (400, "same-time"),
            HoursError::Conflict(_) => (409, "conflict"),
            HoursError::Exported { .. } => (409, "period exported"),
            HoursError::Internal => (500, "internal error"),
        };
        // The details of an exported period are `ExportedBatchDto`s: dates and times only.
        let details = match e {
            HoursError::Exported { batches } => serde_json::to_value(batches).ok(),
            _ => None,
        };
        ServerFnError::ServerError {
            message: message.to_string(),
            code,
            details,
        }
    }
}

// --- time helpers ---

/// Local noon of `date`: it exists on every day, also when the clocks change at night.
fn local_noon(tz: Tz, date: NaiveDate) -> Result<DateTime<Utc>> {
    let naive = date.and_hms_opt(12, 0, 0).ok_or(HoursError::Internal)?;
    tz.from_local_datetime(&naive)
        .earliest()
        .map(|t| t.with_timezone(&Utc))
        .ok_or(HoursError::Internal)
}

/// `[start, end)` in UTC of the local day `date`; 23 or 25 hours long when the clocks change.
pub fn day_bounds(tz: Tz, date: NaiveDate) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    Ok(today_bounds(tz, local_noon(tz, date)?))
}

pub(super) fn local_date(tz: Tz, t: DateTime<Utc>) -> NaiveDate {
    t.with_timezone(&tz).date_naive()
}

fn ms(t: DateTime<Utc>) -> i64 {
    t.timestamp_millis()
}

// --- guards ---

fn require_org_wide(scope: &StaffScope) -> Result<()> {
    scope
        .can_view_all_sites()
        .then_some(())
        .ok_or(HoursError::Forbidden)
}

fn require_admin(scope: &StaffScope) -> Result<()> {
    scope
        .can_manage_settings()
        .then_some(())
        .ok_or(HoursError::Forbidden)
}

pub(super) fn check_site(scope: &StaffScope, site_id: Uuid) -> Result<()> {
    (scope.can_view_all_sites() || scope.site_ids.contains(&site_id))
        .then_some(())
        .ok_or(HoursError::Forbidden)
}

/// The employee sites of a person.
async fn person_sites(conn: &mut PgConnection, person_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(role::roles_of(&mut *conn, person_id)
        .await?
        .iter()
        .filter(|r| r.role == Role::Employee)
        .filter_map(|r| r.site_id)
        .collect())
}

/// Person scope: admins and HR reach everyone (an unknown person is `NotFound`), managers the
/// people who work at one of their sites (anyone else looks the same as an unknown person).
/// Returns the person's employee sites.
async fn check_person(
    conn: &mut PgConnection,
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
) -> Result<Vec<Uuid>> {
    if scope.can_view_all_sites() {
        person::get_person(&mut *conn, env.keys, person_id)
            .await?
            .ok_or(HoursError::NotFound)?;
    }
    let sites = person_sites(conn, person_id).await?;
    role::scope_allows_sites(scope, &sites)
        .then_some(sites)
        .ok_or(HoursError::Forbidden)
}

/// Today's date in the organisation's time zone.
pub(super) async fn local_today(env: &StaffEnv<'_>, now: DateTime<Utc>) -> Result<NaiveDate> {
    Ok(local_date(
        settings::get_settings(env.pool).await?.timezone,
        now,
    ))
}

/// R1g for one person: whether the person is wholly in the manager's steering groups on `date`
/// (see [`role::scope_wholly_in_groups`]), which gives the whole person (schedule, whole days)
/// rather than days. `roles` are the person's roles. Reads nothing for a scope without groups.
pub(super) async fn wholly_in_groups<'e>(
    db: impl PgExecutor<'e>,
    scope: &StaffScope,
    person_id: Uuid,
    roles: &[role::RoleAssignment],
    date: NaiveDate,
) -> Result<bool> {
    if scope.steering_group_ids.is_empty() {
        return Ok(false);
    }
    let links = steering_group::links_of(db, &[person_id]).await?;
    let links = links.get(&person_id).map_or(&[][..], Vec::as_slice);
    Ok(role::scope_wholly_in_groups(
        scope, person_id, roles, links, date,
    ))
}

/// The people ever linked to one of `groups` whom the scope may reach through a group: for a
/// manager only employees other than themselves (see [`role::group_reach_candidate`]); admin and
/// HR see everyone.
pub(super) async fn group_members(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    groups: &[Uuid],
) -> Result<Vec<Uuid>> {
    let mut ids = steering_group::people_ever_in(env.pool, groups).await?;
    if !scope.can_view_all_sites() {
        let roles = role::roles_of_many(env.pool, &ids).await?;
        ids.retain(|id| {
            role::group_reach_candidate(scope, *id, roles.get(id).map_or(&[][..], Vec::as_slice))
        });
    }
    Ok(ids)
}

/// Adds the people `ids` that are not in `people` yet and sorts by name. Returns the ids that were
/// added.
pub(super) async fn add_people(
    env: &StaffEnv<'_>,
    people: &mut Vec<person::Person>,
    mut ids: Vec<Uuid>,
) -> Result<Vec<Uuid>> {
    ids.retain(|id| !people.iter().any(|p| p.id == *id));
    people.extend(person::list_people_by_ids(env.pool, env.keys, &ids).await?);
    people.sort_by_cached_key(|p| (p.display_name.to_lowercase(), p.id));
    Ok(ids)
}

/// What [`group_reach_ids`] asks of each candidate.
#[derive(Clone, Copy)]
pub(super) enum GroupReach {
    /// In the manager's groups on some day of the period: listed, with the days of those groups.
    Days(NaiveDate, NaiveDate),
    /// Wholly in the manager's groups on this day.
    Whole(NaiveDate),
}

/// R1g for many: the employees a manager reaches through their steering groups (see
/// [`GroupReach`]). Sorted, never the scope's own person, never a manager, HR or admin; empty for
/// anyone but a manager with groups.
pub(super) async fn group_reach_ids(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    how: GroupReach,
) -> Result<Vec<Uuid>> {
    if scope.steering_group_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = group_members(env, scope, &scope.steering_group_ids).await?;
    let links = steering_group::links_of(env.pool, &ids).await?;
    let roles = role::roles_of_many(env.pool, &ids).await?;
    Ok(ids
        .into_iter()
        .filter(|id| {
            let links = links.get(id).map_or(&[][..], Vec::as_slice);
            let roles = roles.get(id).map_or(&[][..], Vec::as_slice);
            match how {
                GroupReach::Days(from, to) => {
                    role::scope_reaches_by_group(scope, *id, roles, links, from, to)
                }
                GroupReach::Whole(date) => {
                    role::scope_wholly_in_groups(scope, *id, roles, links, date)
                }
            }
        })
        .collect())
}

/// How a scope reaches one day of a person, with the person's employee sites.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reach {
    /// The person works at one of the scope's sites (or the scope sees everyone): every day.
    Person(Vec<Uuid>),
    /// Only this day: an event that day at a site of the scope, or the day's steering group is
    /// one of the scope's. This is a right to check the day, nothing else.
    Day(Vec<Uuid>),
}

impl Reach {
    fn sites(&self) -> &[Uuid] {
        match self {
            Reach::Person(sites) | Reach::Day(sites) => sites,
        }
    }
}

/// Whether the scope reaches the day `date` of `person_id`, whose recorded and effective events
/// are in `data`: through the person ([`check_person`]) or wholly their steering group now and on
/// that day (R1g), else through an event that day at one of its sites, else through the steering
/// group of the day. Anyone else, and an unknown person, gives the same `Forbidden` for a manager
/// (admins and HR get `NotFound` for an unknown person).
async fn check_day(
    conn: &mut PgConnection,
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    date: NaiveDate,
    today: NaiveDate,
    data: &DayData,
) -> Result<Reach> {
    if scope.can_view_all_sites() {
        return check_person(conn, env, scope, person_id)
            .await
            .map(Reach::Person);
    }
    let sites = person_sites(conn, person_id).await?;
    if role::scope_allows_sites(scope, &sites) {
        return Ok(Reach::Person(sites));
    }
    if !scope.steering_group_ids.is_empty() {
        let roles = role::roles_of(&mut *conn, person_id).await?;
        // Wholly in the groups both now and on that day, else only the day is reached: a former
        // member keeps no more than the days of the group, a future member none yet.
        if wholly_in_groups(&mut *conn, scope, person_id, &roles, today).await?
            && wholly_in_groups(&mut *conn, scope, person_id, &roles, date).await?
        {
            return Ok(Reach::Person(sites));
        }
    }
    let at_scope_site = data
        .raw
        .iter()
        .any(|e| e.site_id.is_some_and(|s| scope.site_ids.contains(&s)));
    if at_scope_site {
        return Ok(Reach::Day(sites));
    }
    if !scope.steering_group_ids.is_empty() {
        let roles = role::roles_of(&mut *conn, person_id).await?;
        if !role::group_reach_candidate(scope, person_id, &roles) {
            return Err(HoursError::Forbidden);
        }
        let links = steering_group::links_of(&mut *conn, &[person_id]).await?;
        let links: &[SteeringLink] = links.get(&person_id).map_or(&[][..], Vec::as_slice);
        let day_site = signals::day_site(&data.raw, &data.effective);
        if day_steering_group(links, date, day_site, &sites)
            .is_some_and(|group| scope.steering_group_ids.contains(&group))
        {
            return Ok(Reach::Day(sites));
        }
    }
    Err(HoursError::Forbidden)
}

// --- validation of input ---

/// A reason of 3 to 500 characters, trimmed.
pub fn validate_reason(reason: &str) -> Result<String> {
    free_text(reason)
        .map(str::to_string)
        .ok_or(HoursError::Invalid("reason"))
}

pub(super) fn validate_code(value: &str, max: usize, what: &'static str) -> Result<String> {
    let value = value.trim();
    let n = value.chars().count();
    if n == 0 || n > max || value.chars().any(char::is_control) {
        return Err(HoursError::Invalid(what));
    }
    Ok(value.to_string())
}

/// A contract type code: trimmed, 1 to 20 ASCII letters, digits, `_` or `-`, the first a letter
/// or digit. The code ends up in exports and in the API, so nothing else is allowed (the database
/// enforces the same).
fn validate_contract_type_code(code: &str) -> Result<String> {
    let code = code.trim();
    let mut chars = code.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if plain {
        validate_code(code, contract_type::CODE_MAX_CHARS, "code")
    } else {
        Err(HoursError::Invalid("code"))
    }
}

/// A contract type label: trimmed, 1 to 60 characters on one line, with the character rule of
/// free text (no control, bidi, zero-width or format character, no unassigned or private-use code
/// point) and without a line break or tab.
fn validate_contract_type_label(label: &str) -> Result<String> {
    let label = label.trim();
    let n = label.chars().count();
    if n == 0 || n > contract_type::LABEL_MAX_CHARS || !single_line_allowed(label) {
        return Err(HoursError::Invalid("label"));
    }
    Ok(label.to_string())
}

/// A contract type from the repository; a taken code is a conflict.
fn stored(row: std::result::Result<ContractType, RepoError>) -> Result<ContractType> {
    match row {
        Ok(row) => Ok(row),
        Err(RepoError::Taken(_)) => Err(HoursError::Conflict("code")),
        Err(e) => Err(e.into()),
    }
}

/// A time for a correction: a valid instant, not in the future, on the local day `date`.
fn correction_time(tz: Tz, date: NaiveDate, ms: i64, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let at = DateTime::from_timestamp_millis(ms).ok_or(HoursError::Invalid("time"))?;
    if at > now || local_date(tz, at) != date {
        return Err(HoursError::Invalid("time"));
    }
    Ok(at)
}

/// Whether a correction time lies in the minute of `at`. Staff see and enter times as `HH:MM`,
/// so a raw event with seconds (08:12:34) and a replacement on that minute (08:12) are the same
/// time to them; a replacement that does not move the minute changes nothing.
fn same_minute(new_time: i64, at: DateTime<Utc>) -> bool {
    new_time.div_euclid(60_000) == ms(at).div_euclid(60_000)
}

pub(super) fn check_period(from: NaiveDate, to: NaiveDate, max_days: i64) -> Result<()> {
    let span = (to - from).num_days();
    if span < 0 || span >= max_days {
        return Err(HoursError::Invalid("range"));
    }
    Ok(())
}

// --- day computation ---

fn break_rule(site: Option<&Site>) -> BreakRule {
    site.map_or(
        BreakRule {
            minutes: 0,
            applies_after_minutes: 0,
        },
        Site::break_rule,
    )
}

/// The sites that can lock a person's day: where the day's events were recorded plus the
/// person's current employee sites. A day is closed when ANY of them is validated for it, so
/// moving a person to another school never reopens a validated day. Sorted, without duplicates.
fn relevant_sites(events: &[EventRow], own_sites: &[Uuid]) -> Vec<Uuid> {
    let mut sites: Vec<Uuid> = events
        .iter()
        .filter_map(|e| e.site_id)
        .chain(own_sites.iter().copied())
        .collect();
    sites.sort();
    sites.dedup();
    sites
}

/// Keeps what was recorded at `allowed` sites: their events, and the corrections that depend on
/// them. A correction that adds an event has no site; it is kept only when `adds_visible`.
fn restrict_bucket(bucket: Bucket, allowed: &[Uuid], adds_visible: bool) -> Bucket {
    let events: Vec<EventRow> = bucket
        .events
        .into_iter()
        .filter(|e| e.site_id.is_some_and(|s| allowed.contains(&s)))
        .collect();
    let mut kept: HashSet<Uuid> = HashSet::new();
    loop {
        let before = kept.len();
        for c in &bucket.corrections {
            let keep = match c.target {
                Target::None => adds_visible,
                Target::Event(id) => events.iter().any(|e| e.id == id),
                Target::Addition(id) => kept.contains(&id),
            };
            if keep {
                kept.insert(c.id);
            }
        }
        if kept.len() == before {
            break;
        }
    }
    Bucket {
        events,
        corrections: bucket
            .corrections
            .into_iter()
            .filter(|c| kept.contains(&c.id))
            .collect(),
    }
}

struct Computed {
    summary: DaySummary,
    flags: DayFlagsDto,
    /// A start or stop that still stands was recorded strictly outside the zone; the flags above
    /// also count an uncertain location as out of zone, for the staff overview.
    outside: bool,
    /// Worked minus contract minutes, within the margin of the school that applies (see
    /// [`margined_deviation`]); the worked minutes in `summary` stay exact.
    deviation_minutes: i32,
    /// The contract minutes of the day: 0 on a day off.
    contract_minutes: u32,
    /// The label of the day off this day is for the person, if any.
    day_off: Option<String>,
    /// The site that decides the day ([`signals::day_site`] of the events given).
    site: Option<Uuid>,
}

/// The sum of day differences, saturating at the `i32` range.
fn total_deviation(days: impl Iterator<Item = i32>) -> i32 {
    let sum: i64 = days.map(i64::from).sum();
    i32::try_from(sum).unwrap_or(if sum < 0 { i32::MIN } else { i32::MAX })
}

pub(super) fn raw_pairs(events: &[EventRow]) -> Vec<(Uuid, Event)> {
    events
        .iter()
        .map(|e| {
            (
                e.id,
                Event {
                    kind: e.kind,
                    at: e.server_ts,
                },
            )
        })
        .collect()
}

/// What the signal decision needs to know about a person's day besides its events.
#[derive(Clone, Copy)]
struct SignalDay<'a> {
    date: NaiveDate,
    /// The person's employee schools and every school's overrides, to pick the settings that apply.
    person_sites: &'a [Uuid],
    overrides: &'a HashMap<Uuid, SignalOverrides>,
    organisation: &'a SignalSettings,
    /// What the contract says for this weekday; a day off turns it into 0 (see [`DaysOff`]).
    contract_minutes: u32,
    days_off: &'a DaysOff,
    local_time: chrono::NaiveTime,
}

/// Effective events, totals and flags of one person's day. `final_day` is whether the day lies in
/// the past; `validated` is left false.
fn compute_day(
    events: &[EventRow],
    corrections: &[CorrectionRow],
    rule: &BreakRule,
    signal: SignalDay<'_>,
    now: DateTime<Utc>,
    final_day: bool,
) -> Computed {
    let domain_corrections: Vec<_> = corrections.iter().map(CorrectionRow::to_domain).collect();
    let effective = apply_corrections(&raw_pairs(events), &domain_corrections);
    let plain: Vec<Event> = effective.iter().map(|e| e.event).collect();
    let summary = summarize_day(&plain, rule, now, final_day);
    let settings = signals::settings_for(
        events,
        &effective,
        signal.person_sites,
        signal.overrides,
        signal.organisation,
    );
    let site = signals::day_site(events, &effective);
    let day_off = signal
        .days_off
        .covering(signal.date, site, signal.person_sites)
        .map(|d| d.label.clone());
    let contract_minutes = signal.days_off.contract_minutes(
        signal.contract_minutes,
        signal.date,
        site,
        signal.person_sites,
    );
    let deviation_minutes = margined_deviation(
        summary.net_minutes,
        contract_minutes,
        settings.difference_margin_minutes,
    );
    let signal = missing_signal(
        &plain,
        contract_minutes,
        now,
        signal.local_time,
        &settings,
        final_day,
    );
    // Zone flags only count for events as they were recorded; a corrected time has no zone check.
    let zones: HashMap<Uuid, ZoneStatus> = events.iter().map(|e| (e.id, e.zone_status)).collect();
    let recorded = effective
        .iter()
        .filter(|e| !e.corrected)
        .filter_map(|e| zones.get(&e.key));
    let (mut out_of_zone, mut no_location, mut outside) = (false, false, false);
    for zone in recorded {
        match zone {
            ZoneStatus::OutOfZone => {
                out_of_zone = true;
                outside = true;
            }
            ZoneStatus::Uncertain => out_of_zone = true,
            ZoneStatus::NoLocation => no_location = true,
            ZoneStatus::InZone => {}
        }
    }
    let flags = DayFlagsDto {
        out_of_zone,
        no_location,
        missing_stop: matches!(signal, Some(MissingSignal::Stop { .. })),
        missing_start: matches!(signal, Some(MissingSignal::Start { .. })),
        corrected: !corrections.is_empty(),
        validated: false,
    };
    Computed {
        summary,
        flags,
        outside,
        deviation_minutes,
        contract_minutes,
        day_off,
        site,
    }
}

// --- overview ---

/// One person's recorded events and corrections of one local day.
#[derive(Default)]
struct Bucket {
    events: Vec<EventRow>,
    corrections: Vec<CorrectionRow>,
}

pub(super) async fn employee_sites_of(
    pool: &PgPool,
    person_ids: &[Uuid],
) -> std::result::Result<HashMap<Uuid, Vec<Uuid>>, RepoError> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT person_id, site_id FROM role_assignment \
         WHERE role = 'employee' AND site_id IS NOT NULL AND person_id = ANY($1) \
         ORDER BY site_id",
    )
    .bind(person_ids)
    .fetch_all(pool)
    .await?;
    let mut out: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (person_id, site_id) in rows {
        out.entry(person_id).or_default().push(site_id);
    }
    Ok(out)
}

/// Groups events and corrections per person and local day. A correction lies on the day of its
/// target (corrections keep their target on the same day), an addition on its own day.
fn bucket_by_day(
    tz: Tz,
    events: Vec<EventRow>,
    corrections: Vec<CorrectionRow>,
) -> BTreeMap<(Uuid, NaiveDate), Bucket> {
    let mut day_of: HashMap<Uuid, NaiveDate> = HashMap::new();
    for e in &events {
        day_of.insert(e.id, local_date(tz, e.server_ts));
    }
    for c in corrections.iter().filter(|c| c.target == Target::None) {
        day_of.insert(c.id, local_date(tz, c.corrected_ts));
    }
    let mut buckets: BTreeMap<(Uuid, NaiveDate), Bucket> = BTreeMap::new();
    for e in events {
        let date = local_date(tz, e.server_ts);
        buckets
            .entry((e.person_id, date))
            .or_default()
            .events
            .push(e);
    }
    for c in corrections {
        let date = match c.target {
            Target::None => Some(local_date(tz, c.corrected_ts)),
            Target::Event(id) | Target::Addition(id) => day_of.get(&id).copied(),
        };
        if let Some(date) = date {
            buckets
                .entry((c.person_id, date))
                .or_default()
                .corrections
                .push(c);
        }
    }
    buckets
}

/// The people who work at the sites in scope (or at `site_id`): everyone for admin and HR, the
/// employees of those sites for a manager. Their days are all there is, as the follow-up needs.
async fn people_at(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Option<Uuid>,
) -> Result<Vec<person::Person>> {
    Ok(match (site_id, scope.can_view_all_sites()) {
        (Some(s), _) => person::list_people_for_sites(env.pool, env.keys, &[s]).await?,
        (None, true) => person::list_all_people(env.pool, env.keys).await?,
        (None, false) => person::list_people_for_sites(env.pool, env.keys, &scope.site_ids).await?,
    })
}

/// The people a manager reaches through single days over `[from, to]`: someone with an event at
/// one of `sites`, and the people ever linked to one of `groups`. Sorted, without duplicates.
async fn day_reach_ids(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    tz: Tz,
    sites: &[Uuid],
    groups: &[Uuid],
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<Uuid>> {
    let (start, _) = day_bounds(tz, from)?;
    let (_, end) = day_bounds(tz, to)?;
    let mut ids = time_event::people_at_sites_between(env.pool, sites, start, end).await?;
    ids.extend(group_members(env, scope, groups).await?);
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// The steering groups of the scope that count in a view: none in a view of one site.
fn reach_groups(scope: &StaffScope, with_groups: bool) -> &[Uuid] {
    if with_groups {
        &scope.steering_group_ids
    } else {
        &[]
    }
}

/// The period of an overview and the moment it is made.
#[derive(Clone, Copy)]
struct Window {
    tz: Tz,
    from: NaiveDate,
    to: NaiveDate,
    now: DateTime<Utc>,
}

/// The overview of `people` (the people of the sites in scope, all their days) plus, for a
/// manager, the people reached through single days: those with an event at one of `sites`, and
/// with `with_groups` those of the scope's steering groups. They only get the days that are in
/// reach ([`DayFilter::Reach`]); nobody is listed twice.
async fn hours_with_day_reach(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    window: Window,
    mut people: Vec<person::Person>,
    sites: &[Uuid],
    with_groups: bool,
) -> Result<HoursDto> {
    let Window { tz, from, to, now } = window;
    if scope.can_view_all_sites() {
        return hours_of(env, tz, people, from, to, now).await;
    }
    let groups = reach_groups(scope, with_groups);
    let day_only = day_reach_ids(env, scope, tz, sites, groups, from, to).await?;
    let day_only = add_people(env, &mut people, day_only).await?;
    let mut filters = DayFilters::all();
    for id in day_only {
        filters
            .people
            .insert(id, DayFilter::Reach { sites, groups });
    }
    hours_of_sites(env, tz, people, from, to, now, &filters).await
}

/// The overview of the people at the sites in scope (or at `site_id`) with all their days and, for
/// a manager without a site filter, of the employees of their steering groups (R1g) with only the
/// days that belong to those groups, as far as today. The follow-up builds on this, so it never
/// inherits the days a manager reaches through a single day only.
pub async fn hours_of_people(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    from: NaiveDate,
    to: NaiveDate,
    site_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<HoursDto> {
    check_period(from, to, MAX_RANGE_DAYS)?;
    if let Some(site_id) = site_id {
        check_site(scope, site_id)?;
    }
    let tz = settings::get_settings(env.pool).await?.timezone;
    let mut people = people_at(env, scope, site_id).await?;
    let today = local_date(tz, now);
    if site_id.is_some() || scope.can_view_all_sites() || from > today {
        return hours_of(env, tz, people, from, to, now).await;
    }
    let by_group = group_reach_ids(env, scope, GroupReach::Days(from, to.min(today))).await?;
    let by_group = add_people(env, &mut people, by_group).await?;
    let mut filters = DayFilters::all();
    for id in by_group {
        filters.people.insert(
            id,
            DayFilter::Reach {
                sites: &[],
                groups: &scope.steering_group_ids,
            },
        );
    }
    hours_of_sites(env, tz, people, from, to, now, &filters).await
}

/// The hours overview: of one person (`person_id`), of one site, or of everything in scope. A
/// manager gets the people of their sites with all their days, plus the days they reach without
/// reaching the person: of people with an event at the shown sites that day, and (without a site
/// filter) of the days that belong to a steering group they are responsible for.
pub async fn hours(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    from: NaiveDate,
    to: NaiveDate,
    site_id: Option<Uuid>,
    person_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<HoursDto> {
    check_period(from, to, MAX_RANGE_DAYS)?;
    if let Some(site_id) = site_id {
        check_site(scope, site_id)?;
    }
    let tz = settings::get_settings(env.pool).await?.timezone;
    let sites: Vec<Uuid> = site_id.map_or_else(|| scope.site_ids.clone(), |s| vec![s]);
    let with_groups = site_id.is_none();

    let Some(id) = person_id else {
        let people = people_at(env, scope, site_id).await?;
        let window = Window { tz, from, to, now };
        return hours_with_day_reach(env, scope, window, people, &sites, with_groups).await;
    };
    let mut conn = env.pool.acquire().await?;
    if scope.can_view_all_sites() {
        let employee_sites = check_person(&mut conn, env, scope, id).await?;
        let people = if site_id.is_some_and(|s| !employee_sites.contains(&s)) {
            Vec::new()
        } else {
            person::get_person(&mut *conn, env.keys, id)
                .await?
                .into_iter()
                .collect()
        };
        return hours_of(env, tz, people, from, to, now).await;
    }
    let employee_sites = person_sites(&mut conn, id).await?;
    let whole_person = role::scope_allows_sites(scope, &employee_sites)
        && site_id.is_none_or(|s| employee_sites.contains(&s));
    let groups = reach_groups(scope, with_groups);
    let mut filters = DayFilters::all();
    if !whole_person {
        let reached = day_reach_ids(env, scope, tz, &sites, groups, from, to)
            .await?
            .contains(&id);
        if !reached {
            // Someone of the scope who is not at the shown site has no days there; anyone else
            // looks like an unknown person.
            return if role::scope_allows_sites(scope, &employee_sites) {
                Ok(HoursDto {
                    from,
                    to,
                    people: Vec::new(),
                    waiting_sites: Vec::new(),
                })
            } else {
                Err(HoursError::Forbidden)
            };
        }
        filters.people.insert(
            id,
            DayFilter::Reach {
                sites: &sites,
                groups,
            },
        );
    }
    let people = person::get_person(&mut *conn, env.keys, id)
        .await?
        .into_iter()
        .collect();
    hours_of_sites(env, tz, people, from, to, now, &filters).await
}

/// [`hours`] for the sites of a group, limited to the caller's scope: the same people as picking
/// each of those sites in turn.
pub async fn hours_group(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    from: NaiveDate,
    to: NaiveDate,
    group_id: Uuid,
    now: DateTime<Utc>,
) -> Result<HoursDto> {
    check_period(from, to, MAX_RANGE_DAYS)?;
    let sites = super::site_groups::sites_in_scope(env, scope, group_id).await?;
    let tz = settings::get_settings(env.pool).await?.timezone;
    let people = person::list_people_for_sites(env.pool, env.keys, &sites).await?;
    let window = Window { tz, from, to, now };
    hours_with_day_reach(env, scope, window, people, &sites, false).await
}

/// The people among `ids` whose day `date` belongs to one of `groups`, by the same rule as the
/// hours: from the registrations of that day, else from the person's default.
pub(super) async fn people_in_groups_on(
    env: &StaffEnv<'_>,
    tz: Tz,
    ids: &[Uuid],
    groups: &[Uuid],
    date: NaiveDate,
    now: DateTime<Utc>,
) -> Result<HashSet<Uuid>> {
    let listed: HashMap<Uuid, Option<Uuid>> =
        day_facts(env, tz, ids, date, date, now, &DayFilters::all())
            .await?
            .into_iter()
            .filter_map(|p| Some((p.person_id, p.days.first()?.steering_group_id)))
            .collect();
    let links = steering_group::links_of(env.pool, ids).await?;
    let sites = employee_sites_of(env.pool, ids).await?;
    Ok(ids
        .iter()
        .copied()
        .filter(|id| {
            let group = listed.get(id).copied().unwrap_or_else(|| {
                day_steering_group(
                    links.get(id).map_or(&[][..], Vec::as_slice),
                    date,
                    None,
                    sites.get(id).map_or(&[][..], Vec::as_slice),
                )
            });
            group.is_some_and(|g| groups.contains(&g))
        })
        .collect())
}

/// The overview of one steering group: the days that belong to it, of everyone ever linked to it.
/// Admin and HR for any group (an unknown group is `NotFound`), a manager only for a group they
/// are responsible for (anything else looks like an unknown group).
pub async fn hours_steering_group(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    from: NaiveDate,
    to: NaiveDate,
    group_id: Uuid,
    now: DateTime<Utc>,
) -> Result<HoursDto> {
    check_period(from, to, MAX_RANGE_DAYS)?;
    if scope.can_view_all_sites() {
        steering_group::get(env.pool, group_id)
            .await?
            .ok_or(HoursError::NotFound)?;
    } else if !scope.steering_group_ids.contains(&group_id) {
        return Err(HoursError::Forbidden);
    }
    let tz = settings::get_settings(env.pool).await?.timezone;
    let ids = group_members(env, scope, &[group_id]).await?;
    let people = person::list_people_by_ids(env.pool, env.keys, &ids).await?;
    let only = [group_id];
    let filters = DayFilters::fallback(DayFilter::Reach {
        sites: &[],
        groups: &only,
    });
    let (mut overview, waiting) =
        hours_and_waiting(env, tz, people, from, to, now, &filters).await?;
    let mut names: Vec<String> = site::list_sites(env.pool, env.keys, false)
        .await?
        .into_iter()
        .filter(|s| waiting.contains(&s.id))
        .map(|s| s.name)
        .collect();
    names.sort_by_cached_key(|name| name.to_lowercase());
    overview.waiting_sites = names;
    Ok(overview)
}

/// The overview of `people` (already scope-checked by the caller) over `[from, to]`.
pub(super) async fn hours_of(
    env: &StaffEnv<'_>,
    tz: Tz,
    people: Vec<person::Person>,
    from: NaiveDate,
    to: NaiveDate,
    now: DateTime<Utc>,
) -> Result<HoursDto> {
    hours_of_sites(env, tz, people, from, to, now, &DayFilters::all()).await
}

/// The site of the first effective event of a whole day, as [`signals::day_site`] decides it.
fn full_day_site(bucket: &Bucket) -> Option<Uuid> {
    let corrections: Vec<_> = bucket
        .corrections
        .iter()
        .map(CorrectionRow::to_domain)
        .collect();
    let effective = apply_corrections(&raw_pairs(&bucket.events), &corrections);
    signals::day_site(&bucket.events, &effective)
}

/// Where a day started, relative to the person's own sites.
#[derive(Default)]
pub(super) struct SitePlacement {
    pub(super) site_name: Option<String>,
    /// The site is not one of the person's employee sites.
    pub(super) other_site: bool,
    /// The person's first employee site.
    pub(super) default_site_name: Option<String>,
}

/// The [`SitePlacement`] of a day started at `site` for a person with employee sites `own`.
pub(super) fn site_placement(
    site: Option<Uuid>,
    own: &[Uuid],
    sites: &HashMap<Uuid, Site>,
) -> SitePlacement {
    let name = |id: &Uuid| sites.get(id).map(|s| s.name.clone());
    SitePlacement {
        site_name: site.as_ref().and_then(name),
        other_site: site.is_some_and(|s| !own.contains(&s)),
        default_site_name: own.first().and_then(name),
    }
}

/// One day as computed, before the choice what to show.
pub(super) struct DayFacts {
    pub(super) date: NaiveDate,
    placement: SitePlacement,
    summary: DaySummary,
    /// 0 on a day off.
    contract_minutes: u32,
    /// The label of the day off, when the day is one for this person.
    day_off: Option<String>,
    /// Difference with the contract within the margin; see [`Computed::deviation_minutes`].
    deviation_minutes: i32,
    /// The flags of the staff overview: an uncertain location also counts as out of zone, and
    /// `validated` is filled in.
    flags: DayFlagsDto,
    /// A start or stop that still stands was recorded strictly outside the zone.
    outside: bool,
    /// The site that decides the day (see [`signals::day_site`]), from everything recorded that
    /// day, also when `restrict` hides some of it.
    pub(super) day_site: Option<Uuid>,
    /// The steering group the day's hours belong to for payroll, from the same full day.
    pub(super) steering_group_id: Option<Uuid>,
    /// The day lies on or after the day the organisation started to use steering groups (the
    /// earliest link of anybody). Before it, a missing group means nothing.
    pub(super) steering_applies: bool,
    /// The day applies and nobody ever said anything about the person's group for it: no link in
    /// force at all. A day put in no group on purpose is not missing.
    pub(super) steering_missing: bool,
}

/// The overview line of a day. `labels` are the code and name of every steering group.
pub(super) fn day_dto(day: DayFacts, labels: &HashMap<Uuid, (String, String)>) -> DayHoursDto {
    let label = day.steering_group_id.and_then(|id| labels.get(&id));
    DayHoursDto {
        date: day.date,
        start: day.summary.first_start.map(ms),
        stop: day.summary.last_stop.map(ms),
        break_minutes: day.summary.break_minutes,
        worked_minutes: day.summary.net_minutes,
        contract_minutes: day.contract_minutes,
        day_off: day.day_off,
        deviation_minutes: day.deviation_minutes,
        flags: day.flags,
        steering_group_code: label.map(|(code, _)| code.clone()),
        steering_group_name: label.map(|(_, name)| name.clone()),
        site_name: day.placement.site_name,
        other_site: day.placement.other_site,
        default_site_name: day.placement.default_site_name,
    }
}

/// Which days of a person are listed, and how much of each.
#[derive(Clone, Copy)]
pub(super) enum DayFilter<'a> {
    /// Every day, as recorded.
    All,
    /// Only what was recorded at these sites (an API key limited to sites): events and days
    /// elsewhere, and what depends on them, are left out, and `validated` looks at those sites
    /// only.
    Events(&'a [Uuid]),
    /// Whole days, but only those with an event at one of `sites` or whose steering group is one
    /// of `groups`: the days a manager reaches without reaching the person.
    Reach {
        sites: &'a [Uuid],
        groups: &'a [Uuid],
    },
}

/// The [`DayFilter`] of each person: `fallback`, unless the person has one of their own.
pub(super) struct DayFilters<'a> {
    fallback: DayFilter<'a>,
    /// The people whose filter is not `fallback`.
    people: HashMap<Uuid, DayFilter<'a>>,
}

impl<'a> DayFilters<'a> {
    pub(super) fn all() -> Self {
        Self::fallback(DayFilter::All)
    }

    /// `None`: every day; `Some`: [`DayFilter::Events`] for everybody.
    pub(super) fn events(restrict: Option<&'a [Uuid]>) -> Self {
        Self::fallback(restrict.map_or(DayFilter::All, DayFilter::Events))
    }

    pub(super) fn fallback(fallback: DayFilter<'a>) -> Self {
        Self {
            fallback,
            people: HashMap::new(),
        }
    }

    fn of(&self, person_id: Uuid) -> DayFilter<'a> {
        self.people
            .get(&person_id)
            .copied()
            .unwrap_or(self.fallback)
    }
}

/// One person's days over `[from, to]`, as computed.
pub(super) struct PersonDays {
    pub(super) person_id: Uuid,
    has_contract: bool,
    pub(super) days: Vec<DayFacts>,
    /// The person's employee sites, whatever the restriction, ordered by id.
    pub(super) own_sites: Vec<Uuid>,
}

/// The days of each person in `ids` over `[from, to]`, in that order and without the people who
/// have none: days with events or corrections, plus contract days up to today. `filters` says
/// per person which days count. With [`DayFilter::Events`] only what was recorded at those sites
/// counts: events and days elsewhere, and what depends on them, are left out, and `validated`
/// looks at those sites only; a day without anything recorded there is only listed for a contract
/// day of a person who works exclusively at those sites.
pub(super) async fn day_facts(
    env: &StaffEnv<'_>,
    tz: Tz,
    ids: &[Uuid],
    from: NaiveDate,
    to: NaiveDate,
    now: DateTime<Utc>,
    filters: &DayFilters<'_>,
) -> Result<Vec<PersonDays>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }

    let (from_utc, _) = day_bounds(tz, from)?;
    let (_, to_utc) = day_bounds(tz, to)?;
    let sites: HashMap<Uuid, Site> = site::list_sites(env.pool, env.keys, false)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let org_signals = settings::get_settings(env.pool).await?.signals;
    let overrides = site::signal_overrides(env.pool).await?;
    let created = person::created_at(env.pool, ids).await?;
    let person_sites = employee_sites_of(env.pool, ids).await?;
    let schedules = contract::schedules(env.pool, ids).await?;
    let personal_breaks = contract::breaks(env.pool, ids).await?;
    let days_off = DaysOff::load(env.pool, from, to).await?;
    let steering_links = steering_group::links_of(env.pool, ids).await?;
    let steering_from = steering_group::first_link_date(env.pool).await?;
    let events = time_event::events_between(env.pool, ids, from_utc, to_utc).await?;
    let corrections = correction::between(env.pool, ids, from_utc, to_utc).await?;
    let all_site_ids: Vec<Uuid> = events
        .iter()
        .filter_map(|e| e.site_id)
        .chain(person_sites.values().flatten().copied())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let validations = validation::active_between(env.pool, &all_site_ids, from, to).await?;
    let mut buckets = bucket_by_day(tz, events, corrections);
    let today = local_date(tz, now);
    let local_time = now.with_timezone(&tz).time();

    let mut out = Vec::new();
    for id in ids {
        let filter = filters.of(*id);
        let restrict = match filter {
            DayFilter::Events(allowed) => Some(allowed),
            DayFilter::All | DayFilter::Reach { .. } => None,
        };
        let all_own = person_sites.get(id).map_or(&[][..], Vec::as_slice);
        let own_sites: Vec<Uuid> = match restrict {
            Some(allowed) => all_own
                .iter()
                .copied()
                .filter(|s| allowed.contains(s))
                .collect(),
            None => all_own.to_vec(),
        };
        let only_allowed = own_sites.len() == all_own.len();
        let schedule = schedules.get(id).copied();
        let enrolled_on = created.get(id).map(|t| t.with_timezone(&tz).date_naive());
        let links: &[SteeringLink] = steering_links.get(id).map_or(&[][..], Vec::as_slice);
        let mut days = Vec::new();
        let mut date = from;
        while date <= to {
            // Nobody has a contract day, nor a missing registration, from before they existed as
            // a person.
            let existed = enrolled_on.is_none_or(|d| date >= d);
            let scheduled = schedule
                .filter(|_| existed)
                .map_or(0, |s| contract_minutes_on(&s, date));
            let full = buckets.remove(&(*id, date));
            // The day's site and group come from everything recorded that day, before a
            // restriction hides part of it: the group of a day never depends on who asks.
            // A restriction or a reach filter needs the site before the day is computed;
            // otherwise `compute_day` finds the same site.
            let needs_site_first = restrict.is_some() || matches!(filter, DayFilter::Reach { .. });
            let site_first = if needs_site_first {
                full.as_ref().and_then(full_day_site)
            } else {
                None
            };
            let in_reach = match filter {
                DayFilter::All | DayFilter::Events(_) => true,
                DayFilter::Reach { sites, groups } => {
                    full.as_ref().is_some_and(|b| {
                        b.events
                            .iter()
                            .any(|e| e.site_id.is_some_and(|s| sites.contains(&s)))
                    }) || day_steering_group(links, date, site_first, all_own)
                        .is_some_and(|g| groups.contains(&g))
                }
            };
            let bucket = full.map(|b| match restrict {
                Some(allowed) => restrict_bucket(b, allowed, only_allowed),
                None => b,
            });
            let listed = bucket
                .as_ref()
                .is_some_and(|b| !b.events.is_empty() || !b.corrections.is_empty());
            // Without a recorded event no school decides the day: see `DaysOff::covering`.
            let contract_day = days_off.contract_minutes(scheduled, date, None, &own_sites) > 0
                && date <= today
                && only_allowed;
            if in_reach && (listed || contract_day) {
                let bucket = bucket.unwrap_or_default();
                let personal = personal_breaks
                    .get(id)
                    .and_then(|breaks| personal_break_on(breaks, date));
                let rule = break_rule(rule_site(&bucket.events, &own_sites, &sites))
                    .with_personal(personal);
                let relevant = relevant_sites(&bucket.events, &own_sites);
                let computed = compute_day(
                    &bucket.events,
                    &bucket.corrections,
                    &rule,
                    SignalDay {
                        date,
                        person_sites: &own_sites,
                        overrides: &overrides,
                        organisation: &org_signals,
                        contract_minutes: scheduled,
                        days_off: &days_off,
                        local_time,
                    },
                    now,
                    date < today,
                );
                let mut flags = computed.flags;
                flags.validated = validations.iter().any(|v| {
                    relevant.contains(&v.site_id) && v.period_start <= date && date <= v.period_end
                });
                let day_site = if needs_site_first {
                    site_first
                } else {
                    computed.site
                };
                let steering_group_id = day_steering_group(links, date, day_site, all_own);
                let steering_applies = steering_from.is_some_and(|from| date >= from);
                days.push(DayFacts {
                    date,
                    placement: site_placement(day_site, all_own, &sites),
                    summary: computed.summary,
                    contract_minutes: computed.contract_minutes,
                    day_off: computed.day_off,
                    deviation_minutes: computed.deviation_minutes,
                    flags,
                    outside: computed.outside,
                    day_site,
                    steering_group_id,
                    steering_applies,
                    steering_missing: steering_applies
                        && !has_link_in_force(links, date, day_site, all_own),
                });
            }
            date = date.succ_opt().ok_or(HoursError::Internal)?;
        }
        if days.is_empty() {
            continue;
        }
        out.push(PersonDays {
            person_id: *id,
            has_contract: schedule.is_some(),
            days,
            own_sites: all_own.to_vec(),
        });
    }
    Ok(out)
}

/// Like [`hours_of`], with the days of each person chosen by `filters` (see [`day_facts`]).
pub(super) async fn hours_of_sites(
    env: &StaffEnv<'_>,
    tz: Tz,
    people: Vec<person::Person>,
    from: NaiveDate,
    to: NaiveDate,
    now: DateTime<Utc>,
    filters: &DayFilters<'_>,
) -> Result<HoursDto> {
    Ok(hours_and_waiting(env, tz, people, from, to, now, filters)
        .await?
        .0)
}

/// [`hours_of_sites`], and the sites that decide a day that is not validated yet (see
/// [`DayFacts::day_site`]): where the validation of those days is still to be made.
async fn hours_and_waiting(
    env: &StaffEnv<'_>,
    tz: Tz,
    people: Vec<person::Person>,
    from: NaiveDate,
    to: NaiveDate,
    now: DateTime<Utc>,
    filters: &DayFilters<'_>,
) -> Result<(HoursDto, HashSet<Uuid>)> {
    let ids: Vec<Uuid> = people.iter().map(|p| p.id).collect();
    let labels = steering_group::labels(env.pool).await?;
    let mut facts: HashMap<Uuid, PersonDays> = day_facts(env, tz, &ids, from, to, now, filters)
        .await?
        .into_iter()
        .map(|p| (p.person_id, p))
        .collect();
    let waiting: HashSet<Uuid> = facts
        .values()
        .flat_map(|p| &p.days)
        .filter(|d| !d.flags.validated)
        .filter_map(|d| d.day_site)
        .collect();
    let people = people
        .into_iter()
        .filter_map(|p| facts.remove(&p.id).map(|days| (p, days)))
        .map(|(p, facts)| {
            let PersonDays {
                has_contract, days, ..
            } = facts;
            let days: Vec<DayHoursDto> = days.into_iter().map(|d| day_dto(d, &labels)).collect();
            let deviation = total_deviation(days.iter().map(|d| d.deviation_minutes));
            let worked: u32 = days.iter().map(|d| d.worked_minutes).sum();
            let contracted: u32 = days.iter().map(|d| d.contract_minutes).sum();
            PersonHoursDto {
                person_id: p.id,
                name: p.display_name,
                has_contract,
                days,
                worked_minutes: worked,
                contract_minutes: contracted,
                deviation_minutes: deviation,
            }
        })
        .collect();
    let overview = HoursDto {
        from,
        to,
        people,
        waiting_sites: Vec::new(),
    };
    Ok((overview, waiting))
}

// --- day detail ---

struct DayData {
    raw: Vec<EventRow>,
    corrections: Vec<CorrectionRow>,
    effective: Vec<EffectiveEvent>,
    history: CorrectionHistory,
}

async fn load_day(
    conn: &mut PgConnection,
    person_id: Uuid,
    tz: Tz,
    date: NaiveDate,
) -> Result<DayData> {
    let (start, end) = day_bounds(tz, date)?;
    let raw = time_event::events_between(&mut *conn, &[person_id], start, end).await?;
    let corrections = correction::between(&mut *conn, &[person_id], start, end).await?;
    let pairs = raw_pairs(&raw);
    let domain_corrections: Vec<_> = corrections.iter().map(CorrectionRow::to_domain).collect();
    let effective = apply_corrections(&pairs, &domain_corrections);
    let history = correction_history(&pairs, &domain_corrections);
    Ok(DayData {
        raw,
        corrections,
        effective,
        history,
    })
}

/// The early or late stop that ends the day of `data`, decided like the one on the employee's stop
/// screen and the "Vandaag" page.
async fn day_stop_deviation(
    env: &StaffEnv<'_>,
    person_id: Uuid,
    person_sites: &[Uuid],
    date: NaiveDate,
    data: &DayData,
) -> Result<Option<StopDeviation>> {
    let rules = site::break_rules(env.pool).await?;
    let overrides = site::signal_overrides(env.pool).await?;
    let organisation = settings::get_settings(env.pool).await?.signals;
    let (scheduled, personal_break) = contract::day_terms(env.pool, person_id, date).await?;
    let days_off = DaysOff::load(env.pool, date, date).await?;
    Ok(stop_deviation_of(
        &data.raw,
        &data.effective,
        person_sites,
        &StopContext {
            rules: &rules,
            overrides: &overrides,
            organisation: &organisation,
            days_off: &days_off,
            personal_break,
        },
        date,
        scheduled,
    ))
}

/// Where a flagged registration happened, seen from its site: the site recorded at clock time, or
/// else the nearest linked site. Coordinates are decrypted here and never leave the server; the
/// result is `(hint, purged)`. Not flagged, or without a usable site: `(None, false)`.
async fn location_hint(
    env: &StaffEnv<'_>,
    event: &EventRow,
    linked_sites: &[Site],
) -> Result<(Option<LocationHintDto>, bool)> {
    if !matches!(
        event.zone_status,
        ZoneStatus::OutOfZone | ZoneStatus::Uncertain
    ) {
        return Ok((None, false));
    }
    let Some(fix) = time_event::event_location(env.pool, env.keys, event.id).await? else {
        return Ok((None, true));
    };
    let recorded = event
        .site_id
        .and_then(|id| linked_sites.iter().find(|s| s.id == id));
    let nearest = || {
        linked_sites
            .iter()
            .filter_map(|s| Some((s, site::to_zone(s)?)))
            .min_by(|a, b| {
                domain::haversine_m(fix.point, a.1.center)
                    .total_cmp(&domain::haversine_m(fix.point, b.1.center))
            })
            .map(|(s, _)| s)
    };
    let Some(site) = recorded.or_else(nearest) else {
        return Ok((None, false));
    };
    let Some(zone) = site::to_zone(site) else {
        return Ok((None, false));
    };
    let (metres, direction) = bearing_and_distance(zone.center, fix.point);
    Ok((
        Some(LocationHintDto {
            site_name: site.name.clone(),
            metres,
            direction,
            accuracy_m: fix.accuracy_m.max(0.0).round() as u32,
            radius_m: site.radius_m.max(0.0).round() as u32,
        }),
        false,
    ))
}

async fn detail(
    conn: &mut PgConnection,
    env: &StaffEnv<'_>,
    person_id: Uuid,
    sites: &[Uuid],
    date: NaiveDate,
    data: DayData,
    visible: Option<&[Uuid]>,
) -> Result<DayDetailDto> {
    let name = person::get_person(&mut *conn, env.keys, person_id)
        .await?
        .ok_or(HoursError::NotFound)?
        .display_name;
    let mut names: HashMap<Uuid, String> = HashMap::new();
    let mut corrections = Vec::new();
    for c in &data.corrections {
        if let std::collections::hash_map::Entry::Vacant(slot) = names.entry(c.created_by) {
            let by = person::get_person(&mut *conn, env.keys, c.created_by)
                .await?
                .map(|p| p.display_name)
                .unwrap_or_default();
            slot.insert(by);
        }
        corrections.push(CorrectionDto {
            id: c.id,
            change: match (c.target, c.voids_event) {
                (Target::None, _) => CorrectionKindDto::Add,
                (_, true) => CorrectionKindDto::Void,
                (_, false) => CorrectionKindDto::Replace,
            },
            target_id: match c.target {
                Target::None => None,
                Target::Event(id) | Target::Addition(id) => Some(id),
            },
            event_kind: c.kind,
            at: ms(c.corrected_ts),
            previous_at: data.history.previous_at.get(&c.id).copied().map(ms),
            reason: correction::reason(&mut *conn, env.keys, c.id).await?,
            created_by: c.created_by,
            created_by_name: names.get(&c.created_by).cloned().unwrap_or_default(),
            created_at: ms(c.created_at),
        });
    }
    let event_ids: Vec<Uuid> = data.raw.iter().map(|e| e.id).collect();
    let mut notes = clock_note::notes_for_events(&mut *conn, env.keys, &event_ids).await?;
    let stop_deviation = day_stop_deviation(env, person_id, sites, date, &data).await?;
    // With `visible` (a manager who reaches only this day) the sites of the day's events count as
    // the person's sites too, so a hint is measured from the site where it was recorded.
    let mut hint_sites: Vec<Uuid> = sites.to_vec();
    if visible.is_some() {
        hint_sites.extend(data.raw.iter().filter_map(|e| e.site_id));
        hint_sites.sort();
        hint_sites.dedup();
    }
    let mut linked_sites = Vec::new();
    for id in &hint_sites {
        linked_sites.extend(site::get_site(&mut *conn, env.keys, *id).await?);
    }
    let all_sites: HashMap<Uuid, Site> = site::list_sites(env.pool, env.keys, false)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let own_sites = employee_sites_of(env.pool, &[person_id])
        .await?
        .remove(&person_id)
        .unwrap_or_default();
    let mut events = Vec::with_capacity(data.raw.len());
    for e in &data.raw {
        let placement = site_placement(e.site_id, &own_sites, &all_sites);
        // The note and the place of an event at a site outside the manager's own are not theirs
        // to read; the time, kind, site and zone status are what checking the day needs.
        let shown = visible.is_none_or(|own| e.site_id.is_some_and(|s| own.contains(&s)));
        let (location, location_purged) = if shown {
            location_hint(env, e, &linked_sites).await?
        } else {
            (None, false)
        };
        events.push(RawEventDto {
            id: e.id,
            kind: e.kind,
            at: ms(e.server_ts),
            site_id: e.site_id,
            site_name: placement.site_name,
            other_site: placement.other_site,
            zone_status: e.zone_status,
            note: shown.then(|| notes.remove(&e.id)).flatten(),
            location,
            location_purged,
        });
    }
    let location_retention_days = settings::get_settings(env.pool)
        .await?
        .retention_days
        .try_into()
        .unwrap_or_default();
    Ok(DayDetailDto {
        location_retention_days,
        stop_deviation,
        person_id,
        name,
        date,
        validated: validation::is_validated(&mut *conn, &relevant_sites(&data.raw, sites), date)
            .await?,
        events,
        corrections,
        effective: data
            .effective
            .iter()
            .map(|e| EffectiveEventDto {
                key: e.key,
                kind: e.event.kind,
                at: ms(e.event.at),
                corrected: e.corrected,
                // Only a time that differs from the recorded one has something to strike through.
                original_at: data
                    .history
                    .original_at
                    .get(&e.key)
                    .copied()
                    .filter(|recorded| *recorded != e.event.at)
                    .map(ms),
            })
            .collect(),
    })
}

/// The detail of a day. Someone who reaches only this day (`Reach::Day`) gets no day after today
/// (the same answer as out of reach), and no note or place of an event at a site outside their
/// own; corrections and their reasons stay, they are needed to check a correction.
pub async fn day_detail(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    date: NaiveDate,
    now: DateTime<Utc>,
) -> Result<DayDetailDto> {
    let tz = settings::get_settings(env.pool).await?.timezone;
    let mut conn = env.pool.acquire().await?;
    let scope = &staff::current_groups(&mut conn, scope).await?;
    let data = load_day(&mut conn, person_id, tz, date).await?;
    let today = local_date(tz, now);
    let reach = check_day(&mut conn, env, scope, person_id, date, today, &data).await?;
    let visible = match reach {
        Reach::Person(_) => None,
        Reach::Day(_) if date > today => return Err(HoursError::Forbidden),
        Reach::Day(_) => Some(scope.site_ids.as_slice()),
    };
    detail(
        &mut conn,
        env,
        person_id,
        reach.sites(),
        date,
        data,
        visible,
    )
    .await
}

// --- corrections ---

pub async fn correct(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    date: NaiveDate,
    change: CorrectionChangeDto,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<DayDetailDto> {
    let reason = validate_reason(reason)?;
    let tz = settings::get_settings(env.pool).await?.timezone;
    if date > local_date(tz, now) {
        return Err(HoursError::Invalid("date"));
    }
    let mut tx = env.pool.begin().await?;
    // A manager's steering groups change under the admin-change lock: take it, and read them
    // again, so a manager who lost a group cannot correct on the strength of the old scope.
    if scope.kind == ScopeKind::Manager && !scope.steering_group_ids.is_empty() {
        role::lock_admin_changes(&mut tx).await?;
    }
    let scope = &staff::current_groups(&mut tx, scope).await?;
    // One writer per person: corrections and clocking see each other's result.
    time_event::lock_person(&mut tx, person_id).await?;
    let data = load_day(&mut tx, person_id, tz, date).await?;
    let today = local_date(tz, now);
    let reach = check_day(&mut tx, env, scope, person_id, date, today, &data).await?;
    let sites = reach.sites();
    // Separation of duties: managers do not correct their own hours; HR and admins may.
    if person_id == scope.person_id && !scope.can_view_all_sites() {
        return Err(HoursError::Forbidden);
    }
    // The same per-site locks as `validate_period` (in site order, so writers cannot deadlock):
    // the check below and the insert see a validation that is committing at the same moment.
    let relevant = relevant_sites(&data.raw, sites);
    for site_id in &relevant {
        validation::lock_site(&mut tx, *site_id).await?;
    }
    if validation::is_validated(&mut *tx, &relevant, date).await? {
        return Err(HoursError::PeriodValidated);
    }
    let effective = |event_id: Uuid| {
        data.effective
            .iter()
            .find(|e| e.key == event_id)
            .copied()
            .ok_or(HoursError::Invalid("event"))
    };
    let target_of = |event_id: Uuid| {
        if data.raw.iter().any(|e| e.id == event_id) {
            Target::Event(event_id)
        } else {
            Target::Addition(event_id)
        }
    };
    let (target, kind, corrected_ts, voids_event, field) = match change {
        CorrectionChangeDto::Replace { event_id, new_time } => {
            let e = effective(event_id)?;
            // A replacement in the minute the event already has (as far as the client can see
            // it) changes nothing: refuse it, with a reason of its own.
            if same_minute(new_time, e.event.at) {
                return Err(HoursError::SameTime);
            }
            (
                target_of(event_id),
                e.event.kind,
                correction_time(tz, date, new_time, now)?,
                false,
                "corrected_ts",
            )
        }
        CorrectionChangeDto::Add { kind, time } => (
            Target::None,
            kind,
            correction_time(tz, date, time, now)?,
            false,
            "event",
        ),
        CorrectionChangeDto::Void { event_id } => {
            let e = effective(event_id)?;
            (
                target_of(event_id),
                e.event.kind,
                e.event.at,
                true,
                "voids_event",
            )
        }
    };
    let row = correction::append(
        &mut *tx,
        env.keys,
        &NewCorrection {
            person_id,
            target,
            kind,
            corrected_ts,
            voids_event,
            reason,
            created_by: scope.person_id,
        },
    )
    .await?;
    if matches!(reach, Reach::Day(_)) {
        // The right to check this day came from where it was worked or from its steering group,
        // and a correction can change the first event of the day: the day must still be in reach
        // with the correction applied, else nothing is written.
        let after = load_day(&mut tx, person_id, tz, date).await?;
        check_day(&mut tx, env, scope, person_id, date, today, &after).await?;
    }
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "correction.created",
        "correction",
        Some(row.id),
        &[field],
    )
    .await?;
    tx.commit().await?;
    let mut conn = env.pool.acquire().await?;
    let data = load_day(&mut conn, person_id, tz, date).await?;
    let visible = matches!(reach, Reach::Day(_)).then_some(scope.site_ids.as_slice());
    detail(&mut conn, env, person_id, sites, date, data, visible).await
}

// --- period validation ---

async fn period_context(
    env: &StaffEnv<'_>,
    conn: &mut PgConnection,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<()> {
    check_period(from, to, MAX_PERIOD_DAYS)?;
    site::get_site_for_share(conn, env.keys, site_id)
        .await?
        .ok_or(HoursError::NotFound)?;
    validation::lock_site(conn, site_id).await?;
    Ok(())
}

pub async fn validate_period(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
    now: DateTime<Utc>,
) -> Result<()> {
    check_site(scope, site_id)?;
    let tz = settings::get_settings(env.pool).await?.timezone;
    // Only finished days: today's clock taps and corrections must stay possible.
    if to >= local_date(tz, now) {
        return Err(HoursError::Invalid("range"));
    }
    let mut tx = env.pool.begin().await?;
    period_context(env, &mut tx, site_id, from, to).await?;
    let v = validation::validate(&mut tx, site_id, from, to, scope.person_id)
        .await?
        .ok_or(HoursError::Conflict("overlap"))?;
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "period.validated",
        "period_validation",
        Some(v.id),
        &["period"],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

impl From<BatchSummary> for ExportedBatchDto {
    fn from(b: BatchSummary) -> Self {
        Self {
            period_from: b.period_from,
            period_to: b.period_to,
            created_at_ms: ms(b.created_at),
        }
    }
}

/// Reopens the active validations that overlap the period, one audit row each. Call
/// [`period_context`] first in the same transaction. None reopened is `NotFound`.
async fn reopen_validations(
    conn: &mut PgConnection,
    scope: &StaffScope,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<u32> {
    let ids = validation::reopen(&mut *conn, site_id, from, to, scope.person_id).await?;
    if ids.is_empty() {
        return Err(HoursError::NotFound);
    }
    for id in &ids {
        audit::record(
            &mut *conn,
            Some(scope.person_id),
            "period.reopened",
            "period_validation",
            Some(*id),
            &["reopened_at"],
        )
        .await?;
    }
    Ok(u32::try_from(ids.len()).unwrap_or(u32::MAX))
}

/// The exports that rely on the validations a reopen of `[from, to]` reopens. A validation is
/// reopened as a whole, so each one is checked over its own span, not over the range that was
/// asked for. Oldest first. Call [`period_context`] first in the same transaction.
async fn exports_of_reopened(
    conn: &mut PgConnection,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<BatchSummary>> {
    let validations = validation::active_between(&mut *conn, &[site_id], from, to).await?;
    if validations.is_empty() {
        return Err(HoursError::NotFound);
    }
    let mut found: Vec<BatchSummary> = Vec::new();
    for v in validations {
        for batch in
            export_batch::overlapping(&mut *conn, site_id, v.period_start, v.period_end).await?
        {
            if !found.iter().any(|f| f.id == batch.id) {
                found.push(batch);
            }
        }
    }
    found.sort_by_key(|b| (b.created_at, b.id));
    Ok(found)
}

/// HR and admins only. Returns how many validations were reopened; none is `NotFound`. A period
/// that was exported (an export that is not superseded) is refused with `Exported`: only
/// [`reopen_exported_period`] reopens it.
pub async fn reopen_period(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<u32> {
    require_org_wide(scope)?;
    let mut tx = env.pool.begin().await?;
    period_context(env, &mut tx, site_id, from, to).await?;
    let exported = exports_of_reopened(&mut tx, site_id, from, to).await?;
    if !exported.is_empty() {
        return Err(HoursError::Exported {
            batches: exported.into_iter().map(Into::into).collect(),
        });
    }
    let n = reopen_validations(&mut tx, scope, site_id, from, to).await?;
    tx.commit().await?;
    Ok(n)
}

/// Admins only: reopens a period that was exported, with a reason. In one transaction the
/// validations are reopened and every export that relied on them is marked superseded (the reason is
/// stored encrypted; audit rows hold ids and field names only). The site lock of
/// [`period_context`] is the one an export takes before it records its batch, so an export and
/// this reopen are one after the other: the export is either in the list or sees the reopened
/// period. Returns how many validations were reopened; `Conflict` when no export is affected
/// (use [`reopen_period`]).
pub async fn reopen_exported_period(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
    reason: &str,
) -> Result<u32> {
    require_admin(scope)?;
    let reason = validate_reason(reason)?;
    let mut tx = env.pool.begin().await?;
    period_context(env, &mut tx, site_id, from, to).await?;
    let exported = exports_of_reopened(&mut tx, site_id, from, to).await?;
    if exported.is_empty() {
        // Not a plain reopen in disguise: nothing was exported, so there is nothing to supersede
        // and the reason would go unused. `Conflict` is the 409 the client already handles.
        return Err(HoursError::Conflict("not exported"));
    }
    let n = reopen_validations(&mut tx, scope, site_id, from, to).await?;
    for batch in &exported {
        let marked =
            export_batch::supersede(&mut *tx, env.keys, batch.id, scope.person_id, &reason).await?;
        if marked.is_some() {
            audit::record(
                &mut *tx,
                Some(scope.person_id),
                "export_batch.superseded",
                "export_batch",
                Some(batch.id),
                &["superseded_at", "reason"],
            )
            .await?;
        }
    }
    tx.commit().await?;
    Ok(n)
}

// --- contract data ---

/// The transaction of a change to a person's contract data (type, minutes or payroll number):
/// under the admin-change lock, with the person scope of the staff screens checked on freshly
/// read roles, so HR does not change the contract of an admin, an HR member or themselves. The
/// caller checks the role (HR or admin) first.
async fn contract_change(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    schedule_only: bool,
) -> Result<Transaction<'static, Postgres>> {
    let mut tx = env.pool.begin().await?;
    role::lock_admin_changes(&mut tx).await?;
    let right = if schedule_only {
        staff::Right::Schedule
    } else {
        staff::Right::Identity
    };
    staff::roles_for_change(env, scope, &mut tx, person_id, right).await?;
    Ok(tx)
}

/// HR and admins, and a manager on the people of their steering groups (see [`contract_change`]).
/// Monday first, each day
/// at most 1440 minutes. `break_per_weekday` is the personal break of each day (at most 600
/// minutes, 0 is no break); `None` follows the break of the school.
pub async fn set_contract(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    minutes_per_weekday: Schedule,
    break_per_weekday: Breaks,
) -> Result<()> {
    if minutes_per_weekday
        .iter()
        .any(|m| *m > MAX_CONTRACT_MINUTES)
    {
        return Err(HoursError::Invalid("minutes"));
    }
    if break_per_weekday
        .iter()
        .flatten()
        .any(|m| *m > MAX_BREAK_MINUTES)
    {
        return Err(HoursError::Invalid("break_minutes"));
    }
    let mut tx = contract_change(env, scope, person_id, true).await?;
    contract::set_schedule(&mut tx, person_id, &minutes_per_weekday).await?;
    contract::set_breaks(&mut tx, person_id, &break_per_weekday).await?;
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "person.contract_changed",
        "person",
        Some(person_id),
        &["work_schedule", "break_minutes"],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// HR and admins, on people they may manage (see [`contract_change`]). A taken number is a
/// conflict.
pub async fn set_payroll_number(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    payroll_number: Option<&str>,
) -> Result<()> {
    require_org_wide(scope)?;
    let number = payroll_number
        .map(|n| validate_code(n, PAYROLL_NUMBER_MAX_CHARS, "payroll_number"))
        .transpose()?;
    let mut tx = contract_change(env, scope, person_id, false).await?;
    // A taken number aborts the statement; the transaction is dropped (rolled back) then.
    if !person::set_payroll_number(&mut *tx, env.keys, env.blind, person_id, number.as_deref())
        .await?
    {
        return Err(HoursError::Conflict("payroll_number"));
    }
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "person.payroll_number_changed",
        "person",
        Some(person_id),
        &["payroll_number"],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn set_site_cost_centre(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Uuid,
    cost_centre: Option<&str>,
) -> Result<()> {
    require_admin(scope)?;
    let value = cost_centre
        .map(|c| validate_code(c, COST_CENTRE_MAX_CHARS, "cost_centre"))
        .transpose()?;
    let mut tx = env.pool.begin().await?;
    site::set_cost_centre(&mut *tx, site_id, value.as_deref()).await?;
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "site.cost_centre_changed",
        "site",
        Some(site_id),
        &["cost_centre"],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn person_contract(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
) -> Result<ContractDto> {
    // Admin and HR read everyone; a manager only the people of their groups.
    if scope.can_view_all_sites() {
        person::get_person(env.pool, env.keys, person_id)
            .await?
            .ok_or(HoursError::NotFound)?;
    } else {
        staff::check_person_schedule(env, scope, person_id).await?;
    }
    let minutes_per_weekday = contract::schedules(env.pool, &[person_id])
        .await?
        .get(&person_id)
        .copied()
        .unwrap_or_default();
    let break_per_weekday = contract::breaks(env.pool, &[person_id])
        .await?
        .remove(&person_id)
        .unwrap_or_default();
    // Only admin and HR see the payroll number and the type: a manager who reaches the person
    // through a steering group gets the schedule and breaks.
    let (payroll_number, contract_type_id) = if scope.can_view_all_sites() {
        (
            person::payroll_numbers(env.pool, env.keys, &[person_id])
                .await?
                .remove(&person_id),
            person::contract_type_ids(env.pool, &[person_id])
                .await?
                .remove(&person_id),
        )
    } else {
        (None, None)
    };
    Ok(ContractDto {
        minutes_per_weekday,
        break_per_weekday,
        payroll_number,
        contract_type_id,
    })
}

// --- contract types (lastenboek 6.7) ---

impl From<ContractType> for ContractTypeDto {
    fn from(t: ContractType) -> Self {
        Self {
            id: t.id,
            code: t.code,
            label: t.label,
            clocks: t.clocks,
            accrues_overtime: t.accrues_overtime,
            active: t.active,
        }
    }
}

/// Every contract type by label, deactivated ones included. Any staff member: managers show the
/// labels too.
pub async fn list_contract_types(env: &StaffEnv<'_>) -> Result<Vec<ContractTypeDto>> {
    Ok(contract_type::list(env.pool, false)
        .await?
        .into_iter()
        .map(ContractTypeDto::from)
        .collect())
}

/// Admins only. The code is unique without regard to case (`Conflict` when taken).
pub async fn create_contract_type(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    code: &str,
    label: &str,
    clocks: bool,
    accrues_overtime: bool,
) -> Result<ContractTypeDto> {
    require_admin(scope)?;
    let code = validate_contract_type_code(code)?;
    let label = validate_contract_type_label(label)?;
    let mut tx = env.pool.begin().await?;
    // A taken code aborts the statement; the transaction is dropped (rolled back) then.
    let made =
        stored(contract_type::create(&mut *tx, &code, &label, clocks, accrues_overtime).await)?;
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "contract_type.created",
        "contract_type",
        Some(made.id),
        &["code", "label", "clocks", "accrues_overtime"],
    )
    .await?;
    tx.commit().await?;
    Ok(made.into())
}

/// Admins only. Replaces the code, the label and the flags; only the fields that really change reach the
/// audit log, and an identical request writes nothing.
pub async fn update_contract_type(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    id: Uuid,
    code: &str,
    label: &str,
    clocks: bool,
    accrues_overtime: bool,
) -> Result<ContractTypeDto> {
    require_admin(scope)?;
    let code = validate_contract_type_code(code)?;
    let label = validate_contract_type_label(label)?;
    let mut tx = env.pool.begin().await?;
    let current = contract_type::get(&mut *tx, id)
        .await?
        .ok_or(HoursError::NotFound)?;
    let mut changed = Vec::new();
    if current.code != code {
        changed.push("code");
    }
    if current.label != label {
        changed.push("label");
    }
    if current.clocks != clocks {
        changed.push("clocks");
    }
    if current.accrues_overtime != accrues_overtime {
        changed.push("accrues_overtime");
    }
    if changed.is_empty() {
        return Ok(current.into());
    }
    let updated =
        stored(contract_type::update(&mut *tx, id, &code, &label, clocks, accrues_overtime).await)?;
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "contract_type.updated",
        "contract_type",
        Some(id),
        &changed,
    )
    .await?;
    tx.commit().await?;
    Ok(updated.into())
}

/// Admins only. People keep a deactivated type; it only cannot be chosen any more.
pub async fn set_contract_type_active(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    id: Uuid,
    active: bool,
) -> Result<ContractTypeDto> {
    require_admin(scope)?;
    let mut tx = env.pool.begin().await?;
    if !contract_type::set_active(&mut *tx, id, active).await? {
        return Err(HoursError::NotFound);
    }
    let action = if active {
        "contract_type.activated"
    } else {
        "contract_type.deactivated"
    };
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        action,
        "contract_type",
        Some(id),
        &["active"],
    )
    .await?;
    let saved = contract_type::get(&mut *tx, id)
        .await?
        .ok_or(HoursError::NotFound)?;
    tx.commit().await?;
    Ok(saved.into())
}

/// HR and admins only, with the person scope of the staff screens: HR does not change the type
/// of an admin or HR member. Only an active type can be assigned; `None` clears it, also when
/// the current type is deactivated. Everything is checked again inside the transaction, under
/// the admin-change lock (see [`contract_change`]); the type is read with a share lock, so it
/// cannot be deactivated before the assignment commits.
pub async fn set_person_contract_type(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    contract_type_id: Option<Uuid>,
) -> Result<()> {
    require_org_wide(scope)?;
    let mut tx = contract_change(env, scope, person_id, false).await?;
    if let Some(id) = contract_type_id {
        let active = contract_type::get_for_share(&mut tx, id)
            .await?
            .ok_or(HoursError::NotFound)?
            .active;
        if !active {
            return Err(HoursError::Conflict("contract_type"));
        }
    }
    if !person::set_contract_type_id(&mut *tx, person_id, contract_type_id).await? {
        return Err(HoursError::NotFound);
    }
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "person.contract_type_set",
        "person",
        Some(person_id),
        &["contract_type_id"],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn period_status(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<ValidationDto>> {
    check_site(scope, site_id)?;
    check_period(from, to, MAX_PERIOD_DAYS)?;
    let mut out = Vec::new();
    for v in validation::active_between(env.pool, &[site_id], from, to).await? {
        let validated_by_name = person::get_person(env.pool, env.keys, v.validated_by)
            .await?
            .map(|p| p.display_name)
            .unwrap_or_default();
        out.push(ValidationDto {
            from: v.period_start,
            to: v.period_end,
            validated_by_name,
            validated_at: ms(v.validated_at),
        });
    }
    Ok(out)
}

// --- own hours ("Mijn uren") ---

fn monday_of(date: NaiveDate) -> NaiveDate {
    date.checked_sub_days(chrono::Days::new(u64::from(
        date.weekday().num_days_from_monday(),
    )))
    .unwrap_or(date)
}

/// `HH:MM` on the wall clock of the organisation time zone.
fn clock_text(at: Option<DateTime<Utc>>, tz: Tz) -> Option<String> {
    at.map(|at| at.with_timezone(&tz).format("%H:%M").to_string())
}

/// What an employee sees of a day: no zone details beyond "buiten de school", which is only for
/// a registration strictly outside the zone.
fn my_day(day: &DayFacts, tz: Tz) -> MyDayDto {
    MyDayDto {
        date: day.date,
        start: clock_text(day.summary.first_start, tz),
        stop: clock_text(day.summary.last_stop, tz),
        break_minutes: day.summary.break_minutes,
        worked_minutes: day.summary.net_minutes,
        contract_minutes: day.contract_minutes,
        day_off: day.day_off.clone(),
        deviation_minutes: day.deviation_minutes,
        corrected: day.flags.corrected,
        missing_stop: day.flags.missing_stop,
        out_of_zone: day.outside,
    }
}

/// Every week (Monday to Sunday) with a day in `[from, to]`, oldest first, with the totals of
/// the days it holds.
fn my_weeks(from: NaiveDate, to: NaiveDate, days: &[MyDayDto]) -> Vec<MyWeekDto> {
    let mut out = Vec::new();
    let mut monday = monday_of(from);
    while monday <= to {
        let next = monday.checked_add_days(chrono::Days::new(7));
        let in_week = |day: &MyDayDto| monday <= day.date && next.is_none_or(|end| day.date < end);
        let (worked, contract) = days
            .iter()
            .filter(|day| in_week(day))
            .fold((0u32, 0u32), |(w, c), day| {
                (w + day.worked_minutes, c + day.contract_minutes)
            });
        let deviation = total_deviation(
            days.iter()
                .filter(|day| in_week(day))
                .map(|day| day.deviation_minutes),
        );
        out.push(MyWeekDto {
            monday,
            worked_minutes: worked,
            contract_minutes: contract,
            deviation_minutes: deviation,
        });
        match next {
            Some(next) => monday = next,
            None => break,
        }
    }
    out
}

/// The own hours of `person_id` over `[from, to]`, for "Mijn uren". Computed like the Uren
/// overview of that one person and reduced to what an employee sees: effective start and stop
/// on the wall clock of the organisation time zone, totals and three marks. No coordinates, no
/// correction reasons or authors, and nothing of anyone else; no name is decrypted for it. The
/// screen asks for whole weeks up to next Sunday, so the asked period may count at most 62 days,
/// its end is cut at today (organisation time zone), which the answer names, and only a start
/// after today is refused.
pub async fn my_hours(
    env: &StaffEnv<'_>,
    person_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
    now: DateTime<Utc>,
) -> Result<MyHoursDto> {
    check_period(from, to, MAX_RANGE_DAYS)?;
    let tz = settings::get_settings(env.pool).await?.timezone;
    let today = local_date(tz, now);
    if from > today {
        return Err(HoursError::Invalid("range"));
    }
    let to = to.min(today);
    let days: Vec<MyDayDto> = day_facts(env, tz, &[person_id], from, to, now, &DayFilters::all())
        .await?
        .into_iter()
        .next()
        .map(|p| p.days.iter().map(|d| my_day(d, tz)).collect())
        .unwrap_or_default();
    let weeks = my_weeks(from, to, &days);
    Ok(MyHoursDto {
        from,
        to,
        today,
        days,
        weeks,
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use domain::EventKind;
    use store::repo::site::{SiteInput, ZonePolicy};

    use crate::api::follow_up::{FollowUpRowDto, MAX_PERIODS_BACK};
    use crate::server::follow_up::follow_up;
    use domain::FollowUpPeriod;

    use super::*;

    const BRU: Tz = chrono_tz::Europe::Brussels;
    const REASON: &str = "vergat uit te klokken";

    struct Keys(DataKeys, BlindIndexKey);

    fn keys() -> Keys {
        Keys(
            DataKeys::parse(&generate_key_line(1)).unwrap(),
            BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        )
    }

    fn env<'a>(pool: &'a PgPool, k: &'a Keys) -> StaffEnv<'a> {
        StaffEnv {
            pool,
            keys: &k.0,
            blind: &k.1,
            app_origin: "https://tijd.example.org",
        }
    }

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, day).unwrap()
    }

    /// 2 March 2026 is a Monday; Brussels is on CET (UTC+1).
    fn at(day: u32, h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, day, h, m, 0).unwrap()
    }

    fn now() -> DateTime<Utc> {
        at(10, 12, 0)
    }

    fn row(kind: EventKind, t: DateTime<Utc>, zone: ZoneStatus) -> EventRow {
        EventRow {
            id: Uuid::new_v4(),
            person_id: Uuid::nil(),
            kind,
            server_ts: t,
            site_id: None,
            zone_status: zone,
        }
    }

    const RULE: BreakRule = BreakRule {
        minutes: 30,
        applies_after_minutes: 360,
    };

    fn hms(h: u32, m: u32) -> chrono::NaiveTime {
        chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    // --- pure logic ---

    #[sqlx::test(migrations = "../../migrations")]
    async fn days_flag_a_missing_start_and_a_missing_stop_by_the_signal_settings(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        // Today (10 March) Eva started at 07:00 local time and did not stop yet.
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(10, 6, 0),
            ZoneStatus::InZone,
        )
        .await;
        // now() is 13:00 local time: six hours open, and past the start signal time of 10:00.
        let out = hours(&e, &s.admin, d(9), d(10), None, None, now())
            .await
            .unwrap();
        let days = &out.people[0].days;
        assert_eq!(days.len(), 2);
        // Yesterday: a contract day without a start.
        assert!(days[0].flags.missing_start && !days[0].flags.missing_stop);
        // Today: started, open for six hours: no signal yet.
        assert!(!days[1].flags.missing_start && !days[1].flags.missing_stop);
        // At 19:00 local time the open start counts as not stopped.
        let out = hours(&e, &s.admin, d(10), d(10), None, None, at(10, 18, 0))
            .await
            .unwrap();
        assert!(out.people[0].days[0].flags.missing_stop);
        // A school may set its own times: school A stops after 10 hours, school B starts after
        // 13:30. Bob has no events today.
        set_contract(&e, &s.hr, s.emp_b, [456; 7], [None; 7])
            .await
            .unwrap();
        site::set_signals(
            &pool,
            s.site_a,
            SignalOverrides {
                missing_stop_after_minutes: Some(600),
                ..SignalOverrides::default()
            },
        )
        .await
        .unwrap();
        site::set_signals(
            &pool,
            s.site_b,
            SignalOverrides {
                missing_start_after: Some(hms(13, 30)),
                ..SignalOverrides::default()
            },
        )
        .await
        .unwrap();
        let out = hours(&e, &s.admin, d(10), d(10), None, None, now())
            .await
            .unwrap();
        let flags = |out: &HoursDto, id: Uuid| {
            out.people.iter().find(|p| p.person_id == id).unwrap().days[0].flags
        };
        assert!(!flags(&out, s.emp_a).missing_stop, "six hours open");
        assert!(!flags(&out, s.emp_b).missing_start, "13:00 is before 13:30");
        let out = hours(&e, &s.admin, d(10), d(10), None, None, at(10, 16, 30))
            .await
            .unwrap();
        assert!(
            flags(&out, s.emp_a).missing_stop,
            "ten and a half hours open"
        );
        assert!(flags(&out, s.emp_b).missing_start);
        // With the start signal off, a contract day without a start gets no flag.
        settings::update_signals(
            &pool,
            &SignalSettings {
                missing_start_after: None,
                missing_stop_after_minutes: 720,
                difference_margin_minutes: 0,
            },
        )
        .await
        .unwrap();
        site::set_signals(&pool, s.site_b, SignalOverrides::default())
            .await
            .unwrap();
        let out = hours(&e, &s.admin, d(9), d(10), None, None, now())
            .await
            .unwrap();
        assert!(!flags(&out, s.emp_b).missing_start);
        let eva = &out
            .people
            .iter()
            .find(|p| p.person_id == s.emp_a)
            .unwrap()
            .days;
        assert!(!eva[0].flags.missing_start && !eva[1].flags.missing_start);
    }

    /// Eva works Monday 2 March 08:01-16:06 local at site A: 485 minutes less the 30 minute
    /// break is 455 worked against a contract of 456, one minute short.
    async fn eva_one_minute_short(pool: &PgPool, k: &Keys, s: &Seed) {
        clock(
            pool,
            k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(2, 7, 1),
            ZoneStatus::InZone,
        )
        .await;
        clock(
            pool,
            k,
            s.emp_a,
            s.site_a,
            EventKind::Stop,
            at(2, 15, 6),
            ZoneStatus::InZone,
        )
        .await;
    }

    async fn set_org_margin(pool: &PgPool, margin: u32) {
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

    async fn set_site_margin(pool: &PgPool, site_id: Uuid, margin: Option<u32>) {
        site::set_signals(
            pool,
            site_id,
            SignalOverrides {
                difference_margin_minutes: margin,
                ..SignalOverrides::default()
            },
        )
        .await
        .unwrap();
    }

    /// (worked, difference of the day, difference of the person) of Eva on 2 March, staff view.
    async fn staff_view(e: &StaffEnv<'_>, s: &Seed) -> (u32, i32, i32) {
        let out = hours(e, &s.admin, d(2), d(2), None, None, now())
            .await
            .unwrap();
        let p = &out.people[0];
        (
            p.days[0].worked_minutes,
            p.days[0].deviation_minutes,
            p.deviation_minutes,
        )
    }

    // --- days off ---

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_off_zeroes_the_contract_and_keeps_the_worked_minutes_exact(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        eva_monday(&pool, &k, &s).await;
        let monday = |out: &HoursDto| out.people[0].days[0].clone();
        let out = hours(&e, &s.admin, d(2), d(2), None, None, now())
            .await
            .unwrap();
        let day = monday(&out);
        assert_eq!(
            (
                day.worked_minutes,
                day.contract_minutes,
                day.deviation_minutes
            ),
            (480, 456, 24)
        );
        assert_eq!(day.day_off, None);

        // A day off of the other school does not apply.
        days_off::create(&e, &s.admin, Some(s.site_b), d(2), d(2), "Studiedag")
            .await
            .unwrap();
        let out = hours(&e, &s.admin, d(2), d(2), None, None, now())
            .await
            .unwrap();
        assert_eq!(monday(&out).contract_minutes, 456);

        // One of her school: nothing is expected, the 480 minutes she worked count in full.
        days_off::create(&e, &s.admin, Some(s.site_a), d(2), d(2), "Studiedag")
            .await
            .unwrap();
        let out = hours(&e, &s.admin, d(2), d(2), None, None, now())
            .await
            .unwrap();
        let day = monday(&out);
        assert_eq!(
            (
                day.worked_minutes,
                day.contract_minutes,
                day.deviation_minutes
            ),
            (480, 0, 480)
        );
        assert_eq!(day.day_off.as_deref(), Some("Studiedag"));
        let eva = &out.people[0];
        assert_eq!(
            (
                eva.worked_minutes,
                eva.contract_minutes,
                eva.deviation_minutes
            ),
            (480, 0, 480)
        );

        // Her own overview says so too.
        let mine = my_hours(&e, s.emp_a, d(2), d(10), now()).await.unwrap();
        let day = own_day(&mine, d(2));
        assert_eq!(day.day_off.as_deref(), Some("Studiedag"));
        assert_eq!((day.contract_minutes, day.deviation_minutes), (0, 480));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_off_without_work_has_no_difference_and_no_missing_start(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        // Monday 9 and today (Tuesday 10 March, 13:00 local) are contract days without a start.
        let out = hours(&e, &s.admin, d(9), d(10), None, None, now())
            .await
            .unwrap();
        let days = &out.people[0].days;
        assert_eq!(days.len(), 2);
        assert!(days.iter().all(|day| day.flags.missing_start));
        assert_eq!(out.people[0].deviation_minutes, -912);

        days_off::create(&e, &s.admin, Some(s.site_a), d(9), d(9), "Studiedag")
            .await
            .unwrap();
        let out = hours(&e, &s.admin, d(9), d(10), None, None, now())
            .await
            .unwrap();
        let days = &out.people[0].days;
        assert_eq!(days.iter().map(|day| day.date).collect::<Vec<_>>(), [d(10)]);
        assert_eq!(out.people[0].deviation_minutes, -456);

        // The whole organisation is off today too: nothing left to list or to flag.
        days_off::create(&e, &s.admin, None, d(10), d(10), "Feestdag")
            .await
            .unwrap();
        let out = hours(&e, &s.admin, d(9), d(10), None, None, now())
            .await
            .unwrap();
        assert!(out.people.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn with_two_schools_the_first_event_decides_and_otherwise_both_must_be_off(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let tom = mk_person(&pool, &k, "Tom Tweeschool", Role::Employee, Some(s.site_a)).await;
        role::assign(&pool, tom, Role::Employee, Some(s.site_b), None)
            .await
            .unwrap();
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00'")
            .execute(&pool)
            .await
            .unwrap();
        set_contract(&e, &s.hr, tom, [456; 7], [None; 7])
            .await
            .unwrap();
        // School A is closed on 9 and 10 March, school B is open.
        days_off::create(&e, &s.admin, Some(s.site_a), d(9), d(10), "Studiedag")
            .await
            .unwrap();
        let tom_days = |out: &HoursDto| {
            out.people
                .iter()
                .find(|p| p.person_id == tom)
                .map(|p| p.days.clone())
                .unwrap_or_default()
        };
        // Nothing recorded: school B is open, so he still gets the signals.
        let out = hours(&e, &s.admin, d(9), d(10), None, None, now())
            .await
            .unwrap();
        let days = tom_days(&out);
        assert_eq!(days.len(), 2);
        assert!(
            days.iter()
                .all(|day| day.flags.missing_start && day.day_off.is_none())
        );

        // Started at school B on the 9th: B decides, the day counts. Started at school A on the
        // 10th: A decides, a day off.
        clock(
            &pool,
            &k,
            tom,
            s.site_b,
            EventKind::Start,
            at(9, 7, 0),
            ZoneStatus::InZone,
        )
        .await;
        clock(
            &pool,
            &k,
            tom,
            s.site_b,
            EventKind::Stop,
            at(9, 15, 30),
            ZoneStatus::InZone,
        )
        .await;
        clock(
            &pool,
            &k,
            tom,
            s.site_a,
            EventKind::Start,
            at(10, 7, 0),
            ZoneStatus::InZone,
        )
        .await;
        let out = hours(&e, &s.admin, d(9), d(10), None, None, now())
            .await
            .unwrap();
        let days = tom_days(&out);
        assert_eq!(
            (days[0].contract_minutes, days[0].day_off.clone()),
            (456, None)
        );
        assert_eq!(days[1].contract_minutes, 0);
        assert_eq!(days[1].day_off.as_deref(), Some("Studiedag"));

        // Thursday 5 and Friday 6 March are contract days of his; off at one school only, the
        // other is open, and only when both are off there is nothing left to list.
        let past = |from, to| hours(&e, &s.admin, from, to, None, None, now());
        assert_eq!(tom_days(&past(d(5), d(6)).await.unwrap()).len(), 2);
        days_off::create(&e, &s.admin, Some(s.site_a), d(5), d(6), "Studiedag")
            .await
            .unwrap();
        assert_eq!(tom_days(&past(d(5), d(6)).await.unwrap()).len(), 2);
        days_off::create(&e, &s.admin, Some(s.site_b), d(5), d(6), "Studiedag")
            .await
            .unwrap();
        assert!(tom_days(&past(d(5), d(6)).await.unwrap()).is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_off_gives_no_early_stop_in_the_day_detail(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        eva_one_minute_short(&pool, &k, &s).await;
        let det = day_detail(&e, &s.mgr_a, s.emp_a, d(2), now())
            .await
            .unwrap();
        assert_eq!(det.stop_deviation, Some(StopDeviation::Early(1)));
        days_off::create(&e, &s.admin, Some(s.site_a), d(2), d(2), "Studiedag")
            .await
            .unwrap();
        let det = day_detail(&e, &s.mgr_a, s.emp_a, d(2), now())
            .await
            .unwrap();
        assert_eq!(det.stop_deviation, None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admins_manage_days_off_and_every_change_is_audited(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        for scope in [&s.mgr_a, &s.hr] {
            assert_eq!(
                days_off::create(&e, scope, None, d(2), d(2), "Studiedag")
                    .await
                    .unwrap_err(),
                HoursError::Forbidden
            );
            assert_eq!(
                days_off::list(&e, scope, now()).await.unwrap_err(),
                HoursError::Forbidden
            );
        }
        // Invalid input: a short label, a backwards range, a span over a year, an unknown site.
        for (site, from, to, label, what) in [
            (None, d(2), d(2), "x", "label"),
            (None, d(3), d(2), "Studiedag", "range"),
            (
                None,
                d(2),
                NaiveDate::from_ymd_opt(2027, 3, 3).unwrap(),
                "Studiedag",
                "range",
            ),
            (Some(Uuid::new_v4()), d(2), d(2), "Studiedag", "site"),
        ] {
            assert_eq!(
                days_off::create(&e, &s.admin, site, from, to, label)
                    .await
                    .unwrap_err(),
                HoursError::Invalid(what)
            );
        }
        assert_eq!(audit_count(&pool).await, 0);

        let made = days_off::create(&e, &s.admin, Some(s.site_a), d(2), d(3), "  Studiedag ")
            .await
            .unwrap();
        assert_eq!(made.label, "Studiedag");
        assert_eq!(audit_count(&pool).await, 1);
        let listed = days_off::list(&e, &s.admin, now()).await.unwrap();
        assert_eq!(listed, std::slice::from_ref(&made));

        assert_eq!(
            days_off::delete(&e, &s.mgr_a, made.id).await,
            Err(HoursError::Forbidden)
        );
        days_off::delete(&e, &s.admin, made.id).await.unwrap();
        assert_eq!(
            days_off::delete(&e, &s.admin, made.id).await,
            Err(HoursError::NotFound)
        );
        assert!(
            days_off::list(&e, &s.admin, now())
                .await
                .unwrap()
                .is_empty()
        );

        // Ids and field names only: no label, no date.
        let audit = audit_dump(&pool).await;
        assert!(audit.contains("day_off.created") && audit.contains("day_off.deleted"));
        assert!(!audit.contains("Studiedag") && !audit.contains("2026"));
        assert_eq!(audit_count(&pool).await, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_day_detail_names_an_early_stop_outside_the_margin_with_the_reason(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        eva_one_minute_short(&pool, &k, &s).await;
        let stop: Uuid =
            sqlx::query_scalar("SELECT id FROM time_event WHERE person_id = $1 AND kind = 'stop'")
                .bind(s.emp_a)
                .fetch_one(&pool)
                .await
                .unwrap();
        clock_note::add(&pool, &k.0, stop, s.emp_a, "dokter")
            .await
            .unwrap();
        // No margin: one minute short counts.
        let det = day_detail(&e, &s.mgr_a, s.emp_a, d(2), now())
            .await
            .unwrap();
        assert_eq!(det.stop_deviation, Some(StopDeviation::Early(1)));
        let reason = det.events.iter().find(|ev| ev.id == stop).unwrap();
        assert_eq!(reason.note.as_deref(), Some("dokter"));
        // Within the margin of the school: no signal.
        set_org_margin(&pool, 1).await;
        let det = day_detail(&e, &s.mgr_a, s.emp_a, d(2), now())
            .await
            .unwrap();
        assert_eq!(det.stop_deviation, None);
        // A manager of another school cannot open the day at all.
        assert!(
            day_detail(&e, &s.mgr_b, s.emp_a, d(2), now())
                .await
                .is_err()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_margin_zeroes_a_small_difference_and_leaves_worked_minutes_exact(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        eva_one_minute_short(&pool, &k, &s).await;
        // No margin (the default): one minute short.
        assert_eq!(staff_view(&e, &s).await, (455, -1, -1));
        // A margin of 5 (and exactly 1) counts the day as on time; the worked minutes stay exact.
        set_org_margin(&pool, 5).await;
        assert_eq!(staff_view(&e, &s).await, (455, 0, 0));
        set_org_margin(&pool, 1).await;
        assert_eq!(staff_view(&e, &s).await, (455, 0, 0));
        // "Mijn uren" follows: the day, the week and the exact worked minutes.
        let mine = my_hours(&e, s.emp_a, d(2), d(2), now()).await.unwrap();
        let day = own_day(&mine, d(2));
        assert_eq!((day.worked_minutes, day.deviation_minutes), (455, 0));
        assert_eq!(mine.weeks[0].deviation_minutes, 0);
        set_org_margin(&pool, 0).await;
        let mine = my_hours(&e, s.emp_a, d(2), d(2), now()).await.unwrap();
        assert_eq!(own_day(&mine, d(2)).deviation_minutes, -1);
        assert_eq!(mine.weeks[0].deviation_minutes, -1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_school_margin_beats_the_organisation_and_a_difference_over_it_counts_in_full(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        eva_one_minute_short(&pool, &k, &s).await;
        // The organisation allows 5, the school of the day's registrations none.
        set_org_margin(&pool, 5).await;
        set_site_margin(&pool, s.site_a, Some(0)).await;
        assert_eq!(staff_view(&e, &s).await, (455, -1, -1));
        // The organisation has none, the school allows 5.
        set_org_margin(&pool, 0).await;
        set_site_margin(&pool, s.site_a, Some(5)).await;
        assert_eq!(staff_view(&e, &s).await, (455, 0, 0));
        // Another school's override does not apply to a day registered at school A.
        set_site_margin(&pool, s.site_a, None).await;
        set_site_margin(&pool, s.site_b, Some(5)).await;
        assert_eq!(staff_view(&e, &s).await, (455, -1, -1));
        // Next day: 08:00-15:55 is 445 worked, 11 short: over a margin of 10, so the full 11.
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(3, 7, 0),
            ZoneStatus::InZone,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Stop,
            at(3, 14, 55),
            ZoneStatus::InZone,
        )
        .await;
        set_site_margin(&pool, s.site_a, Some(10)).await;
        let out = hours(&e, &s.admin, d(2), d(3), None, None, now())
            .await
            .unwrap();
        let p = &out.people[0];
        assert_eq!(
            p.days
                .iter()
                .map(|d| (d.worked_minutes, d.deviation_minutes))
                .collect::<Vec<_>>(),
            [(455, 0), (445, -11)]
        );
        assert_eq!(p.deviation_minutes, -11);
    }

    #[test]
    fn reason_is_trimmed_and_bounded() {
        assert_eq!(validate_reason("  abc ").unwrap(), "abc");
        assert!(validate_reason("ab").is_err());
        assert!(validate_reason("  a  ").is_err());
        assert!(validate_reason(&"x".repeat(500)).is_ok());
        assert!(validate_reason(&"x".repeat(501)).is_err());
        assert!(validate_reason(&"é".repeat(500)).is_ok());
        assert!(validate_reason("uitstap met de klas 👩\u{200D}🏫").is_ok());
        assert!(validate_reason("abc\u{202E}def").is_err());
        assert!(validate_reason("\u{3164}\u{3164}\u{3164}").is_err());
    }

    #[test]
    fn codes_are_trimmed_bounded_and_without_control_characters() {
        assert_eq!(validate_code(" AB1 ", 20, "x").unwrap(), "AB1");
        assert!(validate_code("  ", 20, "x").is_err());
        assert!(validate_code(&"1".repeat(21), 20, "x").is_err());
        assert!(validate_code(&"1".repeat(20), 20, "x").is_ok());
        assert!(validate_code("a\nb", 20, "x").is_err());
    }

    #[test]
    fn contract_type_codes_and_labels_are_trimmed_short_and_plain() {
        assert_eq!(
            validate_contract_type_code(" Contractueel-26 ").unwrap(),
            "Contractueel-26"
        );
        assert_eq!(
            validate_contract_type_code(&"a".repeat(20)).unwrap().len(),
            20
        );
        for bad in ["", "  ", "-1", "_x", "met spatie", "bevé", "a.b", "a\nb"] {
            assert_eq!(
                validate_contract_type_code(bad).unwrap_err(),
                HoursError::Invalid("code"),
                "{bad:?}"
            );
        }
        // The first character is a letter or digit; the rest may also be `_` or `-`.
        assert_eq!(validate_contract_type_code("A-1").unwrap(), "A-1");
        assert_eq!(validate_contract_type_code("7").unwrap(), "7");
        assert!(validate_contract_type_code(&"1".repeat(21)).is_err());
        assert_eq!(
            validate_contract_type_label(" Contractueel ").unwrap(),
            "Contractueel"
        );
        assert_eq!(
            validate_contract_type_label("").unwrap_err(),
            HoursError::Invalid("label")
        );
        // One line: a line break is refused like a tab.
        for bad in ["a\tb", "a\nb", "a\r\nb", "a\nb\nc"] {
            assert_eq!(
                validate_contract_type_label(bad).unwrap_err(),
                HoursError::Invalid("label"),
                "{bad:?}"
            );
        }
        assert_eq!(validate_contract_type_label("café").unwrap(), "café");
        assert_eq!(
            validate_contract_type_label("Flexi-job 👩\u{200D}🏫").unwrap(),
            "Flexi-job 👩\u{200D}🏫"
        );
        // Bidi controls, zero-width and format characters are refused, like in free text.
        for bad in [
            "abc\u{202E}def",
            "abc\u{200B}",
            "a\u{FEFF}",
            "abc\u{061C}def",
            "abc\u{00AD}def",
            "abc\u{3164}",
            "\u{0301}abc",
            "abc\u{2065}",
        ] {
            assert_eq!(
                validate_contract_type_label(bad).unwrap_err(),
                HoursError::Invalid("label"),
                "{bad:?}"
            );
        }
        assert!(validate_contract_type_label(&"x".repeat(61)).is_err());
        assert!(validate_contract_type_label(&"x".repeat(60)).is_ok());
    }

    #[test]
    fn period_length_is_bounded() {
        assert!(check_period(d(1), d(1), 62).is_ok());
        assert!(check_period(d(2), d(1), 62).is_err());
        let from = d(1);
        assert!(check_period(from, from + chrono::Duration::days(61), 62).is_ok());
        assert!(check_period(from, from + chrono::Duration::days(62), 62).is_err());
    }

    #[test]
    fn day_bounds_are_dst_safe() {
        let (s, e) = day_bounds(BRU, NaiveDate::from_ymd_opt(2026, 3, 29).unwrap()).unwrap();
        assert_eq!((e - s).num_hours(), 23);
        let (s, e) = day_bounds(BRU, NaiveDate::from_ymd_opt(2026, 10, 25).unwrap()).unwrap();
        assert_eq!((e - s).num_hours(), 25);
        let (s, _) = day_bounds(BRU, d(2)).unwrap();
        assert_eq!(s, at(1, 23, 0));
    }

    #[test]
    fn correction_time_must_be_on_the_day_and_not_in_the_future() {
        let ok = |t: DateTime<Utc>| correction_time(BRU, d(2), t.timestamp_millis(), now());
        assert!(ok(at(2, 7, 0)).is_ok());
        // 23:30 UTC on 1 March is 00:30 on 2 March locally.
        assert!(ok(at(1, 23, 30)).is_ok());
        assert!(ok(at(1, 22, 59)).is_err());
        assert!(ok(at(2, 23, 0)).is_err());
        assert!(
            correction_time(BRU, d(10), at(10, 13, 0).timestamp_millis(), now()).is_err(),
            "future"
        );
        assert!(correction_time(BRU, d(2), i64::MAX, now()).is_err());
    }

    #[test]
    fn a_replacement_in_the_minute_of_an_event_is_the_same_time() {
        // The raw event carries seconds; the form sends the minute it shows.
        let recorded = at(2, 7, 0) + chrono::Duration::milliseconds(34_567);
        let sent = |t: DateTime<Utc>| t.timestamp_millis();
        assert!(same_minute(sent(at(2, 7, 0)), recorded));
        assert!(same_minute(sent(recorded), recorded));
        // Up to the last millisecond of the minute, not one millisecond further.
        assert!(same_minute(sent(at(2, 7, 0)) + 59_999, recorded));
        assert!(!same_minute(sent(at(2, 7, 1)), recorded));
        assert!(!same_minute(sent(at(2, 6, 59)) + 59_999, recorded));
    }

    #[test]
    fn compute_day_applies_corrections_and_flags() {
        let start = row(EventKind::Start, at(2, 7, 0), ZoneStatus::OutOfZone);
        let events = vec![start.clone()];
        // No contract time, the default settings, judged at 12:00 local time.
        let settings = SignalSettings::default();
        let overrides = HashMap::new();
        let no_sites: [Uuid; 0] = [];
        let no_off = DaysOff::default();
        let no_contract = SignalDay {
            date: d(2),
            person_sites: &no_sites,
            overrides: &overrides,
            organisation: &settings,
            contract_minutes: 0,
            days_off: &no_off,
            local_time: hms(12, 0),
        };
        let plain = compute_day(&events, &[], &RULE, no_contract, now(), true);
        assert!(plain.flags.out_of_zone && plain.flags.missing_stop && !plain.flags.corrected);
        assert!(plain.outside, "recorded outside the zone");

        let add = CorrectionRow {
            id: Uuid::new_v4(),
            person_id: Uuid::nil(),
            target: Target::None,
            kind: EventKind::Stop,
            corrected_ts: at(2, 15, 30),
            voids_event: false,
            created_by: Uuid::nil(),
            created_at: at(3, 9, 0),
        };
        let fixed = compute_day(
            &events,
            std::slice::from_ref(&add),
            &RULE,
            no_contract,
            now(),
            true,
        );
        assert_eq!(fixed.summary.net_minutes, 480);
        assert!(fixed.flags.corrected && !fixed.flags.missing_stop && fixed.flags.out_of_zone);

        // A corrected start no longer counts for the zone flags.
        let replace = CorrectionRow {
            target: Target::Event(start.id),
            kind: EventKind::Start,
            corrected_ts: at(2, 7, 5),
            ..add
        };
        let moved = compute_day(&events, &[replace], &RULE, no_contract, now(), true);
        assert!(!moved.flags.out_of_zone && moved.flags.corrected);
        assert!(!moved.outside);

        // Too inaccurate to tell: out of zone for the staff overview, not "outside the school".
        let unsure = compute_day(
            &[row(EventKind::Start, at(2, 7, 0), ZoneStatus::Uncertain)],
            &[],
            &RULE,
            no_contract,
            now(),
            true,
        );
        assert!(unsure.flags.out_of_zone && !unsure.outside);

        // Today's open start counts as not stopped only once the configured time (720 minutes)
        // has passed: half an hour after the start it does not, twelve hours later it does.
        let today = |h: u32, m: u32| {
            compute_day(
                &[row(EventKind::Start, at(10, h, m), ZoneStatus::NoLocation)],
                &[],
                &RULE,
                SignalDay {
                    date: d(10),
                    local_time: hms(13, 0),
                    ..no_contract
                },
                now(),
                false,
            )
        };
        let none = today(11, 30);
        assert!(none.flags.no_location && !none.flags.missing_stop);
        assert!(today(0, 0).flags.missing_stop);
    }

    // --- database ---

    struct Seed {
        site_a: Uuid,
        site_b: Uuid,
        admin: StaffScope,
        hr: StaffScope,
        mgr_a: StaffScope,
        mgr_b: StaffScope,
        emp_a: Uuid,
        emp_b: Uuid,
    }

    fn site_input(name: &str) -> SiteInput {
        SiteInput {
            name: name.to_string(),
            address: None,
            lat: Some(51.0),
            lng: Some(4.0),
            radius_m: 120.0,
            break_minutes: 30,
            break_after_minutes: 360,
            zone_policy: ZonePolicy::Flag,
            active: true,
        }
    }

    async fn mk_person(
        pool: &PgPool,
        k: &Keys,
        name: &str,
        role: Role,
        site: Option<Uuid>,
    ) -> Uuid {
        let id = person::create_person(pool, &k.0, &k.1, name, None)
            .await
            .unwrap()
            .id;
        role::assign(pool, id, role, site, None).await.unwrap();
        id
    }

    async fn scope(pool: &PgPool, id: Uuid) -> StaffScope {
        role::scope_from_roles(id, &role::roles_of(pool, id).await.unwrap()).unwrap()
    }

    async fn seed(pool: &PgPool, k: &Keys) -> Seed {
        let site_a = site::create_site(pool, &k.0, &site_input("School A"))
            .await
            .unwrap()
            .id;
        let site_b = site::create_site(pool, &k.0, &site_input("School B"))
            .await
            .unwrap()
            .id;
        let admin = mk_person(pool, k, "Ada Admin", Role::Admin, None).await;
        let hr = mk_person(pool, k, "Hanna Hr", Role::Hr, None).await;
        let mgr_a = mk_person(pool, k, "Mia Manager", Role::Manager, Some(site_a)).await;
        let mgr_b = mk_person(pool, k, "Max Manager", Role::Manager, Some(site_b)).await;
        let emp_a = mk_person(pool, k, "Eva Employee", Role::Employee, Some(site_a)).await;
        let emp_b = mk_person(pool, k, "Bob Employee", Role::Employee, Some(site_b)).await;
        // The tests work on fixed dates in the past: the people were created long before those.
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00'")
            .execute(pool)
            .await
            .unwrap();
        Seed {
            site_a,
            site_b,
            admin: scope(pool, admin).await,
            hr: scope(pool, hr).await,
            mgr_a: scope(pool, mgr_a).await,
            mgr_b: scope(pool, mgr_b).await,
            emp_a,
            emp_b,
        }
    }

    async fn clock(
        pool: &PgPool,
        k: &Keys,
        person_id: Uuid,
        site_id: Uuid,
        kind: EventKind,
        t: DateTime<Utc>,
        zone: ZoneStatus,
    ) -> Uuid {
        time_event::append(
            pool,
            &k.0,
            time_event::NewEvent {
                person_id,
                kind,
                server_ts: t,
                client_ts: None,
                site_id: Some(site_id),
                location: None,
                zone_status: zone,
                source: "personal",
            },
        )
        .await
        .unwrap()
        .id
    }

    /// Eva works Monday 2 March 08:00-16:30 local at site A.
    async fn eva_monday(pool: &PgPool, k: &Keys, s: &Seed) -> (Uuid, Uuid) {
        let start = clock(
            pool,
            k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(2, 7, 0),
            ZoneStatus::InZone,
        )
        .await;
        let stop = clock(
            pool,
            k,
            s.emp_a,
            s.site_a,
            EventKind::Stop,
            at(2, 15, 30),
            ZoneStatus::OutOfZone,
        )
        .await;
        (start, stop)
    }

    async fn audit_dump(pool: &PgPool) -> String {
        let rows: Vec<(String, String, Vec<String>)> =
            sqlx::query_as("SELECT action, entity, changed_fields FROM audit_log ORDER BY at, id")
                .fetch_all(pool)
                .await
                .unwrap();
        format!("{rows:?}")
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_personal_break_replaces_the_site_break_of_that_weekday(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        eva_monday(&pool, &k, &s).await;
        let week = [456, 456, 228, 456, 456, 0, 0];
        // Monday 7:00 to 15:30 is 510 gross minutes; the site takes 30, a personal break 15.
        async fn monday(e: &StaffEnv<'_>, s: &Seed, week: Schedule, own: Breaks) -> (u32, u32) {
            set_contract(e, &s.hr, s.emp_a, week, own).await.unwrap();
            let days = day_facts(e, BRU, &[s.emp_a], d(2), d(3), now(), &DayFilters::all())
                .await
                .unwrap();
            let day = days[0].days.iter().find(|day| day.date == d(2)).unwrap();
            (day.summary.break_minutes, day.summary.net_minutes)
        }
        let facts = |own: Breaks| monday(&e, &s, week, own);
        assert_eq!(facts([None; 7]).await, (30, 480));
        assert_eq!(
            facts([Some(15), None, None, None, None, None, None]).await,
            (15, 495)
        );
        assert_eq!(
            facts([Some(0), None, None, None, None, None, None]).await,
            (0, 510)
        );
        // Another weekday's break does not touch Monday.
        assert_eq!(
            facts([None, Some(45), None, None, None, None, None]).await,
            (30, 480)
        );
        let saved = person_contract(&e, &s.hr, s.emp_a).await.unwrap();
        assert_eq!(saved.break_per_weekday[1], Some(45));
        assert_eq!(saved.break_per_weekday[0], None);
        assert_eq!(saved.minutes_per_weekday, week);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_personal_break_is_validated_and_audited_without_values(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let week = [456; 7];
        let long = [Some(601), None, None, None, None, None, None];
        assert_eq!(
            set_contract(&e, &s.hr, s.emp_a, week, long)
                .await
                .unwrap_err(),
            HoursError::Invalid("break_minutes")
        );
        let forbidden = set_contract(&e, &s.mgr_a, s.emp_a, week, [Some(15); 7]).await;
        assert_eq!(forbidden.unwrap_err(), HoursError::Forbidden);
        set_contract(&e, &s.hr, s.emp_a, week, [Some(600); 7])
            .await
            .unwrap();
        // The whole row: the action, the entity and exactly the field names. Every other column
        // is an id or the time; nothing else is stored, so no value can be in the row.
        let rows: Vec<(String, String, Vec<String>, String)> = sqlx::query_as(
            "SELECT action, entity, changed_fields, \
             (to_jsonb(a) - ARRAY['id', 'actor_id', 'entity_id', 'at', 'action', 'entity', \
              'changed_fields'])::text \
             FROM audit_log a WHERE action = 'person.contract_changed'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![(
                "person.contract_changed".to_string(),
                "person".to_string(),
                vec!["work_schedule".to_string(), "break_minutes".to_string()],
                "{}".to_string(),
            )]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_personal_break_changes_the_early_or_late_stop_of_the_day_panel(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        eva_one_minute_short(&pool, &k, &s).await;
        // 485 gross minutes: 455 net with the school's 30 minutes, 485 without a break.
        let det = day_detail(&e, &s.mgr_a, s.emp_a, d(2), now())
            .await
            .unwrap();
        assert_eq!(det.stop_deviation, Some(StopDeviation::Early(1)));
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [Some(0); 7])
            .await
            .unwrap();
        let det = day_detail(&e, &s.mgr_a, s.emp_a, d(2), now())
            .await
            .unwrap();
        assert_eq!(det.stop_deviation, Some(StopDeviation::Late(29)));
    }

    async fn audit_count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM audit_log")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn employees_have_no_staff_scope(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let roles = role::roles_of(&pool, s.emp_a).await.unwrap();
        assert!(role::scope_from_roles(s.emp_a, &roles).is_none());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn overview_computes_worked_contract_deviation_and_flags(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        eva_monday(&pool, &k, &s).await;
        set_contract(
            &e,
            &s.hr,
            s.emp_a,
            [456, 456, 228, 456, 456, 0, 0],
            [None; 7],
        )
        .await
        .unwrap();
        let out = hours(&e, &s.admin, d(2), d(3), None, None, now())
            .await
            .unwrap();
        assert_eq!(out.people.len(), 1);
        let p = &out.people[0];
        assert_eq!(p.person_id, s.emp_a);
        assert_eq!(p.name, "Eva Employee");
        assert!(p.has_contract);
        // Monday worked, Tuesday contracted but not worked.
        assert_eq!(p.days.len(), 2);
        let mon = &p.days[0];
        assert_eq!(mon.date, d(2));
        assert_eq!(mon.start, Some(at(2, 7, 0).timestamp_millis()));
        assert_eq!(mon.stop, Some(at(2, 15, 30).timestamp_millis()));
        assert_eq!((mon.break_minutes, mon.worked_minutes), (30, 480));
        assert_eq!((mon.contract_minutes, mon.deviation_minutes), (456, 24));
        assert!(mon.flags.out_of_zone && !mon.flags.corrected && !mon.flags.validated);
        let tue = &p.days[1];
        assert_eq!((tue.worked_minutes, tue.deviation_minutes), (0, -456));
        assert_eq!(tue.start, None);
        assert_eq!(
            (p.worked_minutes, p.contract_minutes, p.deviation_minutes),
            (480, 912, -432)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_started_at_another_site_names_it_and_is_marked(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        eva_monday(&pool, &k, &s).await;
        // Tuesday: Eva (employee at A) starts at site B.
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_b,
            EventKind::Start,
            at(3, 7, 0),
            ZoneStatus::InZone,
        )
        .await;
        let out = hours(&e, &s.admin, d(2), d(3), None, None, now())
            .await
            .unwrap();
        let days = &out.people[0].days;
        assert_eq!(days[0].site_name.as_deref(), Some("School A"));
        assert!(!days[0].other_site);
        assert_eq!(days[1].site_name.as_deref(), Some("School B"));
        assert!(days[1].other_site);
        assert_eq!(days[1].default_site_name.as_deref(), Some("School A"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_day_detail_names_the_site_of_each_event_and_marks_a_foreign_one(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        eva_monday(&pool, &k, &s).await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_b,
            EventKind::Start,
            at(3, 7, 0),
            ZoneStatus::InZone,
        )
        .await;
        let own = day_detail(&e, &s.admin, s.emp_a, d(2), now())
            .await
            .unwrap();
        assert_eq!(own.events[0].site_name.as_deref(), Some("School A"));
        assert!(!own.events[0].other_site);
        let foreign = day_detail(&e, &s.admin, s.emp_a, d(3), now())
            .await
            .unwrap();
        assert_eq!(foreign.events[0].site_name.as_deref(), Some("School B"));
        assert!(foreign.events[0].other_site);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn overview_range_is_limited_to_62_days(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let from = d(1);
        let ok = hours(
            &e,
            &s.admin,
            from,
            from + chrono::Duration::days(61),
            None,
            None,
            now(),
        )
        .await;
        assert!(ok.is_ok());
        let long = hours(
            &e,
            &s.admin,
            from,
            from + chrono::Duration::days(62),
            None,
            None,
            now(),
        )
        .await;
        assert_eq!(long.unwrap_err(), HoursError::Invalid("range"));
        assert!(
            hours(&e, &s.admin, d(3), d(2), None, None, now())
                .await
                .is_err()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn overview_scope_matrix(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        eva_monday(&pool, &k, &s).await;
        clock(
            &pool,
            &k,
            s.emp_b,
            s.site_b,
            EventKind::Start,
            at(2, 7, 0),
            ZoneStatus::InZone,
        )
        .await;
        let names = |h: HoursDto| {
            h.people
                .into_iter()
                .map(|p| p.person_id)
                .collect::<Vec<_>>()
        };
        // Admin and HR: everyone.
        for who in [&s.admin, &s.hr] {
            let all = names(hours(&e, who, d(2), d(2), None, None, now()).await.unwrap());
            assert_eq!(all.len(), 2, "{:?}", who.kind);
            let one = hours(&e, who, d(2), d(2), Some(s.site_b), None, now())
                .await
                .unwrap();
            assert_eq!(names(one), vec![s.emp_b]);
            let one = hours(&e, who, d(2), d(2), None, Some(s.emp_a), now())
                .await
                .unwrap();
            assert_eq!(names(one), vec![s.emp_a]);
        }
        // Manager: own site only.
        let own = hours(&e, &s.mgr_a, d(2), d(2), None, None, now())
            .await
            .unwrap();
        assert_eq!(names(own), vec![s.emp_a]);
        let own = hours(&e, &s.mgr_a, d(2), d(2), Some(s.site_a), None, now())
            .await
            .unwrap();
        assert_eq!(names(own), vec![s.emp_a]);
        let own = hours(&e, &s.mgr_a, d(2), d(2), None, Some(s.emp_a), now())
            .await
            .unwrap();
        assert_eq!(names(own), vec![s.emp_a]);
        for r in [
            hours(&e, &s.mgr_a, d(2), d(2), Some(s.site_b), None, now()).await,
            hours(&e, &s.mgr_a, d(2), d(2), None, Some(s.emp_b), now()).await,
        ] {
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        }
        // A person of another site is not reachable through an own site filter either.
        let r = hours(
            &e,
            &s.admin,
            d(2),
            d(2),
            Some(s.site_a),
            Some(s.emp_b),
            now(),
        )
        .await;
        assert!(r.unwrap().people.is_empty());
        let r = hours(&e, &s.admin, d(2), d(2), None, Some(Uuid::new_v4()), now()).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn day_detail_scope_matrix_and_content(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (start, stop) = eva_monday(&pool, &k, &s).await;
        store::repo::clock_note::add(&pool, &k.0, stop, s.emp_a, "uitstap met de klas")
            .await
            .unwrap();
        correct(
            &e,
            &s.mgr_a,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Replace {
                event_id: start,
                new_time: at(2, 7, 10).timestamp_millis(),
            },
            REASON,
            now(),
        )
        .await
        .unwrap();
        for who in [&s.admin, &s.hr, &s.mgr_a] {
            let det = day_detail(&e, who, s.emp_a, d(2), now()).await.unwrap();
            assert_eq!(det.name, "Eva Employee");
            assert_eq!(det.events.len(), 2);
            assert_eq!(det.events[1].zone_status, ZoneStatus::OutOfZone);
            assert_eq!(det.events[1].note.as_deref(), Some("uitstap met de klas"));
            assert_eq!(det.events[0].note, None);
            assert_eq!(det.corrections.len(), 1);
            let c = &det.corrections[0];
            assert_eq!(c.reason, REASON);
            assert_eq!(c.created_by_name, "Mia Manager");
            assert_eq!(c.change, CorrectionKindDto::Replace);
            assert_eq!(c.target_id, Some(start));
            assert_eq!(det.effective[0].at, at(2, 7, 10).timestamp_millis());
            assert!(det.effective[0].corrected && !det.effective[1].corrected);
            assert!(!det.validated);
        }
        for who in [&s.mgr_b] {
            let r = day_detail(&e, who, s.emp_a, d(2), now()).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        }
        let r = day_detail(&e, &s.admin, Uuid::new_v4(), d(2), now()).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
        let r = day_detail(&e, &s.mgr_a, Uuid::new_v4(), d(2), now()).await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn day_detail_shows_what_each_replacement_replaced(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (start, stop) = eva_monday(&pool, &k, &s).await;
        let ms_of = |t: DateTime<Utc>| t.timestamp_millis();
        let replace = |event_id, t: DateTime<Utc>| CorrectionChangeDto::Replace {
            event_id,
            new_time: t.timestamp_millis(),
        };
        // The start is moved twice: the second line shows the time of the first.
        for (who, t) in [(&s.mgr_a, at(2, 7, 12)), (&s.hr, at(2, 7, 5))] {
            correct(&e, who, s.emp_a, d(2), replace(start, t), REASON, now())
                .await
                .unwrap();
        }
        // A second stop is added, then moved once.
        let det = correct(
            &e,
            &s.mgr_a,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Add {
                kind: EventKind::Stop,
                time: at(2, 16, 0).timestamp_millis(),
            },
            REASON,
            now(),
        )
        .await
        .unwrap();
        let added = det.corrections.last().unwrap().id;
        correct(
            &e,
            &s.hr,
            s.emp_a,
            d(2),
            replace(added, at(2, 16, 30)),
            REASON,
            now(),
        )
        .await
        .unwrap();
        // The recorded stop is voided.
        correct(
            &e,
            &s.admin,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Void { event_id: stop },
            REASON,
            now(),
        )
        .await
        .unwrap();

        let det = day_detail(&e, &s.admin, s.emp_a, d(2), now())
            .await
            .unwrap();
        let lines: Vec<(&CorrectionKindDto, Option<i64>, i64)> = det
            .corrections
            .iter()
            .map(|c| (&c.change, c.previous_at, c.at))
            .collect();
        assert_eq!(
            lines,
            vec![
                (
                    &CorrectionKindDto::Replace,
                    Some(ms_of(at(2, 7, 0))),
                    ms_of(at(2, 7, 12))
                ),
                (
                    &CorrectionKindDto::Replace,
                    Some(ms_of(at(2, 7, 12))),
                    ms_of(at(2, 7, 5))
                ),
                (&CorrectionKindDto::Add, None, ms_of(at(2, 16, 0))),
                (
                    &CorrectionKindDto::Replace,
                    Some(ms_of(at(2, 16, 0))),
                    ms_of(at(2, 16, 30))
                ),
                (&CorrectionKindDto::Void, None, ms_of(at(2, 15, 30))),
            ]
        );
        // The moved start shows what it was recorded as, an addition has no original, and
        // the voided stop is gone.
        let effective: Vec<(Uuid, i64, bool, Option<i64>)> = det
            .effective
            .iter()
            .map(|x| (x.key, x.at, x.corrected, x.original_at))
            .collect();
        assert_eq!(
            effective,
            vec![
                (start, ms_of(at(2, 7, 5)), true, Some(ms_of(at(2, 7, 0)))),
                (added, ms_of(at(2, 16, 30)), true, None),
            ]
        );
        // Back to the recorded time: nothing is left to strike through, the history still tells it.
        correct(
            &e,
            &s.mgr_a,
            s.emp_a,
            d(2),
            replace(start, at(2, 7, 0)),
            REASON,
            now(),
        )
        .await
        .unwrap();
        let det = day_detail(&e, &s.admin, s.emp_a, d(2), now())
            .await
            .unwrap();
        let last = det.corrections.last().unwrap();
        assert_eq!(
            (&last.change, last.previous_at, last.at),
            (
                &CorrectionKindDto::Replace,
                Some(ms_of(at(2, 7, 5))),
                ms_of(at(2, 7, 0))
            )
        );
        let first = &det.effective[0];
        assert_eq!(
            (first.key, first.at, first.corrected, first.original_at),
            (start, ms_of(at(2, 7, 0)), true, None)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn correct_replace_add_and_void_change_the_hours(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let start = clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(2, 7, 0),
            ZoneStatus::InZone,
        )
        .await;
        let dup = clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(2, 7, 5),
            ZoneStatus::InZone,
        )
        .await;
        let day = |h: HoursDto| h.people[0].days[0].clone();

        // Missing stop is added.
        let det = correct(
            &e,
            &s.mgr_a,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Add {
                kind: EventKind::Stop,
                time: at(2, 15, 0).timestamp_millis(),
            },
            REASON,
            now(),
        )
        .await
        .unwrap();
        let added = det
            .effective
            .iter()
            .find(|x| x.kind == EventKind::Stop)
            .unwrap()
            .key;
        let d1 = day(hours(&e, &s.mgr_a, d(2), d(2), None, None, now())
            .await
            .unwrap());
        assert_eq!(d1.worked_minutes, 480 - 30);
        assert!(d1.flags.corrected && !d1.flags.missing_stop);
        // The duplicate start is voided; the hours stay.
        let det = correct(
            &e,
            &s.mgr_a,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Void { event_id: dup },
            REASON,
            now(),
        )
        .await
        .unwrap();
        assert_eq!(det.effective.len(), 2);
        assert_eq!(
            det.corrections.last().unwrap().change,
            CorrectionKindDto::Void
        );
        // The added stop is moved, then voided again.
        correct(
            &e,
            &s.hr,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Replace {
                event_id: added,
                new_time: at(2, 16, 0).timestamp_millis(),
            },
            REASON,
            now(),
        )
        .await
        .unwrap();
        let d2 = day(hours(&e, &s.admin, d(2), d(2), None, None, now())
            .await
            .unwrap());
        assert_eq!(d2.worked_minutes, 540 - 30);
        let det = correct(
            &e,
            &s.admin,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Void { event_id: added },
            REASON,
            now(),
        )
        .await
        .unwrap();
        assert_eq!(det.effective.len(), 1);
        assert_eq!(det.effective[0].key, start);
        // The raw events are untouched.
        assert_eq!(det.events.len(), 2);
        let raw: i64 = sqlx::query_scalar("SELECT count(*) FROM time_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(raw, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn correct_validates_input(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (start, _) = eva_monday(&pool, &k, &s).await;
        let before = audit_count(&pool).await;
        let go = |change, reason: &'static str, date, now| {
            let (e, s) = (&e, &s);
            async move { correct(e, &s.mgr_a, s.emp_a, date, change, reason, now).await }
        };
        let replace = |t: DateTime<Utc>| CorrectionChangeDto::Replace {
            event_id: start,
            new_time: t.timestamp_millis(),
        };
        assert_eq!(
            go(replace(at(2, 7, 5)), "ab", d(2), now())
                .await
                .unwrap_err(),
            HoursError::Invalid("reason")
        );
        assert_eq!(
            go(replace(at(2, 7, 5)), REASON, d(2), now())
                .await
                .map(drop),
            Ok(())
        );
        // Not on the day, in the future (another minute than the event has), unknown event,
        // future day.
        assert_eq!(
            go(replace(at(3, 7, 5)), REASON, d(2), now())
                .await
                .unwrap_err(),
            HoursError::Invalid("time")
        );
        assert_eq!(
            go(replace(at(2, 8, 0)), REASON, d(2), at(2, 6, 0))
                .await
                .unwrap_err(),
            HoursError::Invalid("time")
        );
        let unknown = CorrectionChangeDto::Void {
            event_id: Uuid::new_v4(),
        };
        assert_eq!(
            go(unknown, REASON, d(2), now()).await.unwrap_err(),
            HoursError::Invalid("event")
        );
        assert_eq!(
            go(replace(at(2, 7, 5)), REASON, d(11), now())
                .await
                .unwrap_err(),
            HoursError::Invalid("date")
        );
        // Only the one valid correction was written, with one audit row.
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM correction")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(audit_count(&pool).await, before + 1);
        // A voided event cannot be corrected again.
        let void = CorrectionChangeDto::Void { event_id: start };
        go(void.clone(), REASON, d(2), now()).await.unwrap();
        assert_eq!(
            go(void, REASON, d(2), now()).await.unwrap_err(),
            HoursError::Invalid("event")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn correct_refuses_a_replacement_in_the_minute_the_event_already_has(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // A raw event carries seconds: 08:00:34.567 reads as 08:00, and the replace form opens
        // with 08:00 filled in.
        let recorded = at(2, 7, 0) + chrono::Duration::milliseconds(34_567);
        let start = clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            recorded,
            ZoneStatus::InZone,
        )
        .await;
        let before = audit_count(&pool).await;
        let replace = |event_id, t: DateTime<Utc>| CorrectionChangeDto::Replace {
            event_id,
            new_time: t.timestamp_millis(),
        };
        // What the client gets to know of a refusal.
        async fn refusal(
            e: &StaffEnv<'_>,
            scope: &StaffScope,
            person_id: Uuid,
            change: CorrectionChangeDto,
        ) -> ServerFnError {
            correct(e, scope, person_id, d(2), change, REASON, now())
                .await
                .map_err(ServerFnError::from)
                .unwrap_err()
        }
        fn same_time(error: &ServerFnError) -> bool {
            matches!(error, ServerFnError::ServerError { code: 400, message, .. } if message == "same-time")
        }
        // The minute the event was recorded with, up to its last millisecond.
        assert!(same_time(
            &refusal(&e, &s.mgr_a, s.emp_a, replace(start, at(2, 7, 0))).await
        ));
        let last = at(2, 7, 0) + chrono::Duration::milliseconds(59_999);
        assert!(same_time(
            &refusal(&e, &s.mgr_a, s.emp_a, replace(start, last)).await
        ));
        // The next minute is another time.
        correct(
            &e,
            &s.mgr_a,
            s.emp_a,
            d(2),
            replace(start, at(2, 7, 1)),
            REASON,
            now(),
        )
        .await
        .unwrap();
        // The time an earlier replacement set.
        assert!(same_time(
            &refusal(&e, &s.hr, s.emp_a, replace(start, at(2, 7, 1))).await
        ));
        // The time an addition was added with.
        let det = correct(
            &e,
            &s.hr,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Add {
                kind: EventKind::Stop,
                time: at(2, 16, 0).timestamp_millis(),
            },
            REASON,
            now(),
        )
        .await
        .unwrap();
        let added = det.corrections.last().unwrap().id;
        assert!(same_time(
            &refusal(&e, &s.admin, s.emp_a, replace(added, at(2, 16, 0))).await
        ));
        // Only the two real changes were written, each with its audit row.
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM correction")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 2);
        assert_eq!(audit_count(&pool).await, before + 2);
        // A different time still goes through.
        correct(
            &e,
            &s.admin,
            s.emp_a,
            d(2),
            replace(added, at(2, 16, 5)),
            REASON,
            now(),
        )
        .await
        .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn correct_scope_matrix(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (start, _) = eva_monday(&pool, &k, &s).await;
        let change = CorrectionChangeDto::Replace {
            event_id: start,
            new_time: at(2, 7, 5).timestamp_millis(),
        };
        let r = correct(&e, &s.mgr_b, s.emp_a, d(2), change.clone(), REASON, now()).await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM correction")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
        // Each scope moves the start once: a second replacement to the same time changes nothing
        // and is refused.
        for (who, t) in [
            (&s.mgr_a, at(2, 7, 5)),
            (&s.hr, at(2, 7, 10)),
            (&s.admin, at(2, 7, 15)),
        ] {
            let change = CorrectionChangeDto::Replace {
                event_id: start,
                new_time: t.timestamp_millis(),
            };
            correct(&e, who, s.emp_a, d(2), change, REASON, now())
                .await
                .unwrap();
        }
        let r = correct(&e, &s.admin, Uuid::new_v4(), d(2), change, REASON, now()).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn correction_is_refused_on_a_validated_period_until_reopened(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (start, _) = eva_monday(&pool, &k, &s).await;
        validate_period(&e, &s.mgr_a, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let change = CorrectionChangeDto::Replace {
            event_id: start,
            new_time: at(2, 7, 5).timestamp_millis(),
        };
        let r = correct(&e, &s.admin, s.emp_a, d(2), change.clone(), REASON, now()).await;
        assert_eq!(r.unwrap_err(), HoursError::PeriodValidated);
        // The overview and the detail say so.
        let h = hours(&e, &s.hr, d(2), d(2), None, None, now())
            .await
            .unwrap();
        assert!(h.people[0].days[0].flags.validated);
        assert!(
            day_detail(&e, &s.hr, s.emp_a, d(2), now())
                .await
                .unwrap()
                .validated
        );
        // Another day of the same person, outside the period, can be corrected.
        let other = CorrectionChangeDto::Add {
            kind: EventKind::Start,
            time: at(9, 7, 0).timestamp_millis(),
        };
        correct(&e, &s.admin, s.emp_a, d(9), other, REASON, now())
            .await
            .unwrap();
        // Reopening frees the day.
        assert_eq!(
            reopen_period(&e, &s.hr, s.site_a, d(3), d(3))
                .await
                .unwrap(),
            1
        );
        correct(&e, &s.admin, s.emp_a, d(2), change, REASON, now())
            .await
            .unwrap();
        assert!(
            !day_detail(&e, &s.hr, s.emp_a, d(2), now())
                .await
                .unwrap()
                .validated
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn validation_scope_overlap_and_audit(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Managers only validate their own site.
        let r = validate_period(&e, &s.mgr_a, s.site_b, d(1), d(7), now()).await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        validate_period(&e, &s.mgr_a, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        validate_period(&e, &s.hr, s.site_b, d(1), d(7), now())
            .await
            .unwrap();
        validate_period(&e, &s.admin, s.site_a, d(8), d(9), now())
            .await
            .unwrap();
        // Overlap with an active validation of the same site is refused.
        for (from, to) in [(1, 1), (7, 8), (9, 9), (5, 6)] {
            let r = validate_period(&e, &s.admin, s.site_a, d(from), d(to), now()).await;
            assert_eq!(
                r.unwrap_err(),
                HoursError::Conflict("overlap"),
                "{from}-{to}"
            );
        }
        // Bad ranges, the future, unknown site.
        assert!(
            validate_period(&e, &s.admin, s.site_a, d(10), d(9), now())
                .await
                .is_err()
        );
        assert!(
            validate_period(&e, &s.admin, s.site_a, d(10), d(11), now())
                .await
                .is_err()
        );
        let r = validate_period(&e, &s.admin, Uuid::new_v4(), d(9), d(9), now()).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
        // Reopen: HR and admin only.
        for who in [&s.mgr_a, &s.mgr_b] {
            let r = reopen_period(&e, who, s.site_a, d(1), d(7)).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        }
        assert_eq!(
            reopen_period(&e, &s.hr, s.site_a, d(1), d(9))
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            reopen_period(&e, &s.admin, s.site_a, d(1), d(9))
                .await
                .unwrap_err(),
            HoursError::NotFound
        );
        validate_period(&e, &s.mgr_a, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let dump = audit_dump(&pool).await;
        assert_eq!(dump.matches("period.validated").count(), 4);
        assert_eq!(dump.matches("period.reopened").count(), 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_reason_never_reaches_the_audit_log(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (start, _) = eva_monday(&pool, &k, &s).await;
        let secret = "geheime reden van een correctie";
        correct(
            &e,
            &s.mgr_a,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Replace {
                event_id: start,
                new_time: at(2, 7, 5).timestamp_millis(),
            },
            secret,
            now(),
        )
        .await
        .unwrap();
        let dump = audit_dump(&pool).await;
        assert!(dump.contains("correction.created"));
        assert!(!dump.contains("geheime") && !dump.contains("Eva"));
        let enc: Vec<u8> = sqlx::query_scalar("SELECT reason_enc FROM correction")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!enc.windows(6).any(|w| w == b"geheim"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn contract_scope_validation_and_audit(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let week = [456, 456, 228, 456, 456, 0, 0];
        for who in [&s.mgr_a, &s.mgr_b] {
            let r = set_contract(&e, who, s.emp_a, week, [None; 7]).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        }
        assert_eq!(
            set_contract(&e, &s.hr, s.emp_a, [0, 0, 0, 0, 0, 0, 1441], [None; 7])
                .await
                .unwrap_err(),
            HoursError::Invalid("minutes")
        );
        assert_eq!(
            set_contract(&e, &s.hr, Uuid::new_v4(), week, [None; 7])
                .await
                .unwrap_err(),
            HoursError::NotFound
        );
        set_contract(&e, &s.hr, s.emp_a, week, [None; 7])
            .await
            .unwrap();
        set_contract(&e, &s.admin, s.emp_a, [0, 0, 0, 0, 0, 0, 1440], [None; 7])
            .await
            .unwrap();
        let saved = contract::schedules(&pool, &[s.emp_a]).await.unwrap();
        assert_eq!(saved[&s.emp_a], [0, 0, 0, 0, 0, 0, 1440]);
        assert_eq!(
            audit_dump(&pool)
                .await
                .matches("person.contract_changed")
                .count(),
            2
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn payroll_number_scope_encryption_and_uniqueness(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let r = set_payroll_number(&e, &s.mgr_a, s.emp_a, Some("P-100")).await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        for bad in ["", "   ", "123456789012345678901", "a\tb"] {
            let r = set_payroll_number(&e, &s.hr, s.emp_a, Some(bad)).await;
            assert_eq!(
                r.unwrap_err(),
                HoursError::Invalid("payroll_number"),
                "{bad:?}"
            );
        }
        set_payroll_number(&e, &s.hr, s.emp_a, Some(" P-100 "))
            .await
            .unwrap();
        let raw: (Option<Vec<u8>>, Option<Vec<u8>>) = sqlx::query_as(
            "SELECT payroll_number_enc, payroll_number_index FROM person WHERE id = $1",
        )
        .bind(s.emp_a)
        .fetch_one(&pool)
        .await
        .unwrap();
        let (enc, index) = (raw.0.unwrap(), raw.1.unwrap());
        assert!(!enc.windows(5).any(|w| w == b"P-100") && !index.windows(5).any(|w| w == b"P-100"));
        assert_eq!(
            person::payroll_numbers(&pool, &k.0, &[s.emp_a])
                .await
                .unwrap()[&s.emp_a],
            "P-100"
        );
        // Taken: refused, nothing written, no audit row for the failed attempt.
        let audits = audit_count(&pool).await;
        let r = set_payroll_number(&e, &s.admin, s.emp_b, Some("p-100")).await;
        assert_eq!(r.unwrap_err(), HoursError::Conflict("payroll_number"));
        assert_eq!(audit_count(&pool).await, audits);
        assert!(
            person::payroll_numbers(&pool, &k.0, &[s.emp_b])
                .await
                .unwrap()
                .is_empty()
        );
        // Cleared, then free again.
        set_payroll_number(&e, &s.hr, s.emp_a, None).await.unwrap();
        set_payroll_number(&e, &s.admin, s.emp_b, Some("p-100"))
            .await
            .unwrap();
        assert!(
            audit_dump(&pool)
                .await
                .contains("person.payroll_number_changed")
        );
        assert!(!audit_dump(&pool).await.contains("P-100"));
        let r = set_payroll_number(&e, &s.hr, Uuid::new_v4(), Some("X1")).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
    }

    /// `changed_fields` of the newest audit row with this action.
    async fn last_fields(pool: &PgPool, action: &str) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT changed_fields FROM audit_log WHERE action = $1 ORDER BY at DESC LIMIT 1",
        )
        .bind(action)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn contract_type_flags_are_stored_and_audited(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let made = create_contract_type(&e, &s.admin, "volunteer", "Volunteer", false, false)
            .await
            .unwrap();
        assert!(!made.clocks && !made.accrues_overtime);
        // An identical request changes nothing; a flag change is audited by field name.
        let same = update_contract_type(
            &e,
            &s.admin,
            made.id,
            "volunteer",
            "Volunteer",
            false,
            false,
        )
        .await
        .unwrap();
        assert_eq!(same, made);
        let changed =
            update_contract_type(&e, &s.admin, made.id, "volunteer", "Volunteer", true, false)
                .await
                .unwrap();
        assert!(changed.clocks && !changed.accrues_overtime);
        assert_eq!(list_contract_types(&e).await.unwrap(), vec![changed]);
        let fields: Vec<String> = sqlx::query_scalar(
            "SELECT unnest(changed_fields) FROM audit_log WHERE action = 'contract_type.updated'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(fields, ["clocks"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn contract_types_are_admin_configuration(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Only admins create, change, activate and deactivate types.
        for who in [&s.mgr_a, &s.hr] {
            let r = create_contract_type(&e, who, "Contractueel", "Contractueel", true, true).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
            let r = update_contract_type(&e, who, Uuid::new_v4(), "x", "y", true, true).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
            let r = set_contract_type_active(&e, who, Uuid::new_v4(), false).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        }
        assert!(list_contract_types(&e).await.unwrap().is_empty());
        // The code is short and plain; the label is short and plain.
        for bad in [
            "",
            "  ",
            "met spatie",
            "bevé",
            "a.b",
            "a\nb",
            &"1".repeat(21),
        ] {
            let r = create_contract_type(&e, &s.admin, bad, "Naam", true, true).await;
            assert_eq!(r.unwrap_err(), HoursError::Invalid("code"), "{bad:?}");
        }
        for bad in ["", "  ", "a\tb", "a\nb", "a\r\nb", &"x".repeat(61)] {
            let r = create_contract_type(&e, &s.admin, "ok", bad, true, true).await;
            assert_eq!(r.unwrap_err(), HoursError::Invalid("label"), "{bad:?}");
        }
        let made = create_contract_type(
            &e,
            &s.admin,
            " Contractueel-26 ",
            " Contractueel ",
            true,
            true,
        )
        .await
        .unwrap();
        assert!((made.code.as_str(), made.label.as_str()) == ("Contractueel-26", "Contractueel"));
        assert!(made.active);
        // Taken, also in another case; nothing written.
        let audits = audit_count(&pool).await;
        let r = create_contract_type(&e, &s.admin, "contractueel-26", "Tweede", true, true).await;
        assert_eq!(r.unwrap_err(), HoursError::Conflict("code"));
        assert_eq!(audit_count(&pool).await, audits);
        let flexi = create_contract_type(&e, &s.admin, "Flexi_job", "Flexi-job", true, true)
            .await
            .unwrap();
        // Any staff member sees the list, sorted by label.
        assert_eq!(
            list_contract_types(&e).await.unwrap(),
            vec![made.clone(), flexi.clone()]
        );
        // A change records only the fields that changed.
        let renamed = update_contract_type(
            &e,
            &s.admin,
            flexi.id,
            "Flexi_job",
            "Flexi-job student",
            true,
            true,
        )
        .await
        .unwrap();
        assert_eq!(renamed.label, "Flexi-job student");
        assert_eq!(last_fields(&pool, "contract_type.updated").await, ["label"]);
        let recoded = update_contract_type(
            &e,
            &s.admin,
            flexi.id,
            "Flexi",
            "Flexi-job student",
            true,
            true,
        )
        .await
        .unwrap();
        assert_eq!(last_fields(&pool, "contract_type.updated").await, ["code"]);
        let r =
            update_contract_type(&e, &s.admin, flexi.id, "CONTRACTUEEL-26", "x", true, true).await;
        assert_eq!(r.unwrap_err(), HoursError::Conflict("code"));
        let r = update_contract_type(&e, &s.admin, Uuid::new_v4(), "x", "y", true, true).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
        let r = update_contract_type(&e, &s.admin, flexi.id, "x", "", true, true).await;
        assert_eq!(r.unwrap_err(), HoursError::Invalid("label"));
        // Deactivated types stay in the list and come back.
        let off = set_contract_type_active(&e, &s.admin, made.id, false)
            .await
            .unwrap();
        assert!(!off.active);
        assert_eq!(
            list_contract_types(&e).await.unwrap(),
            vec![off.clone(), recoded.clone()]
        );
        let on = set_contract_type_active(&e, &s.admin, made.id, true)
            .await
            .unwrap();
        assert!(on.active);
        let r = set_contract_type_active(&e, &s.admin, Uuid::new_v4(), true).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
        // Ids and field names only: no code or label in the audit log.
        let dump = audit_dump(&pool).await;
        for (action, times) in [
            ("contract_type.created", 2),
            ("contract_type.updated", 2),
            ("contract_type.deactivated", 1),
            ("contract_type.activated", 1),
        ] {
            assert_eq!(dump.matches(action).count(), times, "{action}");
        }
        assert!(
            !dump.contains("Flexi") && !dump.contains("Contractueel"),
            "{dump}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_persons_contract_type_is_hr_work_with_active_types_only(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let other_hr = mk_person(&pool, &k, "Henny Hr", Role::Hr, None).await;
        let t = create_contract_type(&e, &s.admin, "Contractueel", "Contractueel", true, true)
            .await
            .unwrap();
        // Managers never set it.
        let r = set_person_contract_type(&e, &s.mgr_a, s.emp_a, Some(t.id)).await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        // An unknown person or type.
        let r = set_person_contract_type(&e, &s.hr, Uuid::new_v4(), Some(t.id)).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
        let r = set_person_contract_type(&e, &s.hr, s.emp_a, Some(Uuid::new_v4())).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
        // HR sets it, clears it and sets it again; the contract block shows it.
        set_person_contract_type(&e, &s.hr, s.emp_a, Some(t.id))
            .await
            .unwrap();
        assert_eq!(
            person_contract(&e, &s.hr, s.emp_a)
                .await
                .unwrap()
                .contract_type_id,
            Some(t.id)
        );
        set_person_contract_type(&e, &s.hr, s.emp_a, None)
            .await
            .unwrap();
        assert_eq!(
            person_contract(&e, &s.hr, s.emp_a)
                .await
                .unwrap()
                .contract_type_id,
            None
        );
        set_person_contract_type(&e, &s.hr, s.emp_a, Some(t.id))
            .await
            .unwrap();
        // HR does not change the type of an admin or of HR; admins do.
        let r = set_person_contract_type(&e, &s.hr, s.admin.person_id, Some(t.id)).await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        let r = set_person_contract_type(&e, &s.hr, other_hr, Some(t.id)).await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        set_person_contract_type(&e, &s.admin, other_hr, Some(t.id))
            .await
            .unwrap();
        assert_eq!(
            person_contract(&e, &s.admin, other_hr)
                .await
                .unwrap()
                .contract_type_id,
            Some(t.id)
        );
        // A deactivated type is not for new assignments; existing ones stay and can be cleared.
        set_contract_type_active(&e, &s.admin, t.id, false)
            .await
            .unwrap();
        let r = set_person_contract_type(&e, &s.admin, s.emp_b, Some(t.id)).await;
        assert_eq!(r.unwrap_err(), HoursError::Conflict("contract_type"));
        assert_eq!(
            person_contract(&e, &s.hr, s.emp_a)
                .await
                .unwrap()
                .contract_type_id,
            Some(t.id)
        );
        set_person_contract_type(&e, &s.hr, s.emp_a, None)
            .await
            .unwrap();
        assert_eq!(
            person_contract(&e, &s.hr, s.emp_a)
                .await
                .unwrap()
                .contract_type_id,
            None
        );
        set_contract_type_active(&e, &s.admin, t.id, true)
            .await
            .unwrap();
        set_person_contract_type(&e, &s.hr, s.emp_a, Some(t.id))
            .await
            .unwrap();
        // Every successful change left a row with the field name only; refused ones none.
        let dump = audit_dump(&pool).await;
        assert_eq!(dump.matches("person.contract_type_set").count(), 6);
        assert_eq!(
            last_fields(&pool, "person.contract_type_set").await,
            ["contract_type_id"]
        );
    }

    /// HR changes the contract minutes and the payroll number only of people they may manage:
    /// not of an admin, an HR member or themselves (the same rule as for the contract type).
    #[sqlx::test(migrations = "../../migrations")]
    async fn minutes_and_payroll_number_follow_the_person_rule_of_the_contract_type(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let other_hr = mk_person(&pool, &k, "Henny Hr", Role::Hr, None).await;
        let week = [456, 456, 228, 456, 456, 0, 0];
        let untouchable = [s.admin.person_id, s.hr.person_id, other_hr];
        let audits = audit_count(&pool).await;
        for who in untouchable {
            let r = set_contract(&e, &s.hr, who, week, [None; 7]).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
            let r = set_payroll_number(&e, &s.hr, who, Some("P-1")).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        }
        // Nothing was written, also no audit row.
        assert!(
            contract::schedules(&pool, &untouchable)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            person::payroll_numbers(&pool, &k.0, &untouchable)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(audit_count(&pool).await, audits);
        // Admins change anyone's, their own included.
        for (n, who) in untouchable.iter().enumerate() {
            set_contract(&e, &s.admin, *who, week, [None; 7])
                .await
                .unwrap();
            set_payroll_number(&e, &s.admin, *who, Some(&format!("P-{}", n + 2)))
                .await
                .unwrap();
        }
        assert_eq!(
            contract::schedules(&pool, &untouchable)
                .await
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            person::payroll_numbers(&pool, &k.0, &untouchable)
                .await
                .unwrap()
                .len(),
            3
        );
        assert_eq!(audit_count(&pool).await, audits + 6);
        // HR still changes those of an employee; an unknown person is not found.
        set_contract(&e, &s.hr, s.emp_a, week, [None; 7])
            .await
            .unwrap();
        set_payroll_number(&e, &s.hr, s.emp_a, Some("P-9"))
            .await
            .unwrap();
        let r = set_contract(&e, &s.hr, Uuid::new_v4(), week, [None; 7]).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
        let r = set_payroll_number(&e, &s.hr, Uuid::new_v4(), Some("P-8")).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn cost_centre_is_admin_only(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        for who in [&s.hr, &s.mgr_a] {
            let r = set_site_cost_centre(&e, who, s.site_a, Some("CC-1")).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        }
        assert!(
            set_site_cost_centre(&e, &s.admin, s.site_a, Some("  "))
                .await
                .is_err()
        );
        set_site_cost_centre(&e, &s.admin, s.site_a, Some(" CC-1 "))
            .await
            .unwrap();
        let got = site::get_site(&pool, &k.0, s.site_a)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.cost_centre.as_deref(), Some("CC-1"));
        set_site_cost_centre(&e, &s.admin, s.site_a, None)
            .await
            .unwrap();
        let got = site::get_site(&pool, &k.0, s.site_a)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.cost_centre, None);
        let r = set_site_cost_centre(&e, &s.admin, Uuid::new_v4(), None).await;
        assert_eq!(r.unwrap_err(), HoursError::NotFound);
        assert_eq!(
            audit_dump(&pool)
                .await
                .matches("site.cost_centre_changed")
                .count(),
            2
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn contract_and_period_status_are_readable_within_scope(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let empty = person_contract(&e, &s.hr, s.emp_a).await.unwrap();
        assert_eq!(empty, ContractDto::default());
        let week = [456, 456, 228, 456, 456, 0, 0];
        set_contract(&e, &s.hr, s.emp_a, week, [None; 7])
            .await
            .unwrap();
        set_payroll_number(&e, &s.hr, s.emp_a, Some("P-100"))
            .await
            .unwrap();
        let got = person_contract(&e, &s.admin, s.emp_a).await.unwrap();
        assert_eq!(got.minutes_per_weekday, week);
        assert_eq!(got.payroll_number.as_deref(), Some("P-100"));
        assert_eq!(
            person_contract(&e, &s.mgr_a, s.emp_a).await.unwrap_err(),
            HoursError::Forbidden
        );
        assert_eq!(
            person_contract(&e, &s.hr, Uuid::new_v4())
                .await
                .unwrap_err(),
            HoursError::NotFound
        );

        assert!(
            period_status(&e, &s.mgr_a, s.site_a, d(1), d(9))
                .await
                .unwrap()
                .is_empty()
        );
        validate_period(&e, &s.mgr_a, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let list = period_status(&e, &s.hr, s.site_a, d(5), d(9))
            .await
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].from, list[0].to), (d(1), d(7)));
        assert!(!list[0].validated_by_name.is_empty());
        assert_eq!(
            period_status(&e, &s.mgr_b, s.site_a, d(1), d(9))
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        assert_eq!(
            period_status(&e, &s.hr, s.site_a, d(9), d(1))
                .await
                .unwrap_err(),
            HoursError::Invalid("range")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_finished_days_can_be_validated(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // now() is 10 March: today and the future are refused, yesterday is fine.
        for to in [10, 11] {
            let r = validate_period(&e, &s.admin, s.site_a, d(9), d(to), now()).await;
            assert_eq!(r.unwrap_err(), HoursError::Invalid("range"), "{to}");
        }
        validate_period(&e, &s.admin, s.site_a, d(9), d(9), now())
            .await
            .unwrap();
        // Just after local midnight of the 11th, the 10th is finished.
        validate_period(&e, &s.admin, s.site_a, d(10), d(10), at(10, 23, 30))
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn moving_a_person_never_reopens_a_validated_day(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (start, _) = eva_monday(&pool, &k, &s).await;
        validate_period(&e, &s.mgr_a, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let change = CorrectionChangeDto::Replace {
            event_id: start,
            new_time: at(2, 7, 5).timestamp_millis(),
        };
        let add = CorrectionChangeDto::Add {
            kind: EventKind::Stop,
            time: at(2, 16, 0).timestamp_millis(),
        };
        // Eva moves to school B (as the API or a role change would do), then loses every role.
        role::revoke(&pool, s.emp_a, Role::Employee, Some(s.site_a))
            .await
            .unwrap();
        role::assign(&pool, s.emp_a, Role::Employee, Some(s.site_b), None)
            .await
            .unwrap();
        for step in 0..2 {
            for c in [change.clone(), add.clone()] {
                let r = correct(&e, &s.admin, s.emp_a, d(2), c, REASON, now()).await;
                assert_eq!(r.unwrap_err(), HoursError::PeriodValidated, "step {step}");
            }
            let detail = day_detail(&e, &s.hr, s.emp_a, d(2), now()).await.unwrap();
            assert!(detail.validated, "step {step}");
            let h = hours(&e, &s.hr, d(2), d(2), None, None, now())
                .await
                .unwrap();
            assert!(h.people[0].days[0].flags.validated, "step {step}");
            role::revoke(&pool, s.emp_a, Role::Employee, Some(s.site_b))
                .await
                .unwrap();
        }
        // A validation of the new site locks the day too, wherever the hours were worked.
        reopen_period(&e, &s.hr, s.site_a, d(1), d(7))
            .await
            .unwrap();
        role::assign(&pool, s.emp_a, Role::Employee, Some(s.site_b), None)
            .await
            .unwrap();
        validate_period(&e, &s.mgr_b, s.site_b, d(1), d(7), now())
            .await
            .unwrap();
        let r = correct(&e, &s.admin, s.emp_a, d(2), change, REASON, now()).await;
        assert_eq!(r.unwrap_err(), HoursError::PeriodValidated);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_correction_waits_for_a_validation_that_commits_meanwhile(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (start, _) = eva_monday(&pool, &k, &s).await;
        // Another request validates the week and holds the site lock, not yet committed.
        let mut other = pool.begin().await.unwrap();
        validation::lock_site(&mut other, s.site_a).await.unwrap();
        validation::validate(&mut other, s.site_a, d(1), d(7), s.mgr_a.person_id)
            .await
            .unwrap()
            .unwrap();
        let change = CorrectionChangeDto::Replace {
            event_id: start,
            new_time: at(2, 7, 5).timestamp_millis(),
        };
        let correcting = correct(&e, &s.admin, s.emp_a, d(2), change, REASON, now());
        let committing = async {
            // Wait until the correction is blocked on the lock, then let the validation commit.
            for _ in 0..1000 {
                let waiting: i64 = sqlx::query_scalar(
                    concat!(
                        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted ",
                        "AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
                    ),
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                if waiting > 0 {
                    other.commit().await.unwrap();
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("the correction never waited for the site lock");
        };
        let (result, ()) = tokio::join!(correcting, committing);
        assert_eq!(result.unwrap_err(), HoursError::PeriodValidated);
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM correction")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 0, "nothing was committed into the validated period");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_cannot_correct_their_own_hours(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let change = CorrectionChangeDto::Add {
            kind: EventKind::Start,
            time: at(2, 7, 0).timestamp_millis(),
        };
        // The manager, HR and the admin also work at site A.
        for who in [&s.mgr_a, &s.hr, &s.admin] {
            role::assign(&pool, who.person_id, Role::Employee, Some(s.site_a), None)
                .await
                .unwrap();
        }
        let r = correct(
            &e,
            &s.mgr_a,
            s.mgr_a.person_id,
            d(2),
            change.clone(),
            REASON,
            now(),
        )
        .await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        // Someone else can correct the manager's hours, and HR and admins their own.
        for (who, target) in [
            (&s.hr, s.mgr_a.person_id),
            (&s.hr, s.hr.person_id),
            (&s.admin, s.admin.person_id),
        ] {
            correct(&e, who, target, d(2), change.clone(), REASON, now())
                .await
                .unwrap();
        }
        // A manager still corrects the employees of their site.
        correct(&e, &s.mgr_a, s.emp_a, d(2), change, REASON, now())
            .await
            .unwrap();
    }

    // --- own hours ("Mijn uren") ---

    fn own_day(dto: &MyHoursDto, date: NaiveDate) -> &MyDayDto {
        dto.days.iter().find(|d| d.date == date).unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn my_hours_shows_only_the_own_days(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        eva_monday(&pool, &k, &s).await;
        clock(
            &pool,
            &k,
            s.emp_b,
            s.site_b,
            EventKind::Start,
            at(2, 8, 0),
            ZoneStatus::InZone,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_b,
            s.site_b,
            EventKind::Stop,
            at(2, 17, 0),
            ZoneStatus::InZone,
        )
        .await;
        let mine = my_hours(&e, s.emp_a, d(2), d(8), now()).await.unwrap();
        assert_eq!(mine.days.len(), 1, "only the own Monday");
        assert_eq!((mine.from, mine.to), (d(2), d(8)));
        let mon = &mine.days[0];
        assert_eq!(mon.date, d(2));
        // Brussels is on CET (UTC+1) in March: 07:00 UTC reads 08:00 on the wall clock.
        assert_eq!(
            (mon.start.as_deref(), mon.stop.as_deref()),
            (Some("08:00"), Some("16:30"))
        );
        assert_eq!(
            (mon.break_minutes, mon.worked_minutes, mon.contract_minutes),
            (30, 480, 0)
        );
        // Eva's stop was recorded outside the school.
        assert!(mon.out_of_zone && !mon.corrected && !mon.missing_stop);
        // Bob only sees his own Monday.
        let his = my_hours(&e, s.emp_b, d(2), d(8), now()).await.unwrap();
        assert_eq!(his.days.len(), 1);
        assert_eq!(
            (his.days[0].start.as_deref(), his.days[0].stop.as_deref()),
            (Some("09:00"), Some("18:00"))
        );
        assert!(!his.days[0].out_of_zone);
        // Without events or contract there are no days, but the weeks of the period are there:
        // two, since the period starts on a Sunday.
        let none = my_hours(&e, s.mgr_a.person_id, d(1), d(8), now())
            .await
            .unwrap();
        assert!(none.days.is_empty());
        assert_eq!(
            none.weeks.iter().map(|w| w.monday).collect::<Vec<_>>(),
            [d(2) - chrono::Duration::days(7), d(2)]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn my_hours_shows_the_wall_clock_of_the_organisation_time_zone(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Tuesday 9 June 2026: Brussels is on CEST (UTC+2) then.
        let june = |day: u32, h: u32| Utc.with_ymd_and_hms(2026, 6, day, h, 42, 0).unwrap();
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            june(9, 5),
            ZoneStatus::InZone,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Stop,
            june(9, 13),
            ZoneStatus::InZone,
        )
        .await;
        let date = NaiveDate::from_ymd_opt(2026, 6, 9).unwrap();
        let mine = my_hours(&e, s.emp_a, date, date, june(10, 12))
            .await
            .unwrap();
        assert_eq!(
            (mine.days[0].start.as_deref(), mine.days[0].stop.as_deref()),
            (Some("07:42"), Some("15:42"))
        );
        assert_eq!(mine.days[0].worked_minutes, 480 - 30);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn my_hours_applies_corrections_and_says_so(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (_, stop) = eva_monday(&pool, &k, &s).await;
        correct(
            &e,
            &s.hr,
            s.emp_a,
            d(2),
            CorrectionChangeDto::Replace {
                event_id: stop,
                new_time: at(2, 15, 0).timestamp_millis(),
            },
            REASON,
            now(),
        )
        .await
        .unwrap();
        let mine = my_hours(&e, s.emp_a, d(2), d(2), now()).await.unwrap();
        let mon = &mine.days[0];
        assert_eq!(mon.stop.as_deref(), Some("16:00"));
        assert_eq!(mon.worked_minutes, 480 - 30);
        assert!(mon.corrected);
        // The moved stop no longer counts as recorded outside the school.
        assert!(!mon.out_of_zone);

        // A start without a stop on a day that is over is flagged; a missing location is not
        // "outside the school".
        clock(
            &pool,
            &k,
            s.emp_b,
            s.site_b,
            EventKind::Start,
            at(3, 7, 0),
            ZoneStatus::NoLocation,
        )
        .await;
        let before = my_hours(&e, s.emp_b, d(3), d(3), now()).await.unwrap();
        let tue = &before.days[0];
        assert_eq!(
            (tue.start.as_deref(), tue.stop.as_deref()),
            (Some("08:00"), None)
        );
        assert!(tue.missing_stop && !tue.out_of_zone && !tue.corrected);
        // The added stop closes the day; the day is then "aangepast".
        correct(
            &e,
            &s.hr,
            s.emp_b,
            d(3),
            CorrectionChangeDto::Add {
                kind: EventKind::Stop,
                time: at(3, 16, 0).timestamp_millis(),
            },
            REASON,
            now(),
        )
        .await
        .unwrap();
        let closed = my_hours(&e, s.emp_b, d(3), d(3), now()).await.unwrap();
        let after = own_day(&closed, d(3));
        assert_eq!(after.stop.as_deref(), Some("17:00"));
        assert!(!after.missing_stop && after.corrected);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn my_hours_refuses_long_periods_and_a_start_after_today(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // now() is Tuesday 10 March, 13:00 in Brussels.
        let today = d(10);
        assert!(
            my_hours(
                &e,
                s.emp_a,
                today - chrono::Duration::days(61),
                today,
                now()
            )
            .await
            .is_ok()
        );
        assert_eq!(
            my_hours(
                &e,
                s.emp_a,
                today - chrono::Duration::days(62),
                today,
                now()
            )
            .await
            .unwrap_err(),
            HoursError::Invalid("range")
        );
        // The 62 days count the asked period, before it is cut at today.
        assert_eq!(
            my_hours(
                &e,
                s.emp_a,
                NaiveDate::from_ymd_opt(2026, 1, 9).unwrap(),
                d(17),
                now()
            )
            .await
            .unwrap_err(),
            HoursError::Invalid("range")
        );
        // The end is cut at today, also for a period that reaches into next week.
        let cut = my_hours(&e, s.emp_a, d(3), d(17), now()).await.unwrap();
        assert_eq!((cut.from, cut.to, cut.today), (d(3), d(10), d(10)));
        assert!(cut.weeks.last().unwrap().monday <= d(10));
        // Only a start after today is refused.
        assert_eq!(
            my_hours(&e, s.emp_a, d(11), d(17), now())
                .await
                .unwrap_err(),
            HoursError::Invalid("range")
        );
        // Today is decided in the organisation time zone: 23:30 UTC on 10 March is 11 March
        // in Brussels.
        let late = at(10, 23, 30);
        let evening = my_hours(&e, s.emp_a, d(5), d(11), late).await.unwrap();
        assert_eq!((evening.to, evening.today), (d(11), d(11)));
        assert_eq!(
            my_hours(&e, s.emp_a, d(12), d(14), late).await.unwrap_err(),
            HoursError::Invalid("range")
        );
    }

    /// What the screen asks for: the four weeks around the date of the device, up to the day
    /// after it (the client's `request`).
    fn screen_request(today: NaiveDate) -> (NaiveDate, NaiveDate) {
        (
            monday_of(today - chrono::Duration::days(1)) - chrono::Duration::days(21),
            today + chrono::Duration::days(1),
        )
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn my_hours_cuts_the_screen_period_at_today(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        eva_monday(&pool, &k, &s).await;
        // Wednesday 11 March 2026, 13:00 in Brussels; Eva worked this morning.
        for (kind, h) in [(EventKind::Start, 7), (EventKind::Stop, 11)] {
            clock(
                &pool,
                &k,
                s.emp_a,
                s.site_a,
                kind,
                at(11, h, 0),
                ZoneStatus::InZone,
            )
            .await;
        }
        set_contract(
            &e,
            &s.hr,
            s.emp_a,
            [456, 456, 228, 456, 456, 0, 0],
            [None; 7],
        )
        .await
        .unwrap();
        let wednesday = d(11);
        let (from, to) = screen_request(wednesday);
        assert_eq!(
            (from, to),
            (NaiveDate::from_ymd_opt(2026, 2, 16).unwrap(), d(12))
        );
        let mine = my_hours(&e, s.emp_a, from, to, at(11, 12, 0))
            .await
            .unwrap();
        assert_eq!(
            (mine.from, mine.to, mine.today),
            (from, wednesday, wednesday)
        );
        assert!(mine.days.iter().all(|day| day.date <= wednesday));
        // Four weeks; this week only counts Monday to today.
        assert_eq!(
            mine.weeks.iter().map(|w| w.monday).collect::<Vec<_>>(),
            [from, d(2) - chrono::Duration::days(7), d(2), d(9)]
        );
        assert_eq!(mine.weeks[3].contract_minutes, 456 + 456 + 228);
        let this_week: Vec<NaiveDate> = mine
            .days
            .iter()
            .map(|day| day.date)
            .filter(|date| *date >= d(9))
            .collect();
        assert_eq!(this_week, [d(9), d(10), d(11)]);
        assert_eq!(own_day(&mine, d(11)).stop.as_deref(), Some("12:00"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn my_hours_does_not_flag_an_uncertain_location_as_outside(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Monday starts from a reading that is too inaccurate to tell; Tuesday clearly elsewhere.
        for (day, zone) in [(2, ZoneStatus::Uncertain), (3, ZoneStatus::OutOfZone)] {
            for (kind, h) in [(EventKind::Start, 7), (EventKind::Stop, 15)] {
                clock(
                    &pool,
                    &k,
                    s.emp_a,
                    s.site_a,
                    kind,
                    at(day, h, 0),
                    if kind == EventKind::Start {
                        zone
                    } else {
                        ZoneStatus::InZone
                    },
                )
                .await;
            }
        }
        let mine = my_hours(&e, s.emp_a, d(2), d(3), now()).await.unwrap();
        assert!(
            !own_day(&mine, d(2)).out_of_zone,
            "uncertain is not outside"
        );
        assert!(own_day(&mine, d(3)).out_of_zone);
        // The staff overview keeps counting an uncertain location as out of zone.
        let staff = hours(&e, &s.admin, d(2), d(3), None, None, now())
            .await
            .unwrap();
        assert!(staff.people[0].days[0].flags.out_of_zone);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn my_hours_totals_each_week(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        eva_monday(&pool, &k, &s).await;
        // Tuesday 08:00 to 13:00 local: 300 minutes, under the 360 of the break rule.
        for (kind, h) in [(EventKind::Start, 7), (EventKind::Stop, 12)] {
            clock(
                &pool,
                &k,
                s.emp_a,
                s.site_a,
                kind,
                at(3, h, 0),
                ZoneStatus::InZone,
            )
            .await;
        }
        set_contract(
            &e,
            &s.hr,
            s.emp_a,
            [456, 456, 228, 456, 456, 0, 0],
            [None; 7],
        )
        .await
        .unwrap();
        // The period ends today (10 March), the latest day the server allows.
        let mine = my_hours(&e, s.emp_a, d(2), d(10), now()).await.unwrap();
        // The worked days, plus the contract days up to today.
        assert_eq!(
            mine.days.iter().map(|d| d.date).collect::<Vec<_>>(),
            [d(2), d(3), d(4), d(5), d(6), d(9), d(10)]
        );
        let week = |monday: u32, worked: u32, contract: u32| MyWeekDto {
            monday: d(monday),
            worked_minutes: worked,
            contract_minutes: contract,
            deviation_minutes: i32::try_from(worked).unwrap() - i32::try_from(contract).unwrap(),
        };
        assert_eq!(
            mine.weeks,
            [
                week(2, 780, 2052),
                // Today's contract counts, the rest of the week does not yet.
                week(9, 0, 912),
            ]
        );
        // A period that starts mid-week only counts the days it holds.
        let part = my_hours(&e, s.emp_a, d(4), d(8), now()).await.unwrap();
        assert_eq!(part.weeks, [week(2, 0, 1140)]);
    }
    // --- reopen after export ---

    const EXPORT_REASON: &str = "payroll received a wrong total";

    async fn record_export<'e>(
        db: impl sqlx::PgExecutor<'e>,
        sites: &[Uuid],
        from: u32,
        to: u32,
    ) -> Uuid {
        export_batch::insert(
            db,
            &export_batch::NewBatch {
                profile: "generic-csv",
                profile_sha256: &"a".repeat(64),
                period_from: d(from),
                period_to: d(to),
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
        .id
    }

    async fn is_validated(pool: &PgPool, site: Uuid, date: u32) -> bool {
        validation::is_validated(pool, &[site], d(date))
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_exported_period_is_refused_by_the_plain_reopen(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        record_export(&pool, &[s.site_a], 2, 6).await;
        for who in [&s.hr, &s.admin] {
            let Err(HoursError::Exported { batches }) =
                reopen_period(&e, who, s.site_a, d(1), d(7)).await
            else {
                panic!("expected Exported");
            };
            assert_eq!(batches.len(), 1);
            assert_eq!((batches[0].period_from, batches[0].period_to), (d(2), d(6)));
        }
        assert!(is_validated(&pool, s.site_a, 3).await);
        let err = ServerFnError::from(
            reopen_period(&e, &s.hr, s.site_a, d(1), d(7))
                .await
                .unwrap_err(),
        );
        assert!(matches!(
            err,
            ServerFnError::ServerError { code: 409, ref message, details: Some(_) }
                if message == "period exported"
        ));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn exports_of_other_sites_or_dates_do_not_block_a_reopen(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        record_export(&pool, &[s.site_b], 1, 7).await;
        record_export(&pool, &[s.site_a], 8, 9).await;
        assert_eq!(
            reopen_period(&e, &s.hr, s.site_a, d(1), d(7))
                .await
                .unwrap(),
            1
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_an_admin_with_a_reason_reopens_an_exported_period(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        record_export(&pool, &[s.site_a], 2, 6).await;
        for who in [&s.hr, &s.mgr_a, &s.mgr_b] {
            let r = reopen_exported_period(&e, who, s.site_a, d(1), d(7), EXPORT_REASON).await;
            assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        }
        for reason in ["", "  ", "ab", "bad\u{7}reason"] {
            let r = reopen_exported_period(&e, &s.admin, s.site_a, d(1), d(7), reason).await;
            assert_eq!(r.unwrap_err(), HoursError::Invalid("reason"), "{reason:?}");
        }
        assert!(is_validated(&pool, s.site_a, 3).await);
        let supersessions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM export_batch_supersession")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(supersessions, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_admin_reopen_supersedes_the_export_and_keeps_the_reason_private(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let both = record_export(&pool, &[s.site_a, s.site_b], 2, 6).await;
        let other_dates = record_export(&pool, &[s.site_a], 8, 9).await;
        let n = reopen_exported_period(&e, &s.admin, s.site_a, d(1), d(7), EXPORT_REASON)
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert!(!is_validated(&pool, s.site_a, 3).await);

        let marks = export_batch::supersessions(&pool, &k.0, &[both, other_dates])
            .await
            .unwrap();
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].batch_id, both);
        assert_eq!(marks[0].reason.as_deref(), Some(EXPORT_REASON));
        assert_eq!(marks[0].superseded_by, s.admin.person_id);

        // Neither the table nor the audit log holds the reason; the audit log names the fields.
        let blob: Vec<u8> = sqlx::query_scalar("SELECT reason_enc FROM export_batch_supersession")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(
            !blob
                .windows(EXPORT_REASON.len())
                .any(|w| w == EXPORT_REASON.as_bytes())
        );
        let audit_rows: String =
            sqlx::query_scalar("SELECT string_agg(a::text, ' ') FROM audit_log a")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!audit_rows.contains("payroll"), "reason in the audit log");
        let dump = audit_dump(&pool).await;
        assert_eq!(dump.matches("export_batch.superseded").count(), 1);
        assert_eq!(dump.matches("period.reopened").count(), 1);

        // The superseded export no longer blocks: validate again, reopen the plain way.
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        assert_eq!(
            reopen_period(&e, &s.hr, s.site_a, d(1), d(7))
                .await
                .unwrap(),
            1
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_export_after_the_reopen_locks_the_period_again(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        record_export(&pool, &[s.site_a], 2, 6).await;
        reopen_exported_period(&e, &s.admin, s.site_a, d(1), d(7), EXPORT_REASON)
            .await
            .unwrap();
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let second = record_export(&pool, &[s.site_a], 2, 6).await;
        let Err(HoursError::Exported { batches }) =
            reopen_period(&e, &s.hr, s.site_a, d(1), d(7)).await
        else {
            panic!("expected Exported");
        };
        assert_eq!(batches.len(), 1, "only the new export counts: {second}");
    }
    #[sqlx::test(migrations = "../../migrations")]
    async fn a_narrow_range_inside_a_wide_validation_still_meets_the_export(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        // The export covers 6 and 7 March only; the validation, which is reopened as a whole,
        // covers 1 to 7.
        let batch = record_export(&pool, &[s.site_a], 6, 7).await;
        for who in [&s.hr, &s.admin] {
            let r = reopen_period(&e, who, s.site_a, d(1), d(1)).await;
            assert!(matches!(r, Err(HoursError::Exported { .. })));
        }
        assert!(is_validated(&pool, s.site_a, 6).await);
        let r = reopen_exported_period(&e, &s.hr, s.site_a, d(1), d(1), EXPORT_REASON).await;
        assert_eq!(r.unwrap_err(), HoursError::Forbidden);
        let n = reopen_exported_period(&e, &s.admin, s.site_a, d(1), d(1), EXPORT_REASON)
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert!(!is_validated(&pool, s.site_a, 6).await);
        let marks = export_batch::supersessions(&pool, &k.0, &[batch])
            .await
            .unwrap();
        assert_eq!(marks.len(), 1, "the export of 6 and 7 March is superseded");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_admin_reopen_needs_an_export_to_supersede(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let r = reopen_exported_period(&e, &s.admin, s.site_a, d(1), d(7), EXPORT_REASON).await;
        assert_eq!(r.unwrap_err(), HoursError::Conflict("not exported"));
        assert!(
            is_validated(&pool, s.site_a, 3).await,
            "nothing was reopened"
        );
        let dump = audit_dump(&pool).await;
        assert_eq!(dump.matches("period.reopened").count(), 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_reopen_waits_for_a_running_export_and_then_sees_its_batch(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        // An export holds the site lock and has not committed its batch yet.
        let mut export = pool.begin().await.unwrap();
        validation::lock_all_sites(&mut export).await.unwrap();
        let reopening = reopen_period(&e, &s.hr, s.site_a, d(1), d(7));
        let exporting = async {
            for _ in 0..1000 {
                let waiting: i64 = sqlx::query_scalar(
                    concat!(
                        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted ",
                        "AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
                    ),
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                if waiting > 0 {
                    record_export(&mut *export, &[s.site_a], 2, 6).await;
                    export.commit().await.unwrap();
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("the reopen never waited for the site lock");
        };
        let (result, ()) = tokio::join!(reopening, exporting);
        assert!(matches!(result, Err(HoursError::Exported { .. })));
        assert!(is_validated(&pool, s.site_a, 3).await);
    }

    /// A manager of schools A and B, a second manager of school A only, and a third school C
    /// with an employee who has one day of events like those of Eva and Bob.
    struct Shared {
        site_c: Uuid,
        emp_c: Uuid,
        both: Uuid,
        second_a: Uuid,
    }

    async fn shared_managers(pool: &PgPool, k: &Keys, s: &Seed) -> Shared {
        let site_c = site::create_site(pool, &k.0, &site_input("School C"))
            .await
            .unwrap()
            .id;
        let emp_c = mk_person(pool, k, "Cleo Employee", Role::Employee, Some(site_c)).await;
        let both = mk_person(pool, k, "Bea Manager", Role::Manager, Some(s.site_a)).await;
        role::assign(pool, both, Role::Manager, Some(s.site_b), None)
            .await
            .unwrap();
        let second_a = mk_person(pool, k, "Sam Manager", Role::Manager, Some(s.site_a)).await;
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00'")
            .execute(pool)
            .await
            .unwrap();
        for (person, site) in [(s.emp_a, s.site_a), (s.emp_b, s.site_b), (emp_c, site_c)] {
            for (kind, t) in [
                (EventKind::Start, at(2, 7, 0)),
                (EventKind::Stop, at(2, 15, 30)),
            ] {
                clock(pool, k, person, site, kind, t, ZoneStatus::InZone).await;
            }
        }
        Shared {
            site_c,
            emp_c,
            both,
            second_a,
        }
    }

    async fn people_in_hours(e: &StaffEnv<'_>, who: &StaffScope) -> Vec<Uuid> {
        let out = hours(e, who, d(2), d(3), None, None, now()).await.unwrap();
        let mut ids: Vec<Uuid> = out.people.iter().map(|p| p.person_id).collect();
        ids.sort();
        ids
    }

    fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
        ids.sort();
        ids
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_of_two_schools_works_on_both_and_not_on_a_third(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let m = shared_managers(&pool, &k, &s).await;
        let e = env(&pool, &k);
        let both = scope(&pool, m.both).await;
        assert_eq!(
            people_in_hours(&e, &both).await,
            sorted(vec![s.emp_a, s.emp_b])
        );
        let only_c = hours(&e, &both, d(2), d(3), Some(m.site_c), None, now()).await;
        assert_eq!(only_c.unwrap_err(), HoursError::Forbidden);
        assert_eq!(
            hours(&e, &both, d(2), d(3), None, Some(m.emp_c), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        validate_period(&e, &both, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        validate_period(&e, &both, s.site_b, d(1), d(7), now())
            .await
            .unwrap();
        assert_eq!(
            validate_period(&e, &both, m.site_c, d(1), d(7), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        assert!(is_validated(&pool, s.site_a, 3).await);
        assert!(is_validated(&pool, s.site_b, 3).await);
        assert!(!is_validated(&pool, m.site_c, 3).await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn two_managers_of_one_school_see_the_same_people_and_each_others_validation(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let m = shared_managers(&pool, &k, &s).await;
        let e = env(&pool, &k);
        let second = scope(&pool, m.second_a).await;
        for who in [&s.mgr_a, &second] {
            assert_eq!(people_in_hours(&e, who).await, vec![s.emp_a]);
        }
        validate_period(&e, &second, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let seen = period_status(&e, &s.mgr_a, s.site_a, d(1), d(7))
            .await
            .unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].validated_by_name, "Sam Manager");
        assert_eq!(
            validate_period(&e, &s.mgr_a, s.site_a, d(1), d(7), now())
                .await
                .unwrap_err(),
            HoursError::Conflict("overlap")
        );
        let out = hours(&e, &s.mgr_a, d(2), d(3), None, None, now())
            .await
            .unwrap();
        assert!(out.people[0].days[0].flags.validated);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn removing_a_school_from_a_manager_ends_access_on_the_next_request(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let m = shared_managers(&pool, &k, &s).await;
        let e = env(&pool, &k);
        // Every request builds the scope from the roles in the database, as the server does.
        assert_eq!(
            people_in_hours(&e, &scope(&pool, m.both).await).await,
            sorted(vec![s.emp_a, s.emp_b])
        );
        staff::set_person_sites(&e, &s.admin, m.both, vec![s.site_a])
            .await
            .unwrap();
        let after = scope(&pool, m.both).await;
        assert_eq!(after.site_ids, vec![s.site_a]);
        assert_eq!(people_in_hours(&e, &after).await, vec![s.emp_a]);
        assert_eq!(
            validate_period(&e, &after, s.site_b, d(1), d(7), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        validate_period(&e, &after, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
    }

    // --- follow-up ---

    /// Monday 2 March 2026: Bob (site B) works 08:01-16:06 local, 455 worked minutes.
    async fn bob_one_minute_short(pool: &PgPool, k: &Keys, s: &Seed, day: u32) {
        for (kind, h, m) in [(EventKind::Start, 7, 1), (EventKind::Stop, 15, 6)] {
            clock(
                pool,
                k,
                s.emp_b,
                s.site_b,
                kind,
                at(day, h, m),
                ZoneStatus::InZone,
            )
            .await;
        }
    }

    /// Eva (contract on Mondays, 456 minutes) worked 480 minutes on Monday 2 March; Bob has a
    /// contract on Monday and Tuesday and was one minute short on Monday only.
    async fn follow_up_seed(pool: &PgPool, k: &Keys, s: &Seed) {
        let e = env(pool, k);
        set_contract(&e, &s.hr, s.emp_a, [456, 0, 0, 0, 0, 0, 0], [None; 7])
            .await
            .unwrap();
        set_contract(&e, &s.hr, s.emp_b, [456, 456, 0, 0, 0, 0, 0], [None; 7])
            .await
            .unwrap();
        eva_monday(pool, k, s).await;
        bob_one_minute_short(pool, k, s, 2).await;
    }

    fn row_of(rows: &[FollowUpRowDto], id: Uuid) -> Option<(u32, u32, i32)> {
        rows.iter()
            .find(|r| r.person_id == id)
            .map(|r| (r.worked_minutes, r.contract_minutes, r.deviation_minutes))
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_follow_up_splits_too_many_and_too_few_hours_over_the_last_closed_week(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        follow_up_seed(&pool, &k, &s).await;
        // Today is Tuesday 10 March: the last closed week is 2 to 8 March.
        let out = follow_up(&e, &s.admin, None, 0, now()).await.unwrap();
        assert_eq!(
            (out.period, out.back, out.from, out.to),
            (FollowUpPeriod::Week, 0, d(2), d(8))
        );
        // Eva: 480 against 456. Bob: 455 against 912 (Tuesday without a start counts in full).
        assert_eq!(row_of(&out.over, s.emp_a), Some((480, 456, 24)));
        assert_eq!(row_of(&out.under, s.emp_b), Some((455, 912, -457)));
        assert!(row_of(&out.under, s.emp_a).is_none() && row_of(&out.over, s.emp_b).is_none());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn contract_days_before_the_person_was_created_do_not_count(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Created now (after the fixed test dates), Monday to Friday contract.
        let newcomer = mk_person(&pool, &k, "Nina Newcomer", Role::Employee, Some(s.site_a)).await;
        set_contract(
            &e,
            &s.hr,
            newcomer,
            [456, 456, 456, 456, 456, 0, 0],
            [None; 7],
        )
        .await
        .unwrap();
        let overview = hours(&e, &s.admin, d(2), d(8), None, None, now())
            .await
            .unwrap();
        assert!(overview.people.iter().all(|p| p.person_id != newcomer));
        let out = follow_up(&e, &s.admin, None, 0, now()).await.unwrap();
        assert!(row_of(&out.under, newcomer).is_none() && row_of(&out.over, newcomer).is_none());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_follow_up_applies_the_margin_per_day(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        follow_up_seed(&pool, &k, &s).await;
        // Bob is one minute short on Tuesday as well: -2 over the week.
        bob_one_minute_short(&pool, &k, &s, 3).await;
        let out = follow_up(&e, &s.admin, None, 0, now()).await.unwrap();
        assert_eq!(row_of(&out.under, s.emp_b), Some((910, 912, -2)));
        // With a margin of one minute each day is on time: nothing is left to follow up, although
        // the two days together are two minutes short. Eva's 24 minutes stay.
        set_org_margin(&pool, 1).await;
        let out = follow_up(&e, &s.admin, None, 0, now()).await.unwrap();
        assert!(out.under.iter().all(|r| r.person_id != s.emp_b));
        assert_eq!(row_of(&out.over, s.emp_a), Some((480, 456, 24)));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_off_counts_as_no_contract_in_the_follow_up(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        follow_up_seed(&pool, &k, &s).await;
        set_contract(&e, &s.hr, s.emp_a, [456, 456, 0, 0, 0, 0, 0], [None; 7])
            .await
            .unwrap();
        let out = follow_up(&e, &s.admin, None, 0, now()).await.unwrap();
        assert_eq!(row_of(&out.under, s.emp_a), Some((480, 912, -432)));
        // Monday and Tuesday are off for Eva's school: nothing was expected, her 480 minutes
        // are all extra and the free Tuesday is not a missing day.
        days_off::create(&e, &s.admin, Some(s.site_a), d(2), d(3), "Studiedag")
            .await
            .unwrap();
        let out = follow_up(&e, &s.admin, None, 0, now()).await.unwrap();
        assert_eq!(row_of(&out.over, s.emp_a), Some((480, 0, 480)));
        assert!(row_of(&out.under, s.emp_a).is_none());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_school_period_switches_its_view_to_months(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        follow_up_seed(&pool, &k, &s).await;
        // Eva also worked on Monday 2 February; the other three Mondays of February are empty.
        for (kind, h, m) in [(EventKind::Start, 7, 0), (EventKind::Stop, 15, 30)] {
            clock(
                &pool,
                &k,
                s.emp_a,
                s.site_a,
                kind,
                Utc.with_ymd_and_hms(2026, 2, 2, h, m, 0).unwrap(),
                ZoneStatus::InZone,
            )
            .await;
        }
        site::set_follow_up_period(&pool, s.site_a, Some(FollowUpPeriod::Month))
            .await
            .unwrap();
        let first = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
        let last = NaiveDate::from_ymd_opt(2026, 2, 28).unwrap();
        let out = follow_up(&e, &s.admin, Some(s.site_a), 0, now())
            .await
            .unwrap();
        assert_eq!(
            (out.period, out.from, out.to),
            (FollowUpPeriod::Month, first, last)
        );
        // 480 minutes worked against four Mondays of 456 minutes.
        assert_eq!(row_of(&out.under, s.emp_a), Some((480, 1824, -1344)));
        // Without a school the organisation's weekly period applies, and the other school keeps
        // following the organisation.
        let all = follow_up(&e, &s.admin, None, 0, now()).await.unwrap();
        assert_eq!(
            (all.period, all.from, all.to),
            (FollowUpPeriod::Week, d(2), d(8))
        );
        let other = follow_up(&e, &s.admin, Some(s.site_b), 0, now())
            .await
            .unwrap();
        assert_eq!(other.period, FollowUpPeriod::Week);
        // When the organisation goes monthly, a school without its own value follows it.
        settings::update_follow_up_period(&pool, FollowUpPeriod::Month)
            .await
            .unwrap();
        let other = follow_up(&e, &s.admin, Some(s.site_b), 0, now())
            .await
            .unwrap();
        assert_eq!(
            (other.period, other.from, other.to),
            (FollowUpPeriod::Month, first, last)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_only_follows_up_the_people_of_their_own_sites(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        follow_up_seed(&pool, &k, &s).await;
        let out = follow_up(&e, &s.mgr_a, None, 0, now()).await.unwrap();
        assert!(row_of(&out.over, s.emp_a).is_some());
        assert!(row_of(&out.under, s.emp_b).is_none() && row_of(&out.over, s.emp_b).is_none());
        let own = follow_up(&e, &s.mgr_a, Some(s.site_a), 0, now())
            .await
            .unwrap();
        assert_eq!(own.over, out.over);
        assert_eq!(
            follow_up(&e, &s.mgr_a, Some(s.site_b), 0, now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        // HR sees both schools; an unknown school is not found.
        let all = follow_up(&e, &s.hr, None, 0, now()).await.unwrap();
        assert!(row_of(&all.over, s.emp_a).is_some() && row_of(&all.under, s.emp_b).is_some());
        assert_eq!(
            follow_up(&e, &s.hr, Some(Uuid::new_v4()), 0, now())
                .await
                .unwrap_err(),
            HoursError::NotFound
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_follow_up_navigates_to_earlier_periods(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        follow_up_seed(&pool, &k, &s).await;
        let before = NaiveDate::from_ymd_opt(2026, 2, 23).unwrap();
        let out = follow_up(&e, &s.admin, None, 1, now()).await.unwrap();
        assert_eq!(
            (out.back, out.from, out.to),
            (1, before, NaiveDate::from_ymd_opt(2026, 3, 1).unwrap())
        );
        // Nobody worked then: Eva missed her Monday contract.
        assert_eq!(row_of(&out.under, s.emp_a), Some((0, 456, -456)));
        assert!(out.over.is_empty());
        assert_eq!(
            follow_up(&e, &s.admin, None, MAX_PERIODS_BACK + 1, now())
                .await
                .unwrap_err(),
            HoursError::Invalid("back")
        );
    }

    /// An event at `north_m` metres north of the seeded sites (51.0, 4.0) with a location.
    async fn clock_at(
        pool: &PgPool,
        k: &Keys,
        s: &Seed,
        north_m: f64,
        zone: ZoneStatus,
        t: DateTime<Utc>,
    ) -> Uuid {
        time_event::append(
            pool,
            &k.0,
            time_event::NewEvent {
                person_id: s.emp_a,
                kind: EventKind::Start,
                server_ts: t,
                client_ts: None,
                site_id: Some(s.site_a),
                location: Some(domain::Fix {
                    point: domain::GeoPoint {
                        lat: 51.0 + north_m / 111_195.0,
                        lng: 4.0,
                    },
                    accuracy_m: 25.0,
                }),
                zone_status: zone,
                source: "personal",
            },
        )
        .await
        .unwrap()
        .id
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_flagged_registration_shows_where_it_happened(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let out = clock_at(&pool, &k, &s, 340.0, ZoneStatus::OutOfZone, at(2, 7, 0)).await;
        let inside = clock_at(&pool, &k, &s, 10.0, ZoneStatus::InZone, at(3, 7, 0)).await;

        let det = day_detail(&e, &s.mgr_a, s.emp_a, d(2), now())
            .await
            .unwrap();
        let hint = det
            .events
            .iter()
            .find(|ev| ev.id == out)
            .and_then(|ev| ev.location.clone())
            .unwrap();
        assert_eq!(hint.site_name, "School A");
        assert_eq!(hint.metres, 340);
        assert_eq!(hint.direction, Some(domain::Compass8::N));
        assert_eq!((hint.accuracy_m, hint.radius_m), (25, 120));

        let det = day_detail(&e, &s.admin, s.emp_a, d(3), now())
            .await
            .unwrap();
        let ev = det.events.iter().find(|ev| ev.id == inside).unwrap();
        assert!(ev.location.is_none() && !ev.location_purged);

        // The DTO carries no coordinates.
        let det = day_detail(&e, &s.hr, s.emp_a, d(2), now()).await.unwrap();
        let json = serde_json::to_string(&det).unwrap().to_lowercase();
        assert!(!json.contains("\"lat\"") && !json.contains("\"lng\""));
        assert!(!json.contains("51.00"));

        // Another site's manager gets nothing.
        assert_eq!(
            day_detail(&e, &s.mgr_b, s.emp_a, d(2), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );

        // After the purge: no hint, but flagged as purged.
        sqlx::query("UPDATE time_event SET location_enc = NULL WHERE id = $1")
            .bind(out)
            .execute(&pool)
            .await
            .unwrap();
        let det = day_detail(&e, &s.mgr_a, s.emp_a, d(2), now())
            .await
            .unwrap();
        let ev = det.events.iter().find(|ev| ev.id == out).unwrap();
        assert!(ev.location.is_none() && ev.location_purged);
        assert_eq!(
            det.location_retention_days,
            u32::try_from(settings::get_settings(&pool).await.unwrap().retention_days).unwrap()
        );
    }

    // --- steering groups ---

    /// Eva works at both schools; her default is group 1111 and school B has group 2222.
    async fn steered(pool: &PgPool, s: &Seed) -> (Uuid, Uuid) {
        let one = steering_group::create(pool, "1111", "Sturing Een")
            .await
            .unwrap();
        let two = steering_group::create(pool, "2222", "Sturing Twee")
            .await
            .unwrap();
        role::assign(pool, s.emp_a, Role::Employee, Some(s.site_b), None)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        steering_group::set_link(&mut conn, s.emp_a, None, Some(one.id), d(1), None)
            .await
            .unwrap();
        steering_group::set_link(&mut conn, s.emp_a, Some(s.site_b), Some(two.id), d(1), None)
            .await
            .unwrap();
        (one.id, two.id)
    }

    async fn day_groups(
        e: &StaffEnv<'_>,
        who: Uuid,
        from: u32,
        to: u32,
    ) -> BTreeMap<NaiveDate, (Option<Uuid>, Option<Uuid>)> {
        day_facts(e, BRU, &[who], d(from), d(to), now(), &DayFilters::all())
            .await
            .unwrap()
            .into_iter()
            .flat_map(|p| p.days)
            .map(|day| (day.date, (day.day_site, day.steering_group_id)))
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_belongs_to_the_group_of_the_site_of_its_first_effective_event(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, two) = steered(&pool, &s).await;
        set_contract(&e, &s.hr, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        let z = ZoneStatus::InZone;
        // Monday: first at B, then at A: the whole day goes to B's group.
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_b,
            EventKind::Start,
            at(2, 7, 0),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_b,
            EventKind::Stop,
            at(2, 10, 0),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(2, 11, 0),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Stop,
            at(2, 15, 0),
            z,
        )
        .await;
        // Tuesday: at A only; A has no own group, so the default.
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(3, 7, 0),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Stop,
            at(3, 15, 0),
            z,
        )
        .await;
        // Wednesday: nothing recorded, a contract day: the default.
        // Thursday: B first, then A; the first (and its stop) are voided afterwards, so A decides.
        let first = clock(
            &pool,
            &k,
            s.emp_a,
            s.site_b,
            EventKind::Start,
            at(5, 7, 0),
            z,
        )
        .await;
        let first_stop = clock(
            &pool,
            &k,
            s.emp_a,
            s.site_b,
            EventKind::Stop,
            at(5, 7, 5),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(5, 7, 10),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Stop,
            at(5, 15, 0),
            z,
        )
        .await;
        for event_id in [first, first_stop] {
            correct(
                &e,
                &s.hr,
                s.emp_a,
                d(5),
                CorrectionChangeDto::Void { event_id },
                REASON,
                now(),
            )
            .await
            .unwrap();
        }
        let days = day_groups(&e, s.emp_a, 2, 5).await;
        assert_eq!(days[&d(2)], (Some(s.site_b), Some(two)));
        assert_eq!(days[&d(3)], (Some(s.site_a), Some(one)));
        assert_eq!(days[&d(4)], (None, Some(one)));
        assert_eq!(days[&d(5)], (Some(s.site_a), Some(one)));

        // The overview shows the code and the name; Bob has no links and so no group.
        let out = hours(&e, &s.admin, d(2), d(5), None, None, now())
            .await
            .unwrap();
        let eva = out.people.iter().find(|p| p.person_id == s.emp_a).unwrap();
        let shown: Vec<_> = eva
            .days
            .iter()
            .map(|day| {
                (
                    day.steering_group_code.as_deref(),
                    day.steering_group_name.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (Some("2222"), Some("Sturing Twee")),
                (Some("1111"), Some("Sturing Een")),
                (Some("1111"), Some("Sturing Een")),
                (Some("1111"), Some("Sturing Een")),
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_later_link_does_not_rewrite_earlier_days_and_a_back_dated_one_does(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, two) = steered(&pool, &s).await;
        let z = ZoneStatus::InZone;
        for (day, site) in [(2, s.site_a), (4, s.site_a)] {
            clock(&pool, &k, s.emp_a, site, EventKind::Start, at(day, 7, 0), z).await;
            clock(&pool, &k, s.emp_a, site, EventKind::Stop, at(day, 15, 0), z).await;
        }
        let mut conn = pool.acquire().await.unwrap();
        // From Wednesday on school A belongs to group 2222.
        steering_group::set_link(&mut conn, s.emp_a, Some(s.site_a), Some(two), d(4), None)
            .await
            .unwrap();
        let days = day_groups(&e, s.emp_a, 2, 4).await;
        assert_eq!(days[&d(2)].1, Some(one));
        assert_eq!(days[&d(4)].1, Some(two));
        // A link back-dated to Monday moves Monday as well: the days are computed, not stored.
        steering_group::set_link(&mut conn, s.emp_a, Some(s.site_a), Some(two), d(2), None)
            .await
            .unwrap();
        let days = day_groups(&e, s.emp_a, 2, 4).await;
        assert_eq!(days[&d(2)].1, Some(two));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_group_of_a_day_does_not_depend_on_the_sites_a_key_may_see(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (_, two) = steered(&pool, &s).await;
        let z = ZoneStatus::InZone;
        // First at B (group 2222), then at A.
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_b,
            EventKind::Start,
            at(2, 7, 0),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_b,
            EventKind::Stop,
            at(2, 10, 0),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Start,
            at(2, 11, 0),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_a,
            s.site_a,
            EventKind::Stop,
            at(2, 15, 0),
            z,
        )
        .await;
        let people = person::list_people_for_sites(&pool, &k.0, &[s.site_a])
            .await
            .unwrap();
        let only_a = [s.site_a];
        let out = hours_of_sites(
            &e,
            BRU,
            people,
            d(2),
            d(2),
            now(),
            &DayFilters::events(Some(&only_a)),
        )
        .await
        .unwrap();
        let day = &out.people[0].days[0];
        // Only the hours at A are visible, but the day still belongs to B's group.
        assert_eq!(day.worked_minutes, 240);
        assert_eq!(day.steering_group_code.as_deref(), Some("2222"));
        let facts = day_facts(
            &e,
            BRU,
            &[s.emp_a],
            d(2),
            d(2),
            now(),
            &DayFilters::events(Some(&only_a)),
        )
        .await
        .unwrap();
        assert_eq!(facts[0].days[0].day_site, Some(s.site_b));
        assert_eq!(facts[0].days[0].steering_group_id, Some(two));
    }

    // --- reach through a steering group or a work site ---

    struct Reachers {
        site_c: Uuid,
        g1: Uuid,
        g2: Uuid,
        /// A manager of school C who is responsible for steering group 2.
        gm: StaffScope,
    }

    async fn reachers(pool: &PgPool, k: &Keys) -> Reachers {
        let site_c = site::create_site(pool, &k.0, &site_input("School C"))
            .await
            .unwrap()
            .id;
        let g1 = steering_group::create(pool, "1111", "Sturing Een")
            .await
            .unwrap()
            .id;
        let g2 = steering_group::create(pool, "2222", "Sturing Twee")
            .await
            .unwrap()
            .id;
        let id = mk_person(pool, k, "Gert Groep", Role::Manager, Some(site_c)).await;
        let mut conn = pool.acquire().await.unwrap();
        steering_group::set_managed(&mut conn, id, &[g2], None)
            .await
            .unwrap();
        let mut gm = scope(pool, id).await;
        gm.steering_group_ids = steering_group::managed_by(pool, id).await.unwrap();
        Reachers { site_c, g1, g2, gm }
    }

    async fn link(pool: &PgPool, who: Uuid, site: Option<Uuid>, group: Uuid, day: u32) {
        let mut conn = pool.acquire().await.unwrap();
        steering_group::set_link(&mut conn, who, site, Some(group), d(day), None)
            .await
            .unwrap();
    }

    async fn work(
        pool: &PgPool,
        k: &Keys,
        who: Uuid,
        site: Uuid,
        day: u32,
        from: u32,
        to: u32,
    ) -> Uuid {
        let z = ZoneStatus::InZone;
        let start = clock(pool, k, who, site, EventKind::Start, at(day, from, 0), z).await;
        clock(pool, k, who, site, EventKind::Stop, at(day, to, 0), z).await;
        start
    }

    fn dates(out: &HoursDto, who: Uuid) -> Vec<NaiveDate> {
        out.people
            .iter()
            .find(|p| p.person_id == who)
            .map(|p| p.days.iter().map(|day| day.date).collect())
            .unwrap_or_default()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_group_manager_reaches_and_corrects_a_person_of_the_group_at_another_school(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        link(&pool, s.emp_a, None, f.g1, 1).await;
        let start = work(&pool, &k, s.emp_b, s.site_b, 2, 7, 11).await;
        work(&pool, &k, s.emp_a, s.site_a, 2, 7, 11).await;
        // Bob (school B, group 2) is in the overview of the manager of group 2 at school C; Eva
        // (school A, group 1) is not.
        let out = hours(&e, &f.gm, d(2), d(3), None, None, now())
            .await
            .unwrap();
        assert_eq!(dates(&out, s.emp_b), vec![d(2)]);
        assert!(out.people.iter().all(|p| p.person_id != s.emp_a));
        let one = hours(&e, &f.gm, d(2), d(3), None, Some(s.emp_b), now())
            .await
            .unwrap();
        assert_eq!(dates(&one, s.emp_b), vec![d(2)]);
        assert_eq!(
            hours(&e, &f.gm, d(2), d(3), None, Some(s.emp_a), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        // The person panel gives the schedule right on Bob, no identity right, none on Eva.
        let people = staff::people(&e, &f.gm, None, None, now()).await.unwrap();
        let row = people.iter().find(|p| p.id == s.emp_b).unwrap();
        assert!(row.can_schedule && !row.can_manage && !row.site_reach);
        assert!(people.iter().all(|p| p.id != s.emp_a));
        // The day can be corrected and the schedule changed; no identity action is allowed.
        let void = CorrectionChangeDto::Void { event_id: start };
        correct(&e, &f.gm, s.emp_b, d(2), void, REASON, now())
            .await
            .unwrap();
        person_contract(&e, &f.gm, s.emp_b).await.unwrap();
        set_contract(&e, &f.gm, s.emp_b, [456, 0, 0, 0, 0, 0, 0], [None; 7])
            .await
            .unwrap();
        let fresh = crate::server::session::Reauth::new(Some(now()), now());
        assert_eq!(
            staff::set_person_active(&e, &f.gm, s.emp_b, false)
                .await
                .unwrap_err(),
            staff::StaffError::Forbidden
        );
        assert_eq!(
            staff::start_enrollment(&e, &f.gm, s.emp_b, fresh)
                .await
                .unwrap_err(),
            staff::StaffError::Forbidden
        );
        assert_eq!(
            staff::revoke_devices(&e, &f.gm, s.emp_b, fresh)
                .await
                .unwrap_err(),
            staff::StaffError::Forbidden
        );
        assert_eq!(
            staff::delete_person(&e, &f.gm, s.emp_b, fresh).await,
            Err(staff::StaffError::Forbidden)
        );
        assert_eq!(
            staff::set_person_sites(&e, &f.gm, s.emp_b, vec![f.site_c])
                .await
                .unwrap_err(),
            staff::StaffError::Forbidden
        );
        assert_eq!(
            set_payroll_number(&e, &f.gm, s.emp_b, Some("123"))
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        let eva = day_detail(&e, &s.admin, s.emp_a, d(2), now())
            .await
            .unwrap();
        let void = CorrectionChangeDto::Void {
            event_id: eva.effective[0].key,
        };
        assert_eq!(
            day_detail(&e, &f.gm, s.emp_a, d(2), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        assert_eq!(
            correct(&e, &f.gm, s.emp_a, d(2), void, REASON, now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        assert_eq!(
            set_contract(&e, &f.gm, s.emp_a, [456; 7], [None; 7])
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        // Bob moves to group 1 from day 5: a period after that no longer reaches the person, and
        // neither does today.
        link(&pool, s.emp_b, None, f.g1, 5).await;
        let later = hours(&e, &f.gm, d(6), d(8), None, None, now())
            .await
            .unwrap();
        assert!(dates(&later, s.emp_b).is_empty());
        assert_eq!(
            set_contract(&e, &f.gm, s.emp_b, [456; 7], [None; 7])
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        // The overview of an earlier period still has him.
        let before = hours(&e, &f.gm, d(2), d(8), None, None, now())
            .await
            .unwrap();
        assert!(before.people.iter().any(|p| p.person_id == s.emp_b));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_group_never_reaches_a_manager_hr_or_admin_person(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        let others = [s.mgr_a.person_id, s.hr.person_id, s.admin.person_id];
        for who in others {
            link(&pool, who, None, f.g2, 1).await;
        }
        for how in [GroupReach::Days(d(2), d(3)), GroupReach::Whole(d(3))] {
            assert!(group_reach_ids(&e, &f.gm, how).await.unwrap().is_empty());
        }
        for who in others {
            assert_eq!(
                set_contract(&e, &f.gm, who, [456; 7], [None; 7])
                    .await
                    .unwrap_err(),
                HoursError::Forbidden
            );
            assert_eq!(
                person_contract(&e, &f.gm, who).await.unwrap_err(),
                HoursError::Forbidden
            );
        }
        // Not day-only either: no day, no overview of the person, not in the group overview.
        for who in others {
            assert_eq!(
                day_detail(&e, &f.gm, who, d(2), now()).await.unwrap_err(),
                HoursError::Forbidden
            );
            assert_eq!(
                hours(&e, &f.gm, d(2), d(3), None, Some(who), now())
                    .await
                    .unwrap_err(),
                HoursError::Forbidden
            );
        }
        let group = hours_steering_group(&e, &f.gm, d(2), d(3), f.g2, now())
            .await
            .unwrap();
        assert!(group.people.iter().all(|p| !others.contains(&p.person_id)));
        let people = staff::people(&e, &f.gm, None, None, now()).await.unwrap();
        assert!(
            people
                .iter()
                .all(|p| !others.contains(&p.id) || (!p.can_schedule && !p.can_manage))
        );
        let out = hours_of_people(&e, &f.gm, d(2), d(8), None, now())
            .await
            .unwrap();
        assert!(out.people.iter().all(|p| !others.contains(&p.person_id)));
        let today = staff::today_overview(&e, &f.gm, None, now()).await.unwrap();
        assert_eq!(today, crate::api::staff::TodayOverviewDto::default());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_group_manager_does_not_get_the_payroll_number_or_type(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        set_payroll_number(&e, &s.hr, s.emp_b, Some("123"))
            .await
            .unwrap();
        let seen = person_contract(&e, &f.gm, s.emp_b).await.unwrap();
        assert!(seen.payroll_number.is_none() && seen.contract_type_id.is_none());
        let hr = person_contract(&e, &s.hr, s.emp_b).await.unwrap();
        assert!(hr.payroll_number.is_some());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_follow_up_of_a_group_has_only_the_days_of_the_membership(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        // Bob: group 1 until day 2, group 2 on days 3 to 5, group 1 again from day 6.
        link(&pool, s.emp_b, None, f.g1, 1).await;
        link(&pool, s.emp_b, None, f.g2, 3).await;
        link(&pool, s.emp_b, None, f.g1, 6).await;
        for day in [2, 4, 7] {
            work(&pool, &k, s.emp_b, s.site_b, day, 7, 11).await;
        }
        let out = hours_of_people(&e, &f.gm, d(2), d(8), None, now())
            .await
            .unwrap();
        assert_eq!(dates(&out, s.emp_b), vec![d(4)]);
        // The people of the manager's own school still have every day.
        let all = hours_of_people(&e, &s.mgr_b, d(2), d(8), None, now())
            .await
            .unwrap();
        assert_eq!(dates(&all, s.emp_b), vec![d(2), d(4), d(7)]);
        // A period entirely outside the membership lists nobody.
        let later = hours_of_people(&e, &f.gm, d(6), d(8), None, now())
            .await
            .unwrap();
        assert!(later.people.iter().all(|p| p.person_id != s.emp_b));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_site_link_does_not_make_the_whole_person_the_group_managers(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        staff::set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_a, s.site_b])
            .await
            .unwrap();
        // School A is group 2, the default (so school B) is group 1.
        link(&pool, s.emp_a, Some(s.site_a), f.g2, 1).await;
        link(&pool, s.emp_a, None, f.g1, 1).await;
        work(&pool, &k, s.emp_a, s.site_a, 2, 7, 11).await;
        work(&pool, &k, s.emp_a, s.site_b, 3, 7, 11).await;
        let people = staff::people(&e, &f.gm, None, None, now()).await.unwrap();
        assert!(people.iter().all(|p| p.id != s.emp_a || !p.can_schedule));
        assert_eq!(
            set_contract(&e, &f.gm, s.emp_a, [456; 7], [None; 7])
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        // The day at school A is group 2's, the day at school B is not.
        day_detail(&e, &f.gm, s.emp_a, d(2), now()).await.unwrap();
        assert_eq!(
            day_detail(&e, &f.gm, s.emp_a, d(3), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        let det = day_detail(&e, &s.admin, s.emp_a, d(3), now())
            .await
            .unwrap();
        let void = CorrectionChangeDto::Void {
            event_id: det.effective[0].key,
        };
        assert_eq!(
            correct(&e, &f.gm, s.emp_a, d(3), void, REASON, now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_schedule_change_uses_the_groups_the_manager_has_now(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        // The request was authenticated with the groups of before.
        let stale = f.gm.clone();
        let mut conn = pool.acquire().await.unwrap();
        steering_group::set_managed(&mut conn, stale.person_id, &[], None)
            .await
            .unwrap();
        assert_eq!(
            set_contract(&e, &stale, s.emp_b, [456; 7], [None; 7])
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_and_admins_read_the_contract_of_anyone(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        for who in [s.admin.person_id, s.hr.person_id, s.emp_a] {
            person_contract(&e, &s.hr, who).await.unwrap();
            person_contract(&e, &s.admin, who).await.unwrap();
        }
        assert_eq!(
            person_contract(&e, &s.hr, Uuid::new_v4())
                .await
                .unwrap_err(),
            HoursError::NotFound
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_future_or_former_group_member_is_reached_by_the_day_only(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        // Today is 10 March. Eva joins group 2 on the 15th; Bob was in it until the 4th.
        link(&pool, s.emp_a, None, f.g2, 15).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        link(&pool, s.emp_b, None, f.g1, 5).await;
        for day in [16, 10] {
            assert_eq!(
                day_detail(&e, &f.gm, s.emp_a, d(day), now())
                    .await
                    .unwrap_err(),
                HoursError::Forbidden
            );
        }
        let start = work(&pool, &k, s.emp_b, s.site_b, 2, 7, 11).await;
        store::repo::clock_note::add(&pool, &k.0, start, s.emp_b, "privé uitleg")
            .await
            .unwrap();
        let det = day_detail(&e, &f.gm, s.emp_b, d(2), now()).await.unwrap();
        assert!(
            det.events
                .iter()
                .all(|ev| ev.note.is_none() && ev.location.is_none())
        );
        assert_eq!(
            day_detail(&e, &f.gm, s.emp_b, d(11), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_correction_uses_the_groups_the_manager_has_now(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        let start = work(&pool, &k, s.emp_b, s.site_b, 2, 7, 11).await;
        let stale = f.gm.clone();
        let mut conn = pool.acquire().await.unwrap();
        steering_group::set_managed(&mut conn, stale.person_id, &[], None)
            .await
            .unwrap();
        assert_eq!(
            day_detail(&e, &stale, s.emp_b, d(2), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        let void = CorrectionChangeDto::Void { event_id: start };
        assert_eq!(
            correct(&e, &stale, s.emp_b, d(2), void, REASON, now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_badge_counts_the_people_of_vandaag_including_the_group(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        follow_up_seed(&pool, &k, &s).await;
        link(&pool, s.emp_a, None, f.g2, 1).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        // An inactive member counts in neither.
        staff::set_person_active(&e, &s.admin, s.emp_a, false)
            .await
            .unwrap();
        for scope in [&f.gm, &s.mgr_b, &s.admin] {
            let overview = staff::today_overview(&e, scope, None, now()).await.unwrap();
            let badge = staff::today_signal_count(&e, scope, now()).await.unwrap();
            assert_eq!(badge, overview.signals);
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_never_reaches_themselves_through_their_group(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        let me = f.gm.person_id;
        link(&pool, me, None, f.g2, 1).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        let reached = group_reach_ids(&e, &f.gm, GroupReach::Days(d(2), d(3)))
            .await
            .unwrap();
        assert_eq!(reached, vec![s.emp_b]);
        assert_eq!(
            staff::set_person_active(&e, &f.gm, me, true)
                .await
                .unwrap_err(),
            staff::StaffError::Forbidden
        );
        let people = staff::people(&e, &f.gm, None, None, now()).await.unwrap();
        let row = people.iter().find(|p| p.id == me).unwrap();
        assert!(!row.can_manage && !row.can_schedule);
        assert_eq!(
            set_contract(&e, &f.gm, me, [456; 7], [None; 7])
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_group_manager_checks_only_the_days_of_their_group(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        link(&pool, s.emp_a, None, f.g1, 1).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        link(&pool, s.emp_b, None, f.g1, 3).await;
        work(&pool, &k, s.emp_a, s.site_a, 2, 7, 11).await;
        work(&pool, &k, s.emp_b, s.site_b, 2, 7, 11).await;
        work(&pool, &k, s.emp_b, s.site_b, 3, 7, 11).await;

        // The "all" view: Bob's day of group 2, nothing of Eva, nothing of Bob's later group 1.
        let out = hours(&e, &f.gm, d(2), d(3), None, None, now())
            .await
            .unwrap();
        assert_eq!(out.people.len(), 1);
        assert_eq!(dates(&out, s.emp_b), vec![d(2)]);
        // A site view never adds the days of a group; the person view shows the same days.
        let at_c = hours(&e, &f.gm, d(2), d(3), Some(f.site_c), None, now())
            .await
            .unwrap();
        assert!(at_c.people.is_empty());
        let one = hours(&e, &f.gm, d(2), d(3), None, Some(s.emp_b), now())
            .await
            .unwrap();
        assert_eq!(dates(&one, s.emp_b), vec![d(2)]);
        assert_eq!(
            hours(&e, &f.gm, d(2), d(3), None, Some(s.emp_a), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        // The group overview.
        let g2 = hours_steering_group(&e, &f.gm, d(2), d(3), f.g2, now())
            .await
            .unwrap();
        assert_eq!(dates(&g2, s.emp_b), vec![d(2)]);
        assert_eq!(g2.waiting_sites, vec!["School B".to_string()]);
        for other in [f.g1, Uuid::new_v4()] {
            assert_eq!(
                hours_steering_group(&e, &f.gm, d(2), d(3), other, now())
                    .await
                    .unwrap_err(),
                HoursError::Forbidden
            );
        }
        let g1 = hours_steering_group(&e, &s.admin, d(2), d(3), f.g1, now())
            .await
            .unwrap();
        assert_eq!(dates(&g1, s.emp_a), vec![d(2)]);
        assert_eq!(dates(&g1, s.emp_b), vec![d(3)]);
        assert_eq!(
            hours_steering_group(&e, &s.admin, d(2), d(3), Uuid::new_v4(), now())
                .await
                .unwrap_err(),
            HoursError::NotFound
        );

        // The day: allowed in the group, refused elsewhere, like an unknown person. The group
        // of that very day decides, also for Bob on day 3 (group 1 then).
        let det = day_detail(&e, &f.gm, s.emp_b, d(2), now()).await.unwrap();
        let first = det.effective[0].key;
        for (who, day) in [(s.emp_b, 3), (s.emp_a, 2), (Uuid::new_v4(), 2)] {
            assert_eq!(
                day_detail(&e, &f.gm, who, d(day), now()).await.unwrap_err(),
                HoursError::Forbidden
            );
            assert_eq!(
                correct(
                    &e,
                    &f.gm,
                    who,
                    d(day),
                    CorrectionChangeDto::Void { event_id: first },
                    REASON,
                    now()
                )
                .await
                .unwrap_err(),
                HoursError::Forbidden
            );
        }
        correct(
            &e,
            &f.gm,
            s.emp_b,
            d(2),
            CorrectionChangeDto::Void { event_id: first },
            REASON,
            now(),
        )
        .await
        .unwrap();
        assert!(audit_dump(&pool).await.contains("correction.created"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_correction_that_moves_the_day_out_of_reach_is_refused(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        // Bob's own school (B) is in group 1: only his days that start at school A belong to
        // group 2, so the group manager reaches single days, not the person.
        link(&pool, s.emp_b, Some(s.site_a), f.g2, 1).await;
        link(&pool, s.emp_b, Some(s.site_b), f.g1, 1).await;
        let z = ZoneStatus::InZone;
        let first = clock(
            &pool,
            &k,
            s.emp_b,
            s.site_a,
            EventKind::Start,
            at(2, 7, 0),
            z,
        )
        .await;
        clock(
            &pool,
            &k,
            s.emp_b,
            s.site_b,
            EventKind::Start,
            at(2, 7, 30),
            z,
        )
        .await;
        let stop = clock(
            &pool,
            &k,
            s.emp_b,
            s.site_b,
            EventKind::Stop,
            at(2, 12, 0),
            z,
        )
        .await;
        // The day starts at site A: group 2. Voiding the first start makes it a day of group 1.
        let void = CorrectionChangeDto::Void { event_id: first };
        assert_eq!(
            correct(&e, &f.gm, s.emp_b, d(2), void, REASON, now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        let det = day_detail(&e, &s.admin, s.emp_b, d(2), now())
            .await
            .unwrap();
        assert!(det.corrections.is_empty(), "nothing is written");
        // A correction that keeps the day in the group is fine.
        let replace = CorrectionChangeDto::Replace {
            event_id: stop,
            new_time: at(2, 12, 30).timestamp_millis(),
        };
        correct(&e, &f.gm, s.emp_b, d(2), replace, REASON, now())
            .await
            .unwrap();
        // The manager of school B reaches the person, so the same void is theirs to make.
        let void = CorrectionChangeDto::Void { event_id: first };
        correct(&e, &s.mgr_b, s.emp_b, d(2), void, REASON, now())
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_only_group_reach_gives_no_identity_contract_or_message_rights(pool: PgPool) {
        use crate::api::messages::AudienceDto;
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        // Bob's own school has no group: only the day he works at school A is group 2's.
        link(&pool, s.emp_b, Some(s.site_a), f.g2, 1).await;
        work(&pool, &k, s.emp_b, s.site_a, 2, 7, 11).await;
        work(&pool, &k, s.emp_b, s.site_a, 10, 7, 11).await;
        let gm = &f.gm;
        let unknown = Uuid::new_v4();
        for who in [s.emp_b, unknown] {
            assert_eq!(
                staff::set_person_active(&e, gm, who, true)
                    .await
                    .unwrap_err(),
                staff::StaffError::Forbidden
            );
            assert_eq!(
                staff::devices(&e, gm, who).await.unwrap_err(),
                staff::StaffError::Forbidden
            );
            assert_eq!(
                staff::set_person_sites(&e, gm, who, vec![f.site_c])
                    .await
                    .unwrap_err(),
                staff::StaffError::Forbidden
            );
            assert_eq!(
                crate::server::messages::send(
                    &e,
                    gm,
                    AudienceDto::Person { person_id: who },
                    "hallo"
                )
                .await,
                Err(crate::server::messages::MessageError::Forbidden)
            );
            let fresh = crate::server::session::Reauth::new(Some(now()), now());
            assert_eq!(
                staff::delete_person(&e, gm, who, fresh).await,
                Err(staff::StaffError::Forbidden)
            );
            assert_eq!(
                staff::start_enrollment(&e, gm, who, fresh)
                    .await
                    .unwrap_err(),
                staff::StaffError::Forbidden
            );
            assert_eq!(
                staff::set_person_role(
                    &e,
                    gm,
                    who,
                    crate::api::staff::RoleDto::Employee,
                    Vec::new()
                )
                .await,
                Err(staff::StaffError::Forbidden)
            );
            assert_eq!(
                crate::server::steering_groups::set_person_steering_group(
                    &e,
                    gm,
                    who,
                    None,
                    Some(f.g2),
                    None,
                    now()
                )
                .await,
                Err(staff::StaffError::Forbidden)
            );
            assert_eq!(
                crate::server::steering_groups::person_links(&e, gm, who, now())
                    .await
                    .unwrap_err(),
                staff::StaffError::Forbidden
            );
            assert_eq!(
                person_contract(&e, gm, who).await.unwrap_err(),
                HoursError::Forbidden
            );
        }
        assert_eq!(
            set_contract(&e, gm, s.emp_b, [456; 7], [None; 7])
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        assert_eq!(
            set_payroll_number(&e, gm, s.emp_b, Some("123"))
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        // The site manager of the person may.
        staff::set_person_active(&e, &s.mgr_b, s.emp_b, true)
            .await
            .unwrap();
        // The person panel lists the person (today's day is group 2's) read only, without any
        // right on them.
        let people = staff::people(&e, gm, None, None, now()).await.unwrap();
        let row = people.iter().find(|p| p.id == s.emp_b).unwrap();
        assert!(!row.can_manage && !row.can_schedule && !row.site_reach);
        assert!(people.iter().all(|p| p.id != s.emp_a));
        // Only the group the manager is responsible for may filter.
        let filtered = staff::people(&e, gm, None, Some(f.g2), now())
            .await
            .unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(
            staff::people(&e, gm, None, Some(f.g1), now())
                .await
                .unwrap_err(),
            staff::StaffError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn follow_up_and_today_include_the_people_of_the_group(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        follow_up_seed(&pool, &k, &s).await;
        link(&pool, s.emp_a, None, f.g2, 1).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        // The group manager (school C) follows up both people of group 2, like the admin does.
        let all = follow_up(&e, &s.admin, None, 0, now()).await.unwrap();
        let out = follow_up(&e, &f.gm, None, 0, now()).await.unwrap();
        assert_eq!((&out.over, &out.under), (&all.over, &all.under));
        assert!(row_of(&out.over, s.emp_a).is_some());
        assert!(row_of(&out.under, s.emp_b).is_some());
        // A view of one school stays with that school.
        let at_c = follow_up(&e, &f.gm, Some(f.site_c), 0, now())
            .await
            .unwrap();
        assert!(at_c.over.is_empty() && at_c.under.is_empty());
        // The follow-up of the site manager is as before.
        let out = follow_up(&e, &s.mgr_b, None, 0, now()).await.unwrap();
        assert!(row_of(&out.under, s.emp_b).is_some());
        assert!(row_of(&out.over, s.emp_a).is_none() && row_of(&out.under, s.emp_a).is_none());
        // Vandaag counts the same people as for the admin.
        let today = staff::today_overview(&e, &f.gm, None, now()).await.unwrap();
        let all = staff::today_overview(&e, &s.admin, None, now())
            .await
            .unwrap();
        assert_eq!(today, all);
        let at_c = staff::today_overview(&e, &f.gm, Some(f.site_c), now())
            .await
            .unwrap();
        assert_eq!(at_c, crate::api::staff::TodayOverviewDto::default());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_work_site_reaches_the_days_worked_there_after_the_link_is_removed(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Eva works at both schools.
        staff::set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_a, s.site_b])
            .await
            .unwrap();
        work(&pool, &k, s.emp_a, s.site_a, 2, 7, 11).await;
        work(&pool, &k, s.emp_a, s.site_b, 3, 7, 11).await;
        assert_eq!(
            dates(
                &hours(&e, &s.mgr_b, d(2), d(3), None, None, now())
                    .await
                    .unwrap(),
                s.emp_a
            ),
            vec![d(2), d(3)]
        );
        // The link with school B ends: school B's manager keeps the day at B, not the day at A.
        staff::set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_a])
            .await
            .unwrap();
        let mgr_b = scope(&pool, s.mgr_b.person_id).await;
        let out = hours(&e, &mgr_b, d(2), d(3), None, None, now())
            .await
            .unwrap();
        assert_eq!(dates(&out, s.emp_a), vec![d(3)]);
        let at_b = hours(&e, &mgr_b, d(2), d(3), Some(s.site_b), None, now())
            .await
            .unwrap();
        assert_eq!(dates(&at_b, s.emp_a), vec![d(3)]);
        let one = hours(&e, &mgr_b, d(2), d(3), None, Some(s.emp_a), now())
            .await
            .unwrap();
        assert_eq!(dates(&one, s.emp_a), vec![d(3)]);
        let det = day_detail(&e, &mgr_b, s.emp_a, d(3), now()).await.unwrap();
        let void = CorrectionChangeDto::Void {
            event_id: det.effective[0].key,
        };
        correct(&e, &mgr_b, s.emp_a, d(3), void, REASON, now())
            .await
            .unwrap();
        let det = day_detail(&e, &s.admin, s.emp_a, d(2), now())
            .await
            .unwrap();
        let void = CorrectionChangeDto::Void {
            event_id: det.effective[0].key,
        };
        assert_eq!(
            day_detail(&e, &mgr_b, s.emp_a, d(2), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        assert_eq!(
            correct(&e, &mgr_b, s.emp_a, d(2), void, REASON, now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
        // Identity actions stay with the site of the link.
        assert_eq!(
            staff::set_person_active(&e, &mgr_b, s.emp_a, true)
                .await
                .unwrap_err(),
            staff::StaffError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_all_view_has_no_duplicates_and_the_groups_add_up_to_all_days(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        link(&pool, s.emp_a, None, f.g1, 1).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        work(&pool, &k, s.emp_a, s.site_a, 2, 7, 11).await;
        work(&pool, &k, s.emp_a, s.site_b, 3, 7, 12).await;
        work(&pool, &k, s.emp_b, s.site_b, 2, 7, 15).await;
        // Mia manages school A and both groups: Eva is reached three ways, Bob by his group.
        let mut mia = s.mgr_a.clone();
        mia.steering_group_ids = vec![f.g1, f.g2];
        let out = hours(&e, &mia, d(2), d(3), None, None, now())
            .await
            .unwrap();
        let mut ids: Vec<Uuid> = out.people.iter().map(|p| p.person_id).collect();
        ids.sort();
        let mut want = vec![s.emp_a, s.emp_b];
        want.sort();
        assert_eq!(ids, want);
        assert_eq!(dates(&out, s.emp_a), vec![d(2), d(3)]);
        let all = hours(&e, &s.admin, d(2), d(3), None, None, now())
            .await
            .unwrap();
        let worked = |h: &HoursDto| h.people.iter().map(|p| p.worked_minutes).sum::<u32>();
        let g1 = hours_steering_group(&e, &s.admin, d(2), d(3), f.g1, now())
            .await
            .unwrap();
        let g2 = hours_steering_group(&e, &s.admin, d(2), d(3), f.g2, now())
            .await
            .unwrap();
        assert_eq!(worked(&g1) + worked(&g2), worked(&all));
        assert_eq!(worked(&out), worked(&all));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn managed_steering_groups_follow_the_rules_and_the_role(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        let mia = s.mgr_a.person_id;
        staff::set_managed_steering_groups(&e, &s.hr, mia, vec![f.g1, f.g2, f.g1])
            .await
            .unwrap();
        assert_eq!(
            steering_group::managed_by(&pool, mia).await.unwrap().len(),
            2
        );
        // The next request sees them; a group in use cannot be deleted.
        let fresh = crate::server::auth::staff_scope_of(
            &pool,
            &crate::server::session::SessionUser {
                person_id: mia,
                kind: crate::server::session::SessionKind::Staff,
                authenticated_at: now(),
                passkey_id: Uuid::nil(),
                impersonated_by: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(fresh.steering_group_ids.len(), 2);
        assert_eq!(
            crate::server::steering_groups::delete_group(&e, &s.admin, f.g1)
                .await
                .unwrap_err(),
            staff::StaffError::Conflict("in_use")
        );
        // Removing one is audited with ids; an unchanged set writes nothing more.
        staff::set_managed_steering_groups(&e, &s.admin, mia, vec![f.g2])
            .await
            .unwrap();
        let count = audit_dump(&pool)
            .await
            .matches("steering_groups_managed_changed")
            .count();
        staff::set_managed_steering_groups(&e, &s.admin, mia, vec![f.g2])
            .await
            .unwrap();
        let dump = audit_dump(&pool).await;
        assert_eq!(
            dump.matches("steering_groups_managed_changed").count(),
            count
        );
        assert!(
            dump.contains(&format!("added:{}", f.g1))
                && dump.contains(&format!("removed:{}", f.g1))
        );
        assert!(!dump.contains("Mia") && !dump.contains("Sturing"));
        // Refused: managers, employees, admins for HR, unknown and inactive groups.
        use staff::StaffError as E;
        assert_eq!(
            staff::set_managed_steering_groups(&e, &s.mgr_a, mia, vec![]).await,
            Err(E::Forbidden)
        );
        assert_eq!(
            staff::set_managed_steering_groups(&e, &s.hr, s.emp_a, vec![f.g1]).await,
            Err(E::Invalid("role"))
        );
        assert_eq!(
            staff::set_managed_steering_groups(&e, &s.hr, s.admin.person_id, vec![f.g1]).await,
            Err(E::Forbidden)
        );
        assert_eq!(
            staff::set_managed_steering_groups(&e, &s.hr, mia, vec![Uuid::new_v4()]).await,
            Err(E::NotFound)
        );
        let off = steering_group::create(&pool, "3333", "Sturing Drie")
            .await
            .unwrap()
            .id;
        steering_group::set_active(&pool, off, false).await.unwrap();
        assert_eq!(
            staff::set_managed_steering_groups(&e, &s.hr, mia, vec![f.g2, off]).await,
            Err(E::Conflict("inactive"))
        );
        // Losing the manager role takes the groups with it, in the same change.
        staff::set_person_role(
            &e,
            &s.admin,
            mia,
            crate::api::staff::RoleDto::Employee,
            Vec::new(),
        )
        .await
        .unwrap();
        assert!(
            steering_group::managed_by(&pool, mia)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            audit_dump(&pool)
                .await
                .contains(&format!("removed_managed_group:{}", f.g2))
        );
        assert!(role::scope_from_roles(mia, &role::roles_of(&pool, mia).await.unwrap()).is_none());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_misses_a_group_only_from_the_first_link_and_when_no_link_is_in_force(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let one = steering_group::create(&pool, "1111", "Sturing Een")
            .await
            .unwrap()
            .id;
        let z = ZoneStatus::InZone;
        for (who, site, day) in [
            (s.emp_a, s.site_a, 2),
            (s.emp_a, s.site_a, 5),
            (s.emp_b, s.site_b, 4),
        ] {
            clock(&pool, &k, who, site, EventKind::Start, at(day, 7, 0), z).await;
            clock(&pool, &k, who, site, EventKind::Stop, at(day, 15, 0), z).await;
        }
        let state = |out: &[PersonDays], who: Uuid, day: u32| {
            let found = out
                .iter()
                .find(|p| p.person_id == who)
                .and_then(|p| p.days.iter().find(|x| x.date == d(day)))
                .map(|x| (x.steering_applies, x.steering_missing, x.steering_group_id));
            found.unwrap()
        };
        let facts = |ids: Vec<Uuid>| {
            let e = &e;
            async move {
                day_facts(e, BRU, &ids, d(1), d(7), now(), &DayFilters::all())
                    .await
                    .unwrap()
            }
        };
        // No link anywhere: the system is not in use, nothing is missing.
        let out = facts(vec![s.emp_a, s.emp_b]).await;
        assert_eq!(state(&out, s.emp_a, 2), (false, false, None));
        // Eva's group starts on the 3rd: that is the first day of the system for everybody.
        let mut conn = pool.acquire().await.unwrap();
        steering_group::set_link(&mut conn, s.emp_a, None, Some(one), d(3), None)
            .await
            .unwrap();
        let out = facts(vec![s.emp_a, s.emp_b]).await;
        assert_eq!(
            state(&out, s.emp_a, 2),
            (false, false, None),
            "before the first link"
        );
        assert_eq!(state(&out, s.emp_a, 5), (true, false, Some(one)));
        assert_eq!(
            state(&out, s.emp_b, 4),
            (true, true, None),
            "nobody said anything"
        );
        // A link that says "none" is something said: not missing, just without a group.
        steering_group::set_link(&mut conn, s.emp_a, None, None, d(5), None)
            .await
            .unwrap();
        steering_group::set_link(&mut conn, s.emp_b, None, None, d(4), None)
            .await
            .unwrap();
        let out = facts(vec![s.emp_a, s.emp_b]).await;
        assert_eq!(state(&out, s.emp_a, 5), (true, false, None));
        assert_eq!(state(&out, s.emp_b, 4), (true, false, None));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_is_not_reached_through_a_group_for_their_own_day(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        let me = f.gm.person_id;
        link(&pool, me, None, f.g2, 1).await;
        // One day worked at school B (the group does not reach a manager), one at school C (the
        // own site shows the day, but nobody corrects their own).
        let at_b = work(&pool, &k, me, s.site_b, 2, 7, 11).await;
        let at_c = work(&pool, &k, me, f.site_c, 3, 7, 11).await;
        let void = |event_id| CorrectionChangeDto::Void { event_id };
        assert_eq!(
            day_detail(&e, &f.gm, me, d(2), now()).await.unwrap_err(),
            HoursError::Forbidden
        );
        day_detail(&e, &f.gm, me, d(3), now()).await.unwrap();
        for (day, event_id) in [(2, at_b), (3, at_c)] {
            assert_eq!(
                correct(&e, &f.gm, me, d(day), void(event_id), REASON, now())
                    .await
                    .unwrap_err(),
                HoursError::Forbidden
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_only_reach_shows_no_note_or_place_of_another_schools_event(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        link(&pool, s.emp_b, Some(s.site_a), f.g2, 1).await;
        let start = work(&pool, &k, s.emp_b, s.site_a, 2, 7, 11).await;
        store::repo::clock_note::add(&pool, &k.0, start, s.emp_b, "privé uitleg")
            .await
            .unwrap();
        // The group manager (school C) reaches the day through the group only.
        let det = day_detail(&e, &f.gm, s.emp_b, d(2), now()).await.unwrap();
        assert_eq!(det.events.len(), 2);
        assert!(
            det.events
                .iter()
                .all(|ev| ev.note.is_none() && ev.location.is_none())
        );
        assert!(det.events.iter().all(|ev| !ev.location_purged));
        // The site manager of the person still reads it.
        let det = day_detail(&e, &s.mgr_b, s.emp_b, d(2), now())
            .await
            .unwrap();
        assert!(det.events.iter().any(|ev| ev.note.is_some()));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_hint_of_a_work_site_reach_is_measured_from_the_event_site(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        staff::set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_a, s.site_b])
            .await
            .unwrap();
        time_event::append(
            &pool,
            &k.0,
            time_event::NewEvent {
                person_id: s.emp_a,
                kind: EventKind::Start,
                server_ts: at(2, 7, 0),
                client_ts: None,
                site_id: Some(s.site_b),
                location: Some(domain::Fix {
                    point: domain::GeoPoint {
                        lat: 51.0 + 500.0 / 111_195.0,
                        lng: 4.0,
                    },
                    accuracy_m: 25.0,
                }),
                zone_status: ZoneStatus::OutOfZone,
                source: "personal",
            },
        )
        .await
        .unwrap();
        staff::set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_a])
            .await
            .unwrap();
        let mgr_b = scope(&pool, s.mgr_b.person_id).await;
        let det = day_detail(&e, &mgr_b, s.emp_a, d(2), now()).await.unwrap();
        let hint = det.events[0].location.as_ref().unwrap();
        assert_eq!(hint.site_name, "School B");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_group_reach_of_the_person_includes_days_after_today(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        link(&pool, s.emp_b, None, f.g2, 1).await;
        // Today is 10 March. Bob is in group 2 from day 1, so the group manager reaches the
        // person, like the site manager of Bob: also a day to come.
        day_detail(&e, &f.gm, s.emp_b, d(11), now()).await.unwrap();
        day_detail(&e, &s.mgr_b, s.emp_b, d(11), now())
            .await
            .unwrap();
        day_detail(&e, &f.gm, s.emp_b, d(10), now()).await.unwrap();
        // Someone who is in no group of the manager stays out of reach.
        assert_eq!(
            day_detail(&e, &f.gm, s.emp_a, d(11), now())
                .await
                .unwrap_err(),
            HoursError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn manager_groups_go_with_every_way_of_losing_the_manager_role(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let f = reachers(&pool, &k).await;
        // An HR person with a manager role at school A, responsible for a group.
        let hr_manager = mk_person(&pool, &k, "Hilde Hr", Role::Hr, None).await;
        role::assign(&pool, hr_manager, Role::Manager, Some(s.site_a), None)
            .await
            .unwrap();
        staff::set_managed_steering_groups(&e, &s.admin, hr_manager, vec![f.g1])
            .await
            .unwrap();
        // Taking every school away leaves the HR role, no manager role and no groups.
        staff::set_person_sites(&e, &s.admin, hr_manager, vec![])
            .await
            .unwrap();
        assert!(
            steering_group::managed_by(&pool, hr_manager)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            audit_dump(&pool)
                .await
                .contains(&format!("removed_managed_group:{}", f.g1))
        );
        // Becoming manager again starts without groups.
        role::assign(&pool, hr_manager, Role::Manager, Some(s.site_a), None)
            .await
            .unwrap();
        assert!(
            steering_group::managed_by(&pool, hr_manager)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
