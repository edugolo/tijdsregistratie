//! Staff operations behind the manager and admin server functions. Every function takes an
//! explicit [`StaffScope`] (resolved by `auth`), so the logic is testable without a session, and
//! checks site and person scope itself. Errors are generic towards the client.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use crypto::{BlindIndexKey, DataKeys};
use dioxus::prelude::ServerFnError;
use domain::{
    BreakRule, EffectiveEvent, Event, EventKind, FORGOT_STOP_GRACE_MINUTES, MissingSignal,
    StopDeviation, ZoneStatus, apply_corrections, contract_minutes_on, forgot_stop_since,
    missing_signal, personal_break_on, summarize_day,
};
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};
use store::repo::correction::CorrectionRow;
use store::repo::role::{self, Role, ScopeKind, StaffScope};
use store::repo::site::{self, Site, SiteInput, ZonePolicy};
use store::repo::steering_group;
use store::repo::time_event::{self, EventRow};
use store::repo::{audit, clock_note, contract, correction, enrollment, passkey, person, settings};
use uuid::Uuid;

use super::AppState;
use super::days_off::DaysOff;
use super::session::Reauth;
use super::signals::StopContext;
use super::{hours, signals, site_groups, steering_groups};
use crate::api::staff::{
    DeviceDto, EnrollStateDto, EnrollmentDto, NoticeAudience, PersonRowDto, RoleDto, RoleRowDto,
    SiteFormDto, SiteOption, SiteRowDto, StaffContext, SteeringGroupOption, TeamMemberDto,
    TodayOverviewDto, TodayRowDto, TodayStatusDto,
};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum StaffError {
    #[error("forbidden")]
    Forbidden,
    /// A recent passkey check (step-up) is needed first; the client runs it and retries.
    #[error("recent passkey check required")]
    ReauthRequired,
    #[error("not found")]
    NotFound,
    #[error("invalid input: {0}")]
    Invalid(&'static str),
    /// The request clashes with what is stored: a name that is taken, a group that still has sites.
    #[error("conflict: {0}")]
    Conflict(&'static str),
    #[error("internal error")]
    Internal,
}

pub type Result<T> = std::result::Result<T, StaffError>;

/// Everything the staff logic needs from the application state.
#[derive(Clone, Copy)]
pub struct StaffEnv<'a> {
    pub pool: &'a PgPool,
    pub keys: &'a DataKeys,
    pub blind: &'a BlindIndexKey,
    pub app_origin: &'a str,
}

impl<'a> StaffEnv<'a> {
    pub fn new(state: &'a AppState) -> Self {
        Self {
            pool: &state.pool,
            keys: &state.keys,
            blind: &state.blind,
            app_origin: &state.config.app_origin,
        }
    }
}

impl From<store::repo::RepoError> for StaffError {
    fn from(e: store::repo::RepoError) -> Self {
        match e {
            store::repo::RepoError::NotFound => Self::NotFound,
            // Repository errors carry no personal data, so they may be logged.
            e => {
                tracing::error!(error = %e, "staff operation failed");
                Self::Internal
            }
        }
    }
}

impl From<StaffError> for ServerFnError {
    fn from(e: StaffError) -> Self {
        let (code, message) = match e {
            StaffError::Forbidden => (403, "forbidden"),
            StaffError::ReauthRequired => (403, "reauth-required"),
            StaffError::NotFound => (404, "not found"),
            StaffError::Invalid(_) => (400, "invalid input"),
            StaffError::Conflict(_) => (409, "conflict"),
            StaffError::Internal => (500, "internal error"),
        };
        // A conflict says what clashed (a fixed word, never data), so a form can name it.
        let details = match e {
            StaffError::Conflict(what) => Some(serde_json::Value::String(what.to_string())),
            _ => None,
        };
        ServerFnError::ServerError {
            message: message.to_string(),
            code,
            details,
        }
    }
}

pub const ENROLLMENT_TTL_MINUTES: i64 = 15;
const MAX_NAME_CHARS: usize = 100;
const MAX_ADDRESS_CHARS: usize = 200;

pub fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    let len = name.chars().count();
    if len == 0 || len > MAX_NAME_CHARS {
        return Err(StaffError::Invalid("name"));
    }
    Ok(name.to_string())
}

/// Same ranges as the UI form. New sites default to active with the `flag` zone policy.
pub fn validate_site_form(form: &SiteFormDto) -> Result<SiteInput> {
    let name = validate_name(&form.name)?;
    let address = form.address.trim();
    if address.chars().count() > MAX_ADDRESS_CHARS {
        return Err(StaffError::Invalid("address"));
    }
    if !(form.lat.is_finite() && (-90.0..=90.0).contains(&form.lat)) {
        return Err(StaffError::Invalid("lat"));
    }
    if !(form.lng.is_finite() && (-180.0..=180.0).contains(&form.lng)) {
        return Err(StaffError::Invalid("lng"));
    }
    if !(10..=5000).contains(&form.radius_m) {
        return Err(StaffError::Invalid("radius_m"));
    }
    if form.break_minutes > 240 {
        return Err(StaffError::Invalid("break_minutes"));
    }
    if form.break_after_minutes > 720 {
        return Err(StaffError::Invalid("break_after_minutes"));
    }
    Ok(SiteInput {
        name,
        address: (!address.is_empty()).then(|| address.to_string()),
        lat: Some(form.lat),
        lng: Some(form.lng),
        radius_m: f64::from(form.radius_m),
        break_minutes: form.break_minutes as i32,
        break_after_minutes: form.break_after_minutes as i32,
        zone_policy: ZonePolicy::Flag,
        active: true,
    })
}

/// Start (inclusive) and end (exclusive) of the local day containing `now`, in UTC.
pub fn day_bounds(now: DateTime<Utc>, tz: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    let midnight = |date: chrono::NaiveDate| {
        let naive = date.and_time(chrono::NaiveTime::MIN);
        tz.from_local_datetime(&naive)
            .earliest()
            .map_or_else(|| Utc.from_utc_datetime(&naive), |t| t.with_timezone(&Utc))
    };
    let today = now.with_timezone(&tz).date_naive();
    let tomorrow = today.succ_opt().unwrap_or(today);
    (midnight(today), midnight(tomorrow))
}

/// Refuses (generic `Invalid`) a change that would leave no active admin with an active passkey.
/// `person_id` is the person that is about to lose the ability to sign in or administer. Call it
/// inside a transaction that holds the admin-change lock ([`role::lock_admin_changes`]).
async fn keep_one_working_admin(conn: &mut PgConnection, person_id: Uuid) -> Result<()> {
    if role::is_working_admin(&mut *conn, person_id).await?
        && role::working_admins_except(&mut *conn, person_id).await? == 0
    {
        return Err(StaffError::Invalid("last admin"));
    }
    Ok(())
}

/// One person's status of today, with the recorded event that an employee's note explains, if
/// any: a start outside the zone, or the stop that was early or late (`stop`).
#[derive(Debug, Clone, PartialEq)]
pub struct DayStatus {
    pub today: TodayStatusDto,
    pub flagged: Option<Uuid>,
    /// The day is stopped outside the margin around the contract; filled in by [`day_statuses`].
    pub stop: Option<StopDeviation>,
    /// The start that is still open when this person should be nudged to stop (see
    /// [`domain::forgot_stop_since`]); filled in by [`day_statuses`].
    pub forgot_stop: Option<DateTime<Utc>>,
    /// The id of the effective event (the raw event, or the addition of a correction) that opened
    /// the stretch `forgot_stop` is about; filled in by [`day_statuses`], `Some` exactly when
    /// `forgot_stop` is.
    pub open_start: Option<Uuid>,
    /// When the stop that `stop` is about was recorded; filled in by [`day_statuses`]. `None` when
    /// a correction made or moved that stop: a manager is not told about their own correction.
    pub stop_at: Option<DateTime<Utc>>,
    /// The school that decides the day (where its first event was recorded); filled in by
    /// [`day_statuses`].
    pub day_site: Option<Uuid>,
}

/// Status from the latest effective event of a day (one person). `zones` holds the zone status of
/// the recorded events by id; an event whose time was corrected has no zone check and is never
/// flagged.
pub fn day_status(
    effective: &[EffectiveEvent],
    zones: &HashMap<Uuid, ZoneStatus>,
    tz: Tz,
) -> DayStatus {
    let Some(latest) = effective
        .iter()
        .max_by_key(|e| (e.event.at, e.event.kind == EventKind::Stop))
    else {
        return DayStatus {
            today: TodayStatusDto::NotStarted,
            flagged: None,
            stop: None,
            forgot_stop: None,
            open_start: None,
            stop_at: None,
            day_site: None,
        };
    };
    let time = signals::clock(latest.event.at, tz);
    let today = match latest.event.kind {
        EventKind::Stop => TodayStatusDto::Stopped(time),
        EventKind::Start if latest.corrected => TodayStatusDto::Started(time),
        EventKind::Start => match zones.get(&latest.key) {
            Some(ZoneStatus::InZone) | None => TodayStatusDto::Started(time),
            Some(_) => TodayStatusDto::OutOfZone(time),
        },
    };
    let flagged = matches!(today, TodayStatusDto::OutOfZone(_)).then_some(latest.key);
    DayStatus {
        today,
        flagged,
        stop: None,
        forgot_stop: None,
        open_start: None,
        stop_at: None,
        day_site: None,
    }
}

/// `MissingStop` for a day that is over with a start still open at `open_since`; `since` is like
/// `di 18/11 07:42`.
pub fn forgotten_stop(open_since: DateTime<Utc>, tz: Tz) -> TodayStatusDto {
    let local = open_since.with_timezone(&tz);
    let weekday = ["ma", "di", "wo", "do", "vr", "za", "zo"]
        [chrono::Datelike::weekday(&local).num_days_from_monday() as usize];
    TodayStatusDto::MissingStop {
        since: format!("{weekday} {}", local.format("%d/%m %H:%M")),
    }
}

/// Whether a status is one of the signals for missing registrations.
fn is_signal(today: &TodayStatusDto) -> bool {
    matches!(
        today,
        TodayStatusDto::MissingStop { .. } | TodayStatusDto::MissingStart { .. }
    )
}

/// Start (inclusive) and end (exclusive) in UTC of the local day `date`.
fn local_day_bounds(tz: Tz, date: NaiveDate) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    hours::day_bounds(tz, date).map_err(|_| StaffError::Internal)
}

pub fn enrollment_url(origin: &str, raw: &str) -> String {
    format!("{}/koppel#{raw}", origin.trim_end_matches('/'))
}

pub fn qr_svg(url: &str) -> Result<String> {
    let code = qrcode::QrCode::new(url.as_bytes()).map_err(|_| StaffError::Internal)?;
    Ok(code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(qrcode::render::svg::Color("#111111"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .quiet_zone(true)
        .build())
}

// --- guards ---

pub(super) fn require_admin(scope: &StaffScope) -> Result<()> {
    scope
        .can_manage_settings()
        .then_some(())
        .ok_or(StaffError::Forbidden)
}

fn check_site(scope: &StaffScope, site_id: Uuid) -> Result<()> {
    (scope.can_view_all_sites() || scope.site_ids.contains(&site_id))
        .then_some(())
        .ok_or(StaffError::Forbidden)
}

/// Pure part of the person check. Admins act on anyone. HR acts on anyone who holds neither the
/// admin nor the HR role (only admins touch those). Managers only on a plain employee (no
/// manager, HR or admin role) whose employee sites are ALL managed by the scope; people who also
/// work at another site are admin and HR only. Identity actions (devices, enrollment, activation,
/// deletion, sites, payroll number, roles) use this rule and never a steering group.
fn may_manage_identity(scope: &StaffScope, roles: &[role::RoleAssignment]) -> bool {
    match scope.kind {
        ScopeKind::Admin => true,
        ScopeKind::Hr => !roles
            .iter()
            .any(|r| matches!(r.role, Role::Admin | Role::Hr)),
        ScopeKind::Manager => {
            if roles.iter().any(|r| r.role != Role::Employee) {
                return false;
            }
            let sites: Vec<Uuid> = roles.iter().filter_map(|r| r.site_id).collect();
            role::scope_covers_all_sites(scope, &sites)
        }
    }
}

/// The contract schedule and breaks: admin and HR as [`may_manage_identity`]; a manager only on a
/// plain employee whose steering group is one of the scope's (`by_group`, R1g, see
/// [`reached_by_group`]).
fn may_manage_schedule(scope: &StaffScope, roles: &[role::RoleAssignment], by_group: bool) -> bool {
    match scope.kind {
        ScopeKind::Manager => {
            by_group && !roles.is_empty() && roles.iter().all(|r| r.role == Role::Employee)
        }
        ScopeKind::Admin | ScopeKind::Hr => may_manage_identity(scope, roles),
    }
}

/// R1g for the schedule: whether a manager reaches the person through a steering group
/// that is one of the scope's today (see [`hours::wholly_in_groups`]). `db` reads the links, so a
/// mutation passes its transaction.
async fn reached_by_group<'e>(
    env: &StaffEnv<'_>,
    db: impl PgExecutor<'e>,
    scope: &StaffScope,
    person_id: Uuid,
    roles: &[role::RoleAssignment],
) -> Result<bool> {
    if scope.steering_group_ids.is_empty() {
        return Ok(false);
    }
    let today = hours::local_today(env, Utc::now())
        .await
        .map_err(|_| StaffError::Internal)?;
    hours::wholly_in_groups(db, scope, person_id, roles, today)
        .await
        .map_err(|_| StaffError::Internal)
}

/// The step-up state of the current request's session for `person_id`.
pub async fn request_reauth(person_id: Uuid) -> std::result::Result<Reauth, ServerFnError> {
    let session = super::session().await?;
    super::session::reauth_of(&session, person_id, Utc::now())
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "session call failed");
            StaffError::Internal.into()
        })
}

/// Sensitive device changes need a passkey check from the last five minutes, on top of the
/// session: a stolen session alone cannot add a permanent device or remove the victim's.
pub(super) fn require_reauth(reauth: Reauth) -> Result<()> {
    reauth
        .is_fresh()
        .then_some(())
        .ok_or(StaffError::ReauthRequired)
}

/// What a person check asks for: an identity action or the contract schedule.
#[derive(Clone, Copy)]
pub(super) enum Right {
    Identity,
    Schedule,
}

/// The person check, also again inside a mutation's transaction after its lock, on freshly read
/// roles: an early [`check_person`] may be stale by then. Returns the roles the person has when
/// the scope has `right` on them (see [`may_manage_identity`] and
/// [`may_manage_schedule`]). Unknown people are `NotFound` for admins and HR (who see everyone)
/// and look the same as out-of-scope ones for managers. For the schedule a manager's groups are
/// read again, so a mutation passes its transaction: the scope may be stale.
pub(super) async fn roles_for_change(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    conn: &mut PgConnection,
    person_id: Uuid,
    right: Right,
) -> Result<Vec<role::RoleAssignment>> {
    if scope.can_view_all_sites() {
        person::get_person(&mut *conn, env.keys, person_id)
            .await?
            .ok_or(StaffError::NotFound)?;
    }
    let roles = role::roles_of(&mut *conn, person_id).await?;
    let allowed = match right {
        Right::Identity => may_manage_identity(scope, &roles),
        Right::Schedule => {
            let scope = current_groups(&mut *conn, scope).await?;
            let by_group = reached_by_group(env, &mut *conn, &scope, person_id, &roles).await?;
            may_manage_schedule(&scope, &roles, by_group)
        }
    };
    allowed.then_some(roles).ok_or(StaffError::Forbidden)
}

/// The scope with the steering groups its manager has now, not those of the request's start.
pub(super) async fn current_groups(
    conn: &mut PgConnection,
    scope: &StaffScope,
) -> Result<StaffScope> {
    let mut fresh = scope.clone();
    if scope.kind == ScopeKind::Manager {
        fresh.steering_group_ids = steering_group::managed_by(&mut *conn, scope.person_id).await?;
    }
    Ok(fresh)
}

/// Person scope for identity actions, see [`roles_for_change`].
async fn check_person(env: &StaffEnv<'_>, scope: &StaffScope, person_id: Uuid) -> Result<()> {
    let mut conn = env
        .pool
        .acquire()
        .await
        .map_err(store::repo::RepoError::from)?;
    roles_for_change(env, scope, &mut conn, person_id, Right::Identity)
        .await
        .map(|_| ())
}

/// Person scope for the contract schedule, see [`roles_for_change`].
pub(super) async fn check_person_schedule(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
) -> Result<()> {
    let mut conn = env
        .pool
        .acquire()
        .await
        .map_err(store::repo::RepoError::from)?;
    roles_for_change(env, scope, &mut conn, person_id, Right::Schedule)
        .await
        .map(|_| ())
}

/// [`check_person`], except that staff may always look at and manage their own devices.
async fn check_person_or_self(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
) -> Result<()> {
    if person_id == scope.person_id {
        return Ok(());
    }
    check_person(env, scope, person_id).await
}

/// An existing, active site, read inside the transaction with a share lock so it cannot be
/// deactivated before the transaction ends.
async fn active_site_for_share(
    env: &StaffEnv<'_>,
    conn: &mut PgConnection,
    site_id: Uuid,
) -> Result<Site> {
    let site = site::get_site_for_share(conn, env.keys, site_id)
        .await?
        .ok_or(StaffError::NotFound)?;
    if site.active {
        Ok(site)
    } else {
        Err(StaffError::Invalid("site"))
    }
}

/// Starts the transaction in which a mutation and its audit row are committed together.
pub(super) async fn begin(env: &StaffEnv<'_>) -> Result<Transaction<'static, Postgres>> {
    Ok(env
        .pool
        .begin()
        .await
        .map_err(store::repo::RepoError::from)?)
}

pub(super) async fn commit(tx: Transaction<'static, Postgres>) -> Result<()> {
    tx.commit().await.map_err(store::repo::RepoError::from)?;
    Ok(())
}

/// Writes the audit row on `executor`; pass the mutation's transaction (`&mut *tx`). Mutation,
/// audit row and any lockout check all run on that one connection, so a failing audit row rolls
/// the mutation back and no second pool connection is needed while the transaction is open.
pub(super) async fn audit<'e>(
    executor: impl PgExecutor<'e>,
    scope: &StaffScope,
    action: &str,
    entity: &str,
    entity_id: Uuid,
    fields: &[&str],
) -> Result<()> {
    audit::record(
        executor,
        Some(scope.person_id),
        action,
        entity,
        Some(entity_id),
        fields,
    )
    .await?;
    Ok(())
}

fn site_option(site: &Site) -> SiteOption {
    SiteOption {
        id: site.id,
        name: site.name.clone(),
    }
}

fn site_row(site: &Site) -> SiteRowDto {
    SiteRowDto {
        id: site.id,
        name: site.name.clone(),
        address: site.address.clone().unwrap_or_default(),
        lat: site.lat.unwrap_or_default(),
        lng: site.lng.unwrap_or_default(),
        radius_m: site.radius_m.round() as u32,
        break_minutes: u32::try_from(site.break_minutes).unwrap_or_default(),
        break_after_minutes: u32::try_from(site.break_after_minutes).unwrap_or_default(),
        active: site.active,
        cost_centre: site.cost_centre.clone(),
        missing_start_off: site.missing_start_off,
        missing_start_after: site
            .missing_start_after
            .map(|t| t.format("%H:%M").to_string()),
        missing_stop_after_minutes: site
            .missing_stop_after_minutes
            .and_then(|m| u32::try_from(m).ok()),
        difference_margin_minutes: site
            .difference_margin_minutes
            .and_then(|m| u32::try_from(m).ok()),
        follow_up_period: site.follow_up_period,
    }
}

fn role_of_dto(role: RoleDto) -> Role {
    match role {
        RoleDto::Employee => Role::Employee,
        RoleDto::Manager => Role::Manager,
        RoleDto::Hr => Role::Hr,
        RoleDto::Admin => Role::Admin,
    }
}

fn role_dto(role: Role) -> RoleDto {
    match role {
        Role::Employee => RoleDto::Employee,
        Role::Manager => RoleDto::Manager,
        Role::Hr => RoleDto::Hr,
        Role::Admin => RoleDto::Admin,
    }
}

// --- manager and admin ---

pub async fn staff_context(env: &StaffEnv<'_>, scope: &StaffScope) -> Result<StaffContext> {
    let me = person::get_person(env.pool, env.keys, scope.person_id)
        .await?
        .ok_or(StaffError::Forbidden)?;
    let sites = site::list_sites(env.pool, env.keys, true)
        .await?
        .iter()
        .filter(|s| scope.can_view_all_sites() || scope.site_ids.contains(&s.id))
        .map(site_option)
        .collect();
    let roles = role::roles_of(env.pool, scope.person_id).await?;
    let has = |wanted: Role| roles.iter().any(|r| r.role == wanted);
    let notices = match (has(Role::Manager), has(Role::Hr)) {
        (true, true) => NoticeAudience::ManagerAndHr,
        (true, false) => NoticeAudience::Manager,
        (false, true) => NoticeAudience::Hr,
        (false, false) => NoticeAudience::None,
    };
    Ok(StaffContext {
        person_id: me.id,
        notices,
        first_name: me
            .display_name
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string(),
        is_admin: scope.is_admin(),
        is_hr: scope.is_hr(),
        sites,
        groups: site_groups::options(env, scope).await?,
        steering_groups: steering_groups::options(env, scope).await?,
        timezone: settings::get_settings(env.pool)
            .await?
            .timezone
            .name()
            .to_string(),
    })
}

fn member_dto(p: &person::Person, device_linked: bool, today: TodayStatusDto) -> TeamMemberDto {
    TeamMemberDto {
        id: p.id,
        name: p.display_name.clone(),
        active: p.active,
        device_linked,
        today,
    }
}

/// The status of today for each person in `ids`, in their order: the one computation behind
/// [`today_overview`] and [`today_signal_count`], so the list and the badge cannot drift. It
/// decrypts nothing. The signal settings that apply come from the school of the day's first
/// recorded effective event, else the most lenient of the person's employee schools, else the
/// organisation (`signals::settings_for`). The forgotten stop of an earlier day is decided on that
/// day's effective events and wins over a missing start of today; nobody gets a missing start from
/// before the person was created.
pub(super) async fn day_statuses(
    env: &StaffEnv<'_>,
    ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<Vec<DayStatus>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let zero = BreakRule {
        minutes: 0,
        applies_after_minutes: 0,
    };
    let settings = settings::get_settings(env.pool).await?;
    let tz = settings.timezone;
    let (from, to) = day_bounds(now, tz);
    let events = time_event::events_between(env.pool, ids, from, to).await?;
    let corrections = correction::between(env.pool, ids, from, to).await?;
    let previous = time_event::last_events_before(env.pool, ids, from).await?;
    let overrides = site::signal_overrides(env.pool).await?;
    let employee_sites = hours::employee_sites_of(env.pool, ids).await?;
    let schedules = contract::schedules(env.pool, ids).await?;
    let personal_breaks = contract::breaks(env.pool, ids).await?;
    let rules = site::break_rules(env.pool).await?;
    let created = person::created_at(env.pool, ids).await?;
    let local = now.with_timezone(&tz);
    let (today, local_time) = (local.date_naive(), local.time());
    let days_off = DaysOff::load(env.pool, today, today).await?;
    let no_sites: Vec<Uuid> = Vec::new();

    /// One person's effective events of today and, without any, the earlier day their last event
    /// lies on when that event is a start.
    struct Prepared<'a> {
        id: Uuid,
        mine: Vec<EventRow>,
        effective: Vec<EffectiveEvent>,
        earlier: Option<NaiveDate>,
        own_sites: &'a [Uuid],
    }
    let prepared: Vec<Prepared> = ids
        .iter()
        .map(|id| {
            let mine: Vec<EventRow> = events
                .iter()
                .filter(|e| e.person_id == *id)
                .cloned()
                .collect();
            let domain_corrections: Vec<_> = corrections
                .iter()
                .filter(|c| c.person_id == *id)
                .map(CorrectionRow::to_domain)
                .collect();
            let effective = apply_corrections(&hours::raw_pairs(&mine), &domain_corrections);
            // The last raw event before today decides which earlier day may still be open: a start
            // means it may. Limit: when that last event is a stop that was voided, an open start
            // before it is not seen.
            let earlier = effective
                .is_empty()
                .then(|| {
                    previous
                        .iter()
                        .find(|e| e.person_id == *id && e.kind == EventKind::Start)
                })
                .flatten()
                .map(|e| e.server_ts.with_timezone(&tz).date_naive());
            Prepared {
                id: *id,
                mine,
                effective,
                earlier,
                own_sites: employee_sites.get(id).unwrap_or(&no_sites),
            }
        })
        .collect();

    // Earlier days that may still be open: their effective events decide. Each (person, day) is
    // loaded on its own, bounded to that one day, on one connection.
    let mut open_days: HashMap<(Uuid, NaiveDate), DateTime<Utc>> = HashMap::new();
    let pending: Vec<(Uuid, NaiveDate)> = prepared
        .iter()
        .filter_map(|t| t.earlier.map(|date| (t.id, date)))
        .collect();
    if !pending.is_empty() {
        let mut conn = env
            .pool
            .acquire()
            .await
            .map_err(store::repo::RepoError::from)?;
        for (person, date) in &pending {
            let (day_from, day_to) = local_day_bounds(tz, *date)?;
            let raw = time_event::events_between(&mut *conn, &[*person], day_from, day_to).await?;
            let corrections = correction::between(&mut *conn, &[*person], day_from, day_to).await?;
            let domain_corrections: Vec<_> =
                corrections.iter().map(CorrectionRow::to_domain).collect();
            let plain: Vec<Event> = apply_corrections(&hours::raw_pairs(&raw), &domain_corrections)
                .into_iter()
                .map(|e| e.event)
                .collect();
            if let Some(open_since) = summarize_day(&plain, &zero, now, true).open_since {
                open_days.insert((*person, *date), open_since);
            }
        }
    }

    let zones: HashMap<Uuid, ZoneStatus> = events.iter().map(|e| (e.id, e.zone_status)).collect();
    Ok(prepared
        .into_iter()
        .map(|t| {
            let apply = signals::settings_for(
                &t.mine,
                &t.effective,
                t.own_sites,
                &overrides,
                &settings.signals,
            );
            let existed = created
                .get(&t.id)
                .is_none_or(|at| today >= at.with_timezone(&tz).date_naive());
            // `today` is shadowed below by the status.
            let date = today;
            // The school of the first event decides; a day off has no contract time.
            let site = signals::day_site(&t.mine, &t.effective);
            let scheduled = schedules
                .get(&t.id)
                .map_or(0, |s| contract_minutes_on(s, today));
            let personal_break = personal_breaks
                .get(&t.id)
                .and_then(|breaks| personal_break_on(breaks, today));
            let contract_minutes = days_off.contract_minutes(scheduled, today, site, t.own_sites);
            let day_off = days_off.covering(today, site, t.own_sites).is_some();
            let plain: Vec<Event> = t.effective.iter().map(|e| e.event).collect();
            let (base, flagged) = if t.effective.is_empty() {
                match t.earlier.and_then(|date| open_days.get(&(t.id, date))) {
                    Some(open_since) => (forgotten_stop(*open_since, tz), None),
                    None if day_off => (TodayStatusDto::DayOff, None),
                    None => (TodayStatusDto::NotStarted, None),
                }
            } else {
                let status = day_status(&t.effective, &zones, tz);
                (status.today, status.flagged)
            };
            let signal = missing_signal(
                &plain,
                if existed { contract_minutes } else { 0 },
                now,
                local_time,
                &apply,
                false,
            );
            let today = match (base, signal) {
                (stop @ TodayStatusDto::MissingStop { .. }, _) => stop,
                (_, Some(MissingSignal::Stop { since })) => TodayStatusDto::MissingStop {
                    since: signals::clock(since, tz),
                },
                (_, Some(MissingSignal::Start { since })) => TodayStatusDto::MissingStart {
                    since: since.format("%H:%M").to_string(),
                },
                (plain, None) => plain,
            };
            // The stop that explains itself: the day ended with it and it left the day outside the
            // margin; its note is the reason.
            let stop = matches!(today, TodayStatusDto::Stopped(_))
                .then(|| {
                    signals::stop_deviation_of(
                        &t.mine,
                        &t.effective,
                        t.own_sites,
                        &StopContext {
                            rules: &rules,
                            overrides: &overrides,
                            organisation: &settings.signals,
                            days_off: &days_off,
                            personal_break,
                        },
                        date,
                        scheduled,
                    )
                })
                .flatten();
            let flagged = match stop {
                Some(_) => t.effective.last().map(|e| e.key),
                None => flagged,
            };
            let forgot_stop = forgot_stop_since(
                &plain,
                &signals::break_rule_of(&t.mine, t.own_sites, &rules).with_personal(personal_break),
                if existed { contract_minutes } else { 0 },
                &apply,
                FORGOT_STOP_GRACE_MINUTES,
                now,
            );
            let open_start = forgot_stop.and_then(|since| {
                t.effective
                    .iter()
                    .find(|e| e.event.kind == EventKind::Start && e.event.at == since)
                    .map(|e| e.key)
            });
            let stop_at = stop
                .and(t.effective.last())
                .filter(|last| !last.corrected)
                .map(|last| last.event.at);
            DayStatus {
                today,
                flagged,
                stop,
                forgot_stop,
                open_start,
                stop_at,
                day_site: site,
            }
        })
        .collect())
}

/// The schools a "Vandaag" request covers: the asked school (checked against the scope), or all
/// active schools for HR and admins, or the manager's own schools.
async fn sites_in_scope(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Option<Uuid>,
) -> Result<Vec<Uuid>> {
    Ok(match site_id {
        Some(id) => {
            check_site(scope, id)?;
            vec![id]
        }
        None if scope.can_view_all_sites() => site::active_ids(env.pool).await?,
        None => scope.site_ids.clone(),
    })
}

/// The active people a "Vandaag" request covers: the employees of the sites in scope and, for a
/// manager without a site filter, the people wholly in their steering groups today (R1g). The
/// overview and the badge both count these.
async fn today_ids(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>> {
    let site_ids = sites_in_scope(env, scope, site_id).await?;
    let mut ids = person::ids_for_sites(env.pool, &site_ids).await?;
    if site_id.is_none() && !scope.can_view_all_sites() {
        let today = hours::local_today(env, now)
            .await
            .map_err(|_| StaffError::Internal)?;
        let by_group = hours::group_reach_ids(env, scope, hours::GroupReach::Whole(today))
            .await
            .map_err(|_| StaffError::Internal)?;
        for id in person::active_ids_among(env.pool, &by_group).await? {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

/// The "Vandaag" overview for one site, or for all sites in scope when `site_id` is `None`.
/// Counts cover active employees: working (started in the zone), not started, started outside
/// the zone, and not stopped (a start that is still open). People who already stopped are in
/// no counter. `attention` lists everyone who needs a look, `working_rows` those at work;
/// `signals` counts the people with a signal.
pub async fn today_overview(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<TodayOverviewDto> {
    let ids = today_ids(env, scope, site_id, now).await?;
    today_overview_of(env, &ids, now).await
}

/// [`today_overview`] for the sites of a group, limited to the caller's scope (see
/// [`site_groups::sites_in_scope`]).
pub async fn today_overview_group(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    group_id: Uuid,
    now: DateTime<Utc>,
) -> Result<TodayOverviewDto> {
    let site_ids = site_groups::sites_in_scope(env, scope, group_id).await?;
    let ids = person::ids_for_sites(env.pool, &site_ids).await?;
    today_overview_of(env, &ids, now).await
}

/// The overview of the active people `ids`, which the caller has already checked against the
/// scope.
async fn today_overview_of(
    env: &StaffEnv<'_>,
    ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<TodayOverviewDto> {
    let people = person::list_people_by_ids(env.pool, env.keys, ids).await?;
    let ids: Vec<Uuid> = people.iter().map(|p| p.id).collect();
    let statuses = day_statuses(env, &ids, now).await?;
    let sites: HashMap<Uuid, Site> = site::list_sites(env.pool, env.keys, false)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let own_sites = hours::employee_sites_of(env.pool, &ids).await?;
    // Every person here is in scope, so their notes may be shown.
    let flagged: Vec<Uuid> = statuses.iter().filter_map(|s| s.flagged).collect();
    let mut notes = clock_note::notes_for_events(env.pool, env.keys, &flagged).await?;
    let mut overview = TodayOverviewDto::default();
    let mut attention = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for (p, status) in people.iter().zip(statuses) {
        overview.signals += u32::from(is_signal(&status.today));
        let own = own_sites.get(&p.id).map_or(&[][..], Vec::as_slice);
        let placement = hours::site_placement(status.day_site, own, &sites);
        let row = TodayRowDto {
            id: p.id,
            name: p.display_name.clone(),
            today: status.today.clone(),
            note: status.flagged.and_then(|id| notes.remove(&id)),
            stop_deviation: status.stop,
            site_name: placement.site_name,
            other_site: placement.other_site,
            default_site_name: placement.default_site_name,
        };
        match status.today {
            TodayStatusDto::Started(_) => {
                overview.working += 1;
                overview.working_rows.push(row);
            }
            TodayStatusDto::Stopped(_) => {
                if row.stop_deviation.is_some() {
                    attention[3].push(row);
                }
            }
            TodayStatusDto::MissingStop { .. } => {
                overview.not_stopped += 1;
                attention[0].push(row);
            }
            TodayStatusDto::OutOfZone(_) => {
                overview.out_of_zone += 1;
                attention[1].push(row);
            }
            TodayStatusDto::NotStarted | TodayStatusDto::MissingStart { .. } => {
                overview.not_started += 1;
                attention[2].push(row);
            }
            TodayStatusDto::DayOff => {}
        }
    }
    overview.attention = attention.into_iter().flatten().collect();
    Ok(overview)
}

/// The number of people with a signal in the caller's scope, for the badge on "Vandaag": the
/// same scope and the same decision as [`today_overview`], without decrypting a name, a note or
/// an address.
pub async fn today_signal_count(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    now: DateTime<Utc>,
) -> Result<u32> {
    let ids = today_ids(env, scope, None, now).await?;
    let count = day_statuses(env, &ids, now)
        .await?
        .iter()
        .filter(|s| is_signal(&s.today))
        .count();
    u32::try_from(count).map_err(|_| StaffError::Internal)
}

/// Creates a person with a first role in one transaction (person, role assignment and audit
/// rows). Managers may only add employees at their own sites; HR also managers at any site
/// (a school is required); only admins add HR and admins (no school).
pub async fn add_person_with_role(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    name: &str,
    new_role: RoleDto,
    site_id: Option<Uuid>,
) -> Result<TeamMemberDto> {
    let (role, site_id) = match (new_role, site_id) {
        (RoleDto::Employee, Some(site)) => (Role::Employee, Some(site)),
        (RoleDto::Manager, Some(site)) => (Role::Manager, Some(site)),
        (RoleDto::Admin, None) => (Role::Admin, None),
        (RoleDto::Hr, None) => (Role::Hr, None),
        (RoleDto::Admin | RoleDto::Hr, Some(_)) => return Err(StaffError::Invalid("site")),
        (RoleDto::Employee | RoleDto::Manager, None) => return Err(StaffError::Invalid("site")),
    };
    if !scope.can_grant_role(role) {
        return Err(StaffError::Forbidden);
    }
    if let Some(site_id) = site_id {
        check_site(scope, site_id)?;
    }
    let name = validate_name(name)?;
    let mut tx = begin(env).await?;
    if let Some(site_id) = site_id {
        active_site_for_share(env, &mut tx, site_id).await?;
    }
    let p =
        person::create_person(&mut *tx, env.keys, env.blind, &name, Some(scope.person_id)).await?;
    role::assign(&mut *tx, p.id, role, site_id, Some(scope.person_id)).await?;
    audit(
        &mut *tx,
        scope,
        "person.created",
        "person",
        p.id,
        &["display_name", "role"],
    )
    .await?;
    if role != Role::Employee {
        let detail = format!("role:{}", role.as_str());
        audit(
            &mut *tx,
            scope,
            "role.changed",
            "person",
            p.id,
            &["role", &detail],
        )
        .await?;
    }
    commit(tx).await?;
    Ok(member_dto(&p, false, TodayStatusDto::NotStarted))
}

pub async fn set_person_active(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    active: bool,
) -> Result<()> {
    check_person(env, scope, person_id).await?;
    if !active && person_id == scope.person_id {
        return Err(StaffError::Invalid("self"));
    }
    let mut tx = begin(env).await?;
    if !active {
        role::lock_admin_changes(&mut tx).await?;
        keep_one_working_admin(&mut tx, person_id).await?;
    }
    let action = if active {
        "person.activated"
    } else {
        "person.deactivated"
    };
    audit(&mut *tx, scope, action, "person", person_id, &["active"]).await?;
    if !person::set_active(&mut *tx, person_id, active).await? {
        return Err(StaffError::NotFound);
    }
    commit(tx).await
}

/// Removes a person that was set up by mistake, with their roles, site links and devices. Only
/// possible while nothing refers to them (no registrations, corrections, messages, ...): then
/// the answer is a conflict and the person stays, to be deactivated instead.
/// Staff, and anyone with a device, need a recent passkey check of the caller first.
pub async fn delete_person(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    reauth: Reauth,
) -> Result<()> {
    check_person(env, scope, person_id).await?;
    if person_id == scope.person_id {
        return Err(StaffError::Invalid("self"));
    }
    let roles = role::roles_of(env.pool, person_id).await?;
    if role::scope_from_roles(person_id, &roles).is_some()
        || passkey::count_active(env.pool, person_id).await? > 0
    {
        require_reauth(reauth)?;
    }
    let mut tx = begin(env).await?;
    role::lock_admin_changes(&mut tx).await?;
    roles_for_change(env, scope, &mut tx, person_id, Right::Identity).await?;
    keep_one_working_admin(&mut tx, person_id).await?;
    match person::delete_without_history(&mut tx, person_id).await? {
        person::DeleteOutcome::Deleted => {}
        person::DeleteOutcome::HasHistory => return Err(StaffError::Conflict("has_history")),
        person::DeleteOutcome::NotFound => return Err(StaffError::NotFound),
    }
    audit(&mut *tx, scope, "person.deleted", "person", person_id, &[]).await?;
    commit(tx).await
}

pub async fn revoke_devices(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    reauth: Reauth,
) -> Result<()> {
    check_person(env, scope, person_id).await?;
    require_reauth(reauth)?;
    let mut tx = begin(env).await?;
    role::lock_admin_changes(&mut tx).await?;
    roles_for_change(env, scope, &mut tx, person_id, Right::Identity).await?;
    keep_one_working_admin(&mut tx, person_id).await?;
    audit(
        &mut *tx,
        scope,
        "passkey.revoked",
        "person",
        person_id,
        &["passkey"],
    )
    .await?;
    passkey::revoke_all(&mut *tx, person_id, Some(scope.person_id)).await?;
    commit(tx).await
}

/// Enrollment code for someone in scope. Adding a device to another staff member (manager, HR or
/// admin) needs a recent passkey check of the caller; an employee's single device does not.
pub async fn start_enrollment(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    reauth: Reauth,
) -> Result<EnrollmentDto> {
    check_person(env, scope, person_id).await?;
    let roles = role::roles_of(env.pool, person_id).await?;
    if role::scope_from_roles(person_id, &roles).is_some() {
        require_reauth(reauth)?;
    }
    issue_enrollment(env, scope, person_id, false).await
}

/// Enrollment code for the caller themselves, to link an additional device. Only staff have a
/// scope, so employees and other people can never get here. Needs a recent passkey check.
pub async fn start_own_enrollment(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    reauth: Reauth,
) -> Result<EnrollmentDto> {
    require_reauth(reauth)?;
    issue_enrollment(env, scope, scope.person_id, true).await
}

/// `own`: the caller enrolls themselves; the audit row says so (`self`).
async fn issue_enrollment(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    own: bool,
) -> Result<EnrollmentDto> {
    if !person::is_active(env.pool, person_id).await? {
        return Err(StaffError::Invalid("inactive"));
    }
    let mut tx = begin(env).await?;
    audit(
        &mut *tx,
        scope,
        "enrollment.issued",
        "person",
        person_id,
        if own {
            &["enrollment_token", "self"]
        } else {
            &["enrollment_token"]
        },
    )
    .await?;
    let token = enrollment::issue_token(
        &mut *tx,
        env.blind,
        person_id,
        Some(scope.person_id),
        Duration::minutes(ENROLLMENT_TTL_MINUTES),
    )
    .await?;
    let url = enrollment_url(env.app_origin, &token.raw);
    let qr_svg = qr_svg(&url)?;
    commit(tx).await?;
    Ok(EnrollmentDto {
        qr_svg,
        url,
        code: token.code,
        issued_at: token.issued_at.timestamp_millis(),
        expires_at: token.expires_at.timestamp_millis(),
    })
}

/// The linked devices of a person in scope, or of the caller. `current` is left false; only the
/// session knows which device is in use.
pub async fn devices(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
) -> Result<Vec<DeviceDto>> {
    check_person_or_self(env, scope, person_id).await?;
    Ok(passkey::devices_of(env.pool, person_id)
        .await?
        .into_iter()
        .map(|d| DeviceDto {
            id: d.id,
            label: d.label,
            created_at: d.created_at.timestamp_millis(),
            last_used_at: d.last_used_at.map(|t| t.timestamp_millis()),
            current: false,
        })
        .collect())
}

/// Revokes one device. Same person rules as [`revoke_devices`] (staff may always revoke their
/// own), and the last working admin keeps their last passkey. Only sessions signed in with that
/// passkey end.
pub async fn revoke_device(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    passkey_id: Uuid,
    reauth: Reauth,
) -> Result<()> {
    revoke_device_gap(
        env,
        scope,
        person_id,
        passkey_id,
        reauth,
        std::future::ready(()),
    )
    .await
}

/// [`revoke_device`] with a seam between the early checks and the transaction, so tests can
/// change the person there like a concurrent request would.
async fn revoke_device_gap(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    passkey_id: Uuid,
    reauth: Reauth,
    gap: impl Future<Output = ()>,
) -> Result<()> {
    check_person_or_self(env, scope, person_id).await?;
    require_reauth(reauth)?;
    gap.await;
    let mut tx = begin(env).await?;
    role::lock_admin_changes(&mut tx).await?;
    if person_id != scope.person_id {
        roles_for_change(env, scope, &mut tx, person_id, Right::Identity).await?;
    }
    if passkey::count_active_except(&mut *tx, person_id, passkey_id).await? == 0 {
        keep_one_working_admin(&mut tx, person_id).await?;
    }
    if !passkey::revoke_one(&mut *tx, person_id, passkey_id, Some(scope.person_id)).await? {
        return Err(StaffError::NotFound);
    }
    audit(
        &mut *tx,
        scope,
        "passkey.revoked",
        "passkey",
        passkey_id,
        &[],
    )
    .await?;
    commit(tx).await
}

pub async fn enrollment_status(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    issued_at_ms: i64,
    now: DateTime<Utc>,
) -> Result<EnrollStateDto> {
    check_person_or_self(env, scope, person_id).await?;
    let issued_at =
        DateTime::from_timestamp_millis(issued_at_ms).ok_or(StaffError::Invalid("issued_at"))?;
    if passkey::has_active_since(env.pool, person_id, issued_at).await? {
        Ok(EnrollStateDto::Linked)
    } else if now > issued_at + Duration::minutes(ENROLLMENT_TTL_MINUTES) {
        Ok(EnrollStateDto::Expired)
    } else {
        Ok(EnrollStateDto::Waiting)
    }
}

// --- admin ---

pub async fn list_sites(env: &StaffEnv<'_>, scope: &StaffScope) -> Result<Vec<SiteRowDto>> {
    require_admin(scope)?;
    let sites = site::list_sites(env.pool, env.keys, false).await?;
    Ok(sites.iter().map(site_row).collect())
}

pub async fn save_site(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    form: SiteFormDto,
) -> Result<SiteRowDto> {
    require_admin(scope)?;
    let mut input = validate_site_form(&form)?;
    let overrides = signals::validate_school(&form)?;
    let saved = match form.id {
        Some(id) => {
            let existing = site::get_site(env.pool, env.keys, id)
                .await?
                .ok_or(StaffError::NotFound)?;
            input.active = existing.active;
            input.zone_policy = existing.zone_policy;
            // The audit row names what actually changed; an unchanged save writes nothing.
            let mut fields = Vec::new();
            if existing.name != input.name {
                fields.push("name");
            }
            if existing.address != input.address {
                fields.push("address");
            }
            if existing.lat != input.lat || existing.lng != input.lng {
                fields.push("location");
            }
            if existing.radius_m != input.radius_m {
                fields.push("radius");
            }
            if existing.break_minutes != input.break_minutes
                || existing.break_after_minutes != input.break_after_minutes
            {
                fields.push("break");
            }
            let stop = overrides
                .missing_stop_after_minutes
                .map(i32::try_from)
                .transpose()
                .ok()
                .flatten();
            let signals_changed = [
                (
                    existing.missing_start_off != overrides.missing_start_off,
                    "missing_start_off",
                ),
                (
                    existing.missing_start_after != overrides.missing_start_after,
                    "missing_start_after",
                ),
                (
                    existing.missing_stop_after_minutes != stop,
                    "missing_stop_after_minutes",
                ),
                (
                    existing.difference_margin_minutes
                        != overrides
                            .difference_margin_minutes
                            .and_then(|m| i32::try_from(m).ok()),
                    "difference_margin_minutes",
                ),
            ];
            for (changed, field) in signals_changed {
                if changed {
                    fields.push(field);
                }
            }
            let follow_up_changed = existing.follow_up_period != form.follow_up_period;
            if follow_up_changed {
                fields.push("follow_up_period");
            }
            if fields.is_empty() {
                return Ok(site_row(&existing));
            }
            let mut tx = begin(env).await?;
            audit(&mut *tx, scope, "site.updated", "site", id, &fields).await?;
            site::update_site(&mut *tx, env.keys, id, &input).await?;
            if signals_changed.iter().any(|(changed, _)| *changed) {
                site::set_signals(&mut *tx, id, overrides).await?;
            }
            if follow_up_changed {
                site::set_follow_up_period(&mut *tx, id, form.follow_up_period).await?;
            }
            let saved = site::get_site(&mut *tx, env.keys, id)
                .await?
                .ok_or(StaffError::NotFound)?;
            commit(tx).await?;
            saved
        }
        None => {
            let mut tx = begin(env).await?;
            let saved = site::create_site(&mut *tx, env.keys, &input).await?;
            let mut fields = vec!["name"];
            if overrides.missing_start_off {
                fields.push("missing_start_off");
            }
            if overrides.missing_start_after.is_some() {
                fields.push("missing_start_after");
            }
            if overrides.missing_stop_after_minutes.is_some() {
                fields.push("missing_stop_after_minutes");
            }
            if overrides.difference_margin_minutes.is_some() {
                fields.push("difference_margin_minutes");
            }
            if form.follow_up_period.is_some() {
                fields.push("follow_up_period");
                site::set_follow_up_period(&mut *tx, saved.id, form.follow_up_period).await?;
            }
            site::set_signals(&mut *tx, saved.id, overrides).await?;
            audit(&mut *tx, scope, "site.created", "site", saved.id, &fields).await?;
            commit(tx).await?;
            site::get_site(env.pool, env.keys, saved.id)
                .await?
                .ok_or(StaffError::NotFound)?
        }
    };
    Ok(site_row(&saved))
}

pub async fn set_site_active(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Uuid,
    active: bool,
) -> Result<()> {
    require_admin(scope)?;
    let existing = site::get_site(env.pool, env.keys, site_id)
        .await?
        .ok_or(StaffError::NotFound)?;
    let input = SiteInput {
        name: existing.name,
        address: existing.address,
        lat: existing.lat,
        lng: existing.lng,
        radius_m: existing.radius_m,
        break_minutes: existing.break_minutes,
        break_after_minutes: existing.break_after_minutes,
        zone_policy: existing.zone_policy,
        active,
    };
    let action = if active {
        "site.activated"
    } else {
        "site.deactivated"
    };
    let mut tx = begin(env).await?;
    audit(&mut *tx, scope, action, "site", site_id, &["active"]).await?;
    site::update_site(&mut *tx, env.keys, site_id, &input).await?;
    commit(tx).await
}

async fn site_names(env: &StaffEnv<'_>) -> Result<HashMap<Uuid, String>> {
    Ok(site::list_sites(env.pool, env.keys, false)
        .await?
        .into_iter()
        .map(|s| (s.id, s.name))
        .collect())
}

/// Everyone in scope, optionally limited to one site or to the people whose steering group is
/// `group_filter` today. Admins and HR see all people; managers see the people with any role at
/// one of their sites, and read only the people whose steering group today is one they are
/// responsible for (a group filter outside those is `Forbidden`). `can_manage` tells whether the
/// caller may run identity actions on that person (the server checks again on every action).
pub async fn people(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_filter: Option<Uuid>,
    group_filter: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Vec<PersonRowDto>> {
    if let Some(id) = site_filter {
        check_site(scope, id)?;
    }
    if let Some(id) = group_filter
        && !scope.can_view_all_sites()
        && !scope.steering_group_ids.contains(&id)
    {
        return Err(StaffError::Forbidden);
    }
    let by_group: Option<HashSet<Uuid>> = match group_filter {
        Some(id) => Some(people_in_groups_today(env, scope, &[id], now).await?),
        None => None,
    };
    // Who is listed (read only) through a group today, and who is wholly in a group today.
    let (by_scope_group, in_group_today, whole_today): (
        HashSet<Uuid>,
        HashSet<Uuid>,
        HashSet<Uuid>,
    ) = if scope.can_view_all_sites() {
        (HashSet::new(), HashSet::new(), HashSet::new())
    } else {
        let today = hours::local_today(env, now)
            .await
            .map_err(|_| StaffError::Internal)?;
        let ids = |how| async move {
            hours::group_reach_ids(env, scope, how)
                .await
                .map(|ids| ids.into_iter().collect::<HashSet<Uuid>>())
                .map_err(|_| StaffError::Internal)
        };
        (
            people_in_groups_today(env, scope, &scope.steering_group_ids, now).await?,
            ids(hours::GroupReach::Days(today, today)).await?,
            ids(hours::GroupReach::Whole(today)).await?,
        )
    };
    let names = site_names(env).await?;
    let mut rows = Vec::new();
    for p in person::list_all_people(env.pool, env.keys).await? {
        let roles = role::roles_of(env.pool, p.id).await?;
        let at = |site: Uuid| roles.iter().any(|r| r.site_id == Some(site));
        let by_site = scope.site_ids.iter().any(|s| at(*s));
        if !scope.can_view_all_sites()
            && !by_site
            && !in_group_today.contains(&p.id)
            && !by_scope_group.contains(&p.id)
        {
            continue;
        }
        if site_filter.is_some_and(|id| !at(id)) {
            continue;
        }
        if by_group.as_ref().is_some_and(|set| !set.contains(&p.id)) {
            continue;
        }
        rows.push(PersonRowDto {
            id: p.id,
            name: p.display_name.clone(),
            active: p.active,
            device_linked: passkey::count_active(env.pool, p.id).await? > 0,
            can_manage: may_manage_identity(scope, &roles),
            can_schedule: may_manage_schedule(scope, &roles, whole_today.contains(&p.id)),
            site_reach: scope.can_view_all_sites() || by_site,
            roles: roles
                .iter()
                .map(|r| RoleRowDto {
                    role: role_dto(r.role),
                    site_id: r.site_id,
                    site_name: r.site_id.and_then(|id| names.get(&id).cloned()),
                })
                .collect(),
        });
    }
    Ok(rows)
}

/// The people whose steering group today is one of `groups`, among those ever linked to one.
async fn people_in_groups_today(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    groups: &[Uuid],
    now: DateTime<Utc>,
) -> Result<HashSet<Uuid>> {
    let tz = settings::get_settings(env.pool).await?.timezone;
    let ids = hours::group_members(env, scope, groups)
        .await
        .map_err(|_| StaffError::Internal)?;
    hours::people_in_groups_on(env, tz, &ids, groups, hours::local_date(tz, now), now)
        .await
        .map_err(|_| StaffError::Internal)
}

/// Sets the single role of a person. Admins may set any role; HR only employee or manager, and
/// never on someone who holds the admin or HR role (see [`may_manage_identity`]); managers never change
/// roles. The sites of the person stay: switching to employee or manager turns every site role
/// into that role (and drops admin and HR), admin and HR only add the organisation-wide role
/// (one replaces the other). Employee and manager need at least one site, so nobody is left without a
/// role: someone who holds no site yet (admin or HR) gets `site_ids`, and for anyone else the given
/// sites are added (empty keeps the current sites); each must exist and be active. Everything is checked again inside the transaction, under the admin-change lock.
pub async fn set_person_role(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    new: RoleDto,
    site_ids: Vec<Uuid>,
) -> Result<()> {
    set_person_role_gap(env, scope, person_id, new, site_ids, std::future::ready(())).await
}

/// [`set_person_role`] with a seam between the early checks and the transaction, so tests can
/// change the person there like a concurrent request would.
async fn set_person_role_gap(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    new: RoleDto,
    site_ids: Vec<Uuid>,
    gap: impl Future<Output = ()>,
) -> Result<()> {
    if !scope.can_view_all_sites() || !scope.can_grant_role(role_of_dto(new)) {
        return Err(StaffError::Forbidden);
    }
    let mut added = site_ids;
    added.sort();
    added.dedup();
    for id in &added {
        check_site(scope, *id)?;
    }
    check_person(env, scope, person_id).await?;
    if new != RoleDto::Admin && person_id == scope.person_id {
        return Err(StaffError::Invalid("self"));
    }
    gap.await;
    let mut tx = begin(env).await?;
    role::lock_admin_changes(&mut tx).await?;
    let current = roles_for_change(env, scope, &mut tx, person_id, Right::Identity).await?;
    let mut sites: Vec<Uuid> = current.iter().filter_map(|r| r.site_id).collect();
    sites.sort();
    sites.dedup();
    if matches!(new, RoleDto::Employee | RoleDto::Manager) && sites.is_empty() && added.is_empty() {
        return Err(StaffError::Invalid("site"));
    }
    added.retain(|id| !sites.contains(id));
    let by = Some(scope.person_id);
    for id in &added {
        active_site_for_share(env, &mut tx, *id).await?;
    }
    match new {
        RoleDto::Admin => {
            role::assign(&mut *tx, person_id, Role::Admin, None, by).await?;
            role::revoke(&mut *tx, person_id, Role::Hr, None).await?;
        }
        RoleDto::Hr => {
            keep_one_working_admin(&mut tx, person_id).await?;
            role::revoke(&mut *tx, person_id, Role::Admin, None).await?;
            role::assign(&mut *tx, person_id, Role::Hr, None, by).await?;
        }
        RoleDto::Employee | RoleDto::Manager => {
            keep_one_working_admin(&mut tx, person_id).await?;
            let (keep, drop) = if new == RoleDto::Manager {
                (Role::Manager, Role::Employee)
            } else {
                (Role::Employee, Role::Manager)
            };
            role::revoke(&mut *tx, person_id, Role::Admin, None).await?;
            role::revoke(&mut *tx, person_id, Role::Hr, None).await?;
            // In place, so the person keeps the moment they joined each site.
            for site in &sites {
                role::swap_role_at_site(&mut tx, person_id, *site, drop, keep, by).await?;
            }
            for site in &added {
                role::assign(&mut *tx, person_id, keep, Some(*site), by).await?;
            }
        }
    }
    let detail = format!("role:{}", role_of_dto(new).as_str());
    let mut fields = vec!["role".to_string(), detail];
    if matches!(new, RoleDto::Employee | RoleDto::Manager) {
        fields.extend(added.iter().map(|id| format!("added:{id}")));
    }
    fields.extend(clear_managed_groups_if_no_manager(&mut tx, person_id, by).await?);
    let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
    audit(
        &mut *tx,
        scope,
        "role.changed",
        "person",
        person_id,
        &fields,
    )
    .await?;
    commit(tx).await
}

/// Without the manager role there is nothing to be responsible for: when the roles, read again
/// on this connection, hold no manager role, the person's steering group rows go, in the same
/// transaction as the role change, so the next request already sees no reach through a group.
/// Call it from every mutation that can remove a manager role. Returns the `removed:<id>` audit
/// fields of the groups that went.
async fn clear_managed_groups_if_no_manager(
    conn: &mut PgConnection,
    person_id: Uuid,
    by: Option<Uuid>,
) -> Result<Vec<String>> {
    if role::roles_of(&mut *conn, person_id)
        .await?
        .iter()
        .any(|r| r.role == Role::Manager)
    {
        return Ok(Vec::new());
    }
    let (_, removed) = steering_group::set_managed(conn, person_id, &[], by).await?;
    Ok(removed
        .iter()
        .map(|id| format!("removed_managed_group:{id}"))
        .collect())
}

/// The steering groups a person is responsible for as a manager (also deactivated ones), for the
/// person panel. Admins and HR only; an unknown person is `NotFound`.
pub async fn managed_steering_groups(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
) -> Result<Vec<SteeringGroupOption>> {
    if !scope.can_view_all_sites() {
        return Err(StaffError::Forbidden);
    }
    person::get_person(env.pool, env.keys, person_id)
        .await?
        .ok_or(StaffError::NotFound)?;
    let managed = steering_group::managed_by(env.pool, person_id).await?;
    steering_groups::options_of(env, false, &managed).await
}

/// Makes `group_ids` the steering groups a manager is responsible for: they see and check the days
/// of those groups on every site (never identity, contract or messages). Admins and HR, on people
/// they may manage (see [`may_manage_identity`]), who hold the manager role (`Invalid("role")` otherwise);
/// a group that is new for the person must exist and be active (`Conflict("inactive")`), one the
/// person already has may stay. Everything is checked inside the transaction, under the
/// admin-change lock; the audit row (only written for a change) holds `added:<id>` and
/// `removed:<id>`.
pub async fn set_managed_steering_groups(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    group_ids: Vec<Uuid>,
) -> Result<()> {
    if !scope.can_view_all_sites() {
        return Err(StaffError::Forbidden);
    }
    let mut tx = begin(env).await?;
    role::lock_admin_changes(&mut tx).await?;
    let roles = roles_for_change(env, scope, &mut tx, person_id, Right::Identity).await?;
    if !roles.iter().any(|r| r.role == Role::Manager) {
        return Err(StaffError::Invalid("role"));
    }
    let current = steering_group::managed_by(&mut *tx, person_id).await?;
    // Only a group that is new for the person must be active; `set_managed` does the rest.
    for id in group_ids.iter().filter(|id| !current.contains(id)) {
        let group = steering_group::get_for_share(&mut tx, *id)
            .await?
            .ok_or(StaffError::NotFound)?;
        if !group.active {
            return Err(StaffError::Conflict("inactive"));
        }
    }
    let (added, removed) =
        steering_group::set_managed(&mut tx, person_id, &group_ids, Some(scope.person_id)).await?;
    if !added.is_empty() || !removed.is_empty() {
        let fields: Vec<String> = added
            .iter()
            .map(|id| format!("added:{id}"))
            .chain(removed.iter().map(|id| format!("removed:{id}")))
            .collect();
        let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
        audit(
            &mut *tx,
            scope,
            "person.steering_groups_managed_changed",
            "person",
            person_id,
            &fields,
        )
        .await?;
    }
    commit(tx).await
}

/// Replaces the schools of a person. Admins and HR may set any existing sites; managers only sites they
/// manage, on employees they may manage, and never an empty set (that would hide the person
/// from them). New schools must be active and get the person's current site role (manager if
/// they have one, otherwise employee). Someone whose only roles are school roles keeps at least
/// one school. Everything is checked again inside the transaction, under the admin-change lock.
pub async fn set_person_sites(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    site_ids: Vec<Uuid>,
) -> Result<()> {
    set_person_sites_gap(env, scope, person_id, site_ids, std::future::ready(())).await
}

/// [`set_person_sites`] with the same test seam as [`set_person_role_gap`].
async fn set_person_sites_gap(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    site_ids: Vec<Uuid>,
    gap: impl Future<Output = ()>,
) -> Result<()> {
    let mut wanted = site_ids;
    wanted.sort();
    wanted.dedup();
    for id in &wanted {
        check_site(scope, *id)?;
    }
    check_person(env, scope, person_id).await?;
    if !scope.can_view_all_sites() && wanted.is_empty() {
        return Err(StaffError::Invalid("site"));
    }
    gap.await;
    let mut tx = begin(env).await?;
    role::lock_admin_changes(&mut tx).await?;
    let current = roles_for_change(env, scope, &mut tx, person_id, Right::Identity).await?;
    let holds = |site: Uuid| {
        current
            .iter()
            .any(|r| r.role != Role::Admin && r.site_id == Some(site))
    };
    for id in &wanted {
        // A school the person already works at may stay, even if it was deactivated since.
        if holds(*id) {
            site::get_site_for_share(&mut tx, env.keys, *id)
                .await?
                .ok_or(StaffError::NotFound)?;
        } else {
            active_site_for_share(env, &mut tx, *id).await?;
        }
    }
    if wanted.is_empty()
        && !current
            .iter()
            .any(|r| matches!(r.role, Role::Admin | Role::Hr))
    {
        return Err(StaffError::Invalid("site"));
    }
    let kind = if current.iter().any(|r| r.role == Role::Manager) {
        Role::Manager
    } else {
        Role::Employee
    };
    let mut details = vec!["site_id".to_string()];
    for r in current.iter().filter(|r| r.role != Role::Admin) {
        if let Some(site) = r.site_id.filter(|s| !wanted.contains(s))
            && role::revoke(&mut *tx, person_id, r.role, Some(site)).await?
        {
            details.push(format!("removed:{site}"));
        }
    }
    for site in wanted.iter().filter(|s| !holds(**s)) {
        if role::assign(
            &mut *tx,
            person_id,
            kind,
            Some(*site),
            Some(scope.person_id),
        )
        .await?
        {
            details.push(format!("added:{site}"));
        }
    }
    details.extend(
        clear_managed_groups_if_no_manager(&mut tx, person_id, Some(scope.person_id)).await?,
    );
    if details.len() > 1 {
        let fields: Vec<&str> = details.iter().map(String::as_str).collect();
        audit(
            &mut *tx,
            scope,
            "person.sites_changed",
            "person",
            person_id,
            &fields,
        )
        .await?;
    }
    commit(tx).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{auth, session};
    use crypto::generate_key_line;
    use domain::{FollowUpPeriod, SignalOverrides, SignalSettings};
    const ORIGIN: &str = "https://tijd.example.org";
    const BRU: Tz = chrono_tz::Europe::Brussels;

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
            app_origin: ORIGIN,
        }
    }

    /// A passkey check that just happened.
    fn fresh() -> Reauth {
        let now = Utc::now();
        Reauth::new(Some(now), now)
    }

    fn form(name: &str) -> SiteFormDto {
        SiteFormDto {
            id: None,
            name: name.to_string(),
            address: "Voorbeeldstraat 1".to_string(),
            lat: 51.0,
            lng: 4.0,
            radius_m: 120,
            break_minutes: 30,
            break_after_minutes: 360,
            missing_start_off: false,
            missing_start_after: None,
            missing_stop_after_minutes: None,
            difference_margin_minutes: None,
            follow_up_period: None,
        }
    }

    fn ts(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 10, h, m, 0).unwrap()
    }

    fn event(kind: EventKind, at: DateTime<Utc>, zone: ZoneStatus) -> EventRow {
        EventRow {
            id: Uuid::new_v4(),
            person_id: Uuid::nil(),
            kind,
            server_ts: at,
            site_id: None,
            zone_status: zone,
        }
    }

    // --- pure logic ---

    #[test]
    fn name_is_trimmed_and_bounded() {
        assert_eq!(validate_name("  Jan Peeters ").unwrap(), "Jan Peeters");
        assert!(validate_name("   ").is_err());
        assert!(validate_name("").is_err());
        assert!(validate_name(&"x".repeat(100)).is_ok());
        assert!(validate_name(&"x".repeat(101)).is_err());
        assert!(validate_name(&"é".repeat(100)).is_ok());
    }

    #[test]
    fn site_form_ranges() {
        assert!(validate_site_form(&form("School")).is_ok());
        let bad = |f: &dyn Fn(&mut SiteFormDto)| {
            let mut x = form("School");
            f(&mut x);
            validate_site_form(&x).is_err()
        };
        assert!(bad(&|x| x.name = " ".into()));
        assert!(bad(&|x| x.lat = 90.1));
        assert!(bad(&|x| x.lat = f64::NAN));
        assert!(bad(&|x| x.lng = -180.1));
        assert!(bad(&|x| x.radius_m = 9));
        assert!(bad(&|x| x.radius_m = 5001));
        assert!(bad(&|x| x.break_minutes = 241));
        assert!(bad(&|x| x.break_after_minutes = 721));
        let mut edge = form("School");
        edge.lat = -90.0;
        edge.lng = 180.0;
        edge.radius_m = 10;
        edge.break_minutes = 0;
        edge.break_after_minutes = 720;
        assert!(validate_site_form(&edge).is_ok());
    }

    #[test]
    fn site_form_empty_address_becomes_none() {
        let mut f = form("School");
        f.address = "  ".into();
        assert_eq!(validate_site_form(&f).unwrap().address, None);
    }

    #[test]
    fn day_bounds_follow_the_org_timezone() {
        // 23:30 UTC on 9 March is already 00:30 on 10 March in Brussels (CET).
        let (from, to) = day_bounds(Utc.with_ymd_and_hms(2026, 3, 9, 23, 30, 0).unwrap(), BRU);
        assert_eq!(from, Utc.with_ymd_and_hms(2026, 3, 9, 23, 0, 0).unwrap());
        assert_eq!(to, Utc.with_ymd_and_hms(2026, 3, 10, 23, 0, 0).unwrap());
    }

    fn eff(kind: EventKind, at: DateTime<Utc>) -> EffectiveEvent {
        EffectiveEvent {
            key: Uuid::new_v4(),
            event: Event { kind, at },
            corrected: false,
        }
    }

    fn zone_of(e: &EffectiveEvent, zone: ZoneStatus) -> (Uuid, ZoneStatus) {
        (e.key, zone)
    }

    fn status(effective: &[EffectiveEvent], zones: &HashMap<Uuid, ZoneStatus>) -> TodayStatusDto {
        day_status(effective, zones, BRU).today
    }

    #[test]
    fn status_without_events_is_not_started() {
        assert_eq!(status(&[], &HashMap::new()), TodayStatusDto::NotStarted);
    }

    #[test]
    fn status_uses_latest_effective_event_in_local_time() {
        let start = eff(EventKind::Start, ts(6, 42));
        let stop = eff(EventKind::Stop, ts(15, 5));
        let zones = HashMap::from([
            zone_of(&start, ZoneStatus::InZone),
            zone_of(&stop, ZoneStatus::InZone),
        ]);
        assert_eq!(
            status(std::slice::from_ref(&start), &zones),
            TodayStatusDto::Started("07:42".into())
        );
        // Order of the input must not matter.
        assert_eq!(
            status(&[stop, start], &zones),
            TodayStatusDto::Stopped("16:05".into())
        );
    }

    #[test]
    fn status_flags_a_recorded_start_outside_the_zone_with_its_note() {
        for zone in [
            ZoneStatus::OutOfZone,
            ZoneStatus::Uncertain,
            ZoneStatus::NoLocation,
        ] {
            let e = eff(EventKind::Start, ts(7, 0));
            let zones = HashMap::from([zone_of(&e, zone)]);
            let status = day_status(std::slice::from_ref(&e), &zones, BRU);
            assert_eq!(status.today, TodayStatusDto::OutOfZone("08:00".into()));
            assert_eq!(status.flagged, Some(e.key), "the note explains this event");
        }
        // A corrected time has no zone check: never flagged.
        let moved = EffectiveEvent {
            key: Uuid::new_v4(),
            event: Event {
                kind: EventKind::Start,
                at: ts(7, 0),
            },
            corrected: true,
        };
        let zones = HashMap::from([zone_of(&moved, ZoneStatus::OutOfZone)]);
        let status = day_status(std::slice::from_ref(&moved), &zones, BRU);
        assert_eq!(status.today, TodayStatusDto::Started("08:00".into()));
        assert_eq!(status.flagged, None);
    }

    #[test]
    fn a_forgotten_stop_names_the_day_and_time_of_the_open_start() {
        // 10 March 2026 is a Tuesday; 06:42 UTC is 07:42 in Brussels.
        assert_eq!(
            forgotten_stop(ts(6, 42), BRU),
            TodayStatusDto::MissingStop {
                since: "di 10/03 07:42".into()
            }
        );
    }

    #[test]
    fn enrollment_url_uses_origin() {
        assert_eq!(
            enrollment_url("https://tijd.example.org", "abc_-"),
            "https://tijd.example.org/koppel#abc_-"
        );
        assert_eq!(
            enrollment_url("https://tijd.example.org/", "abc"),
            "https://tijd.example.org/koppel#abc"
        );
    }

    #[test]
    fn qr_is_an_svg_with_dark_modules_and_min_size() {
        let svg = qr_svg("https://tijd.example.org/koppel#abc").unwrap();
        assert!(svg.contains("<svg"));
        assert!(svg.contains("#111111"));
        assert!(svg.contains("width=\"") && !svg.contains("width=\"0\""));
    }

    // --- database ---

    struct Seed {
        site_a: Uuid,
        site_b: Uuid,
        admin: StaffScope,
        mgr_a: StaffScope,
        mgr_a_id: Uuid,
        emp_a: Uuid,
        emp_b: Uuid,
    }

    async fn mk_person(pool: &PgPool, k: &Keys, name: &str) -> Uuid {
        person::create_person(pool, &k.0, &k.1, name, None)
            .await
            .unwrap()
            .id
    }

    async fn mk_site(pool: &PgPool, k: &Keys, name: &str) -> Uuid {
        let input = validate_site_form(&form(name)).unwrap();
        site::create_site(pool, &k.0, &input).await.unwrap().id
    }

    async fn seed(pool: &PgPool, k: &Keys) -> Seed {
        let site_a = mk_site(pool, k, "School A").await;
        let site_b = mk_site(pool, k, "School B").await;
        let admin_id = mk_person(pool, k, "Ada Admin").await;
        role::assign(pool, admin_id, Role::Admin, None, None)
            .await
            .unwrap();
        let mgr_a_id = mk_person(pool, k, "Mia Manager").await;
        role::assign(pool, mgr_a_id, Role::Manager, Some(site_a), None)
            .await
            .unwrap();
        let emp_a = mk_person(pool, k, "Eva Employee").await;
        role::assign(pool, emp_a, Role::Employee, Some(site_a), None)
            .await
            .unwrap();
        let emp_b = mk_person(pool, k, "Bob Employee").await;
        role::assign(pool, emp_b, Role::Employee, Some(site_b), None)
            .await
            .unwrap();
        let admin =
            role::scope_from_roles(admin_id, &role::roles_of(pool, admin_id).await.unwrap())
                .unwrap();
        let mgr_a =
            role::scope_from_roles(mgr_a_id, &role::roles_of(pool, mgr_a_id).await.unwrap())
                .unwrap();
        // The tests work on fixed dates in the past: the people were created long before those.
        backdate_people(pool).await;
        Seed {
            site_a,
            site_b,
            admin,
            mgr_a,
            mgr_a_id,
            emp_a,
            emp_b,
        }
    }

    async fn backdate_people(pool: &PgPool) {
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00'")
            .execute(pool)
            .await
            .unwrap();
    }

    async fn audit_actions(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT action FROM audit_log ORDER BY at, id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn staff_context_lists_managed_or_all_sites(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let ctx = staff_context(&e, &s.mgr_a).await.unwrap();
        assert_eq!(ctx.first_name, "Mia");
        assert!(!ctx.is_admin && !ctx.is_hr);
        assert_eq!(ctx.sites.len(), 1);
        assert_eq!(ctx.sites[0].id, s.site_a);
        assert_eq!(ctx.timezone, "Europe/Brussels");
        assert_eq!(ctx.notices, NoticeAudience::Manager);
        let ctx = staff_context(&e, &s.admin).await.unwrap();
        assert!(ctx.is_admin);
        assert_eq!(ctx.sites.len(), 2);
        // An admin without a manager or HR role gets no notices, so no card.
        assert_eq!(ctx.notices, NoticeAudience::None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn manager_cannot_view_other_site(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        assert_eq!(
            today_overview(&e, &s.mgr_a, Some(s.site_b), Utc::now())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn today_overview_counts_and_lists(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let o = today_overview(&e, &s.mgr_a, Some(s.site_a), Utc::now())
            .await
            .unwrap();
        assert_eq!(
            (o.working, o.not_started, o.out_of_zone, o.not_stopped),
            (0, 1, 0, 0)
        );
        assert_eq!(o.attention.len(), 1);
        assert_eq!(o.attention[0].id, s.emp_a);
        assert_eq!(o.attention[0].name, "Eva Employee");
        assert_eq!(o.attention[0].today, TodayStatusDto::NotStarted);
        assert!(o.working_rows.is_empty());
        sqlx::query(
            "INSERT INTO time_event (id, person_id, kind, server_ts, zone_status, site_id)              VALUES ($1, $2, 'start', now(), 'out_of_zone', $3)",
        )
        .bind(Uuid::new_v4())
        .bind(s.emp_a)
        .bind(s.site_a)
        .execute(&pool)
        .await
        .unwrap();
        let o = today_overview(&e, &s.admin, Some(s.site_a), Utc::now())
            .await
            .unwrap();
        assert_eq!(
            (o.working, o.not_started, o.out_of_zone, o.not_stopped),
            (0, 0, 1, 0)
        );
        assert!(matches!(o.attention[0].today, TodayStatusDto::OutOfZone(_)));
        // A start in the zone counts as working and is listed under "working".
        sqlx::query(
            "INSERT INTO time_event (id, person_id, kind, server_ts, zone_status, site_id)              VALUES ($1, $2, 'start', now(), 'in_zone', $3)",
        )
        .bind(Uuid::new_v4())
        .bind(s.emp_b)
        .bind(s.site_b)
        .execute(&pool)
        .await
        .unwrap();
        let o = today_overview(&e, &s.admin, None, Utc::now())
            .await
            .unwrap();
        assert_eq!(
            (o.working, o.not_started, o.out_of_zone, o.not_stopped),
            (1, 0, 1, 0)
        );
        assert_eq!(o.working_rows[0].id, s.emp_b);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn today_overview_shows_the_note_of_an_out_of_zone_start(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let mut ids = Vec::new();
        for (person, site, zone) in [
            (s.emp_a, s.site_a, "out_of_zone"),
            (s.emp_b, s.site_b, "in_zone"),
        ] {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO time_event (id, person_id, kind, server_ts, zone_status, site_id) \
                 VALUES ($1, $2, 'start', now(), $3, $4)",
            )
            .bind(id)
            .bind(person)
            .bind(zone)
            .bind(site)
            .execute(&pool)
            .await
            .unwrap();
            ids.push((person, id));
        }
        for (person, id) in &ids {
            store::repo::clock_note::add(&pool, &k.0, *id, *person, "uitstap met de klas")
                .await
                .unwrap();
        }
        let o = today_overview(&e, &s.mgr_a, Some(s.site_a), Utc::now())
            .await
            .unwrap();
        assert!(matches!(o.attention[0].today, TodayStatusDto::OutOfZone(_)));
        assert_eq!(o.attention[0].note.as_deref(), Some("uitstap met de klas"));
        // Only a flagged start shows its note.
        let o = today_overview(&e, &s.admin, None, Utc::now())
            .await
            .unwrap();
        let bob = o.working_rows.iter().find(|r| r.id == s.emp_b).unwrap();
        assert_eq!(bob.note, None);
    }

    async fn insert_event(
        pool: &PgPool,
        person: Uuid,
        site: Uuid,
        kind: &str,
        at: DateTime<Utc>,
    ) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO time_event (id, person_id, kind, server_ts, zone_status, site_id) \
             VALUES ($1, $2, $3, $4, 'in_zone', $5)",
        )
        .bind(id)
        .bind(person)
        .bind(kind)
        .bind(at)
        .bind(site)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    /// A day started at 07:30 UTC and stopped at `stop`; returns the id of the stop.
    async fn stopped_day(pool: &PgPool, person: Uuid, site: Uuid, stop: (u32, u32)) -> Uuid {
        insert_event(pool, person, site, "start", ts(7, 30)).await;
        insert_event(pool, person, site, "stop", ts(stop.0, stop.1)).await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn today_overview_lists_an_early_stop_with_its_reason_for_the_managers_in_scope(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let mut conn = pool.acquire().await.unwrap();
        for person in [s.emp_a, s.emp_b] {
            contract::set_schedule(&mut conn, person, &[480; 7])
                .await
                .unwrap();
        }
        drop(conn);
        settings::update_signals(
            &pool,
            &SignalSettings {
                difference_margin_minutes: 5,
                ..SignalSettings::default()
            },
        )
        .await
        .unwrap();
        let now = ts(20, 0);
        // 07:30-15:35 less the 30 minute break is 455 against 480: 25 minutes early. The other
        // school stops within the margin.
        let early = stopped_day(&pool, s.emp_a, s.site_a, (15, 35)).await;
        stopped_day(&pool, s.emp_b, s.site_b, (15, 57)).await;
        store::repo::clock_note::add(&pool, &k.0, early, s.emp_a, "dokter")
            .await
            .unwrap();
        let o = today_overview(&e, &s.mgr_a, None, now).await.unwrap();
        assert_eq!(o.attention.len(), 1);
        let row = &o.attention[0];
        assert_eq!(row.id, s.emp_a);
        assert_eq!(row.stop_deviation, Some(StopDeviation::Early(25)));
        assert_eq!(row.note.as_deref(), Some("dokter"));
        // The admin sees the early stop only: the one within the margin gives no signal.
        let o = today_overview(&e, &s.admin, None, now).await.unwrap();
        assert_eq!(
            o.attention.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![s.emp_a]
        );
        // The manager of school A may not ask for school B.
        assert!(
            today_overview(&e, &s.mgr_a, Some(s.site_b), now)
                .await
                .is_err()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_personal_break_decides_when_a_forgotten_stop_is_nudged(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // The test day lies in the past: the person existed long before it.
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00' WHERE id = $1")
            .bind(s.emp_a)
            .execute(&pool)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        contract::set_schedule(&mut conn, s.emp_a, &[480; 7])
            .await
            .unwrap();
        insert_event(&pool, s.emp_a, s.site_a, "start", ts(7, 30)).await;
        // 07:30-16:15 is 525 gross: 495 net with the school's 30 minutes, which is short of the
        // contract plus the grace; without a break it is 525, which is past it.
        let now = ts(16, 15);
        let nudge = || async { day_statuses(&e, &[s.emp_a], now).await.unwrap()[0].forgot_stop };
        assert_eq!(nudge().await, None);
        // Tuesday: no break.
        contract::set_breaks(
            &mut conn,
            s.emp_a,
            &[None, Some(0), None, None, None, None, None],
        )
        .await
        .unwrap();
        assert_eq!(nudge().await, Some(ts(7, 30)));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn today_overview_none_is_limited_to_the_scope(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // The manager of school A never sees the employee of school B, the admin sees both.
        let o = today_overview(&e, &s.mgr_a, None, Utc::now())
            .await
            .unwrap();
        assert_eq!(
            o.attention.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![s.emp_a]
        );
        let o = today_overview(&e, &s.admin, None, Utc::now())
            .await
            .unwrap();
        assert_eq!(o.not_started, 2);
        // Deactivated people are not counted.
        set_person_active(&e, &s.admin, s.emp_b, false)
            .await
            .unwrap();
        let o = today_overview(&e, &s.admin, None, Utc::now())
            .await
            .unwrap();
        assert_eq!(o.not_started, 1);
    }

    /// Contract time on Tuesday 10 March 2026, the day of `ts`.
    async fn contract_tuesday(pool: &PgPool, person_id: Uuid) {
        let mut conn = pool.acquire().await.unwrap();
        contract::set_schedule(&mut conn, person_id, &[0, 456, 0, 0, 0, 0, 0])
            .await
            .unwrap();
    }

    fn status_of(o: &TodayOverviewDto, id: Uuid) -> TodayStatusDto {
        o.attention
            .iter()
            .chain(&o.working_rows)
            .find(|r| r.id == id)
            .unwrap()
            .today
            .clone()
    }

    fn listed(o: &TodayOverviewDto, id: Uuid) -> bool {
        o.attention
            .iter()
            .chain(&o.working_rows)
            .any(|r| r.id == id)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_off_gives_no_missing_start_for_the_people_it_covers(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        contract_tuesday(&pool, s.emp_a).await;
        contract_tuesday(&pool, s.emp_b).await;
        let today = chrono::NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        // School A is closed today: its employee gets no signal and is not listed as not started;
        // the other school still has its signal.
        let off = days_off::create(&e, &s.admin, Some(s.site_a), today, today, "Studiedag")
            .await
            .unwrap();
        let o = today_overview(&e, &s.admin, None, ts(9, 0)).await.unwrap();
        assert!(!listed(&o, s.emp_a));
        assert_eq!(
            status_of(&o, s.emp_b),
            TodayStatusDto::MissingStart {
                since: "10:00".into()
            }
        );
        assert_eq!((o.not_started, o.signals), (1, 1));
        assert_eq!(today_signal_count(&e, &s.admin, ts(9, 0)).await.unwrap(), 1);
        // A day off of the whole organisation covers both.
        days_off::create(&e, &s.admin, None, today, today, "Feestdag")
            .await
            .unwrap();
        let o = today_overview(&e, &s.admin, None, ts(9, 0)).await.unwrap();
        assert!(!listed(&o, s.emp_a) && !listed(&o, s.emp_b));
        assert_eq!((o.not_started, o.signals), (0, 0));
        // Deleting them brings the signals back.
        days_off::delete(&e, &s.admin, off.id).await.unwrap();
        let all: Vec<Uuid> = days_off::list(&e, &s.admin, ts(9, 0))
            .await
            .unwrap()
            .into_iter()
            .map(|d| d.id)
            .collect();
        assert_eq!(all.len(), 1);
        days_off::delete(&e, &s.admin, all[0]).await.unwrap();
        let o = today_overview(&e, &s.admin, None, ts(9, 0)).await.unwrap();
        assert_eq!((o.not_started, o.signals), (2, 2));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_off_gives_no_early_stop(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let mut conn = pool.acquire().await.unwrap();
        contract::set_schedule(&mut conn, s.emp_a, &[480; 7])
            .await
            .unwrap();
        drop(conn);
        let now = ts(20, 0);
        // 455 worked against 480: 25 minutes early.
        stopped_day(&pool, s.emp_a, s.site_a, (15, 35)).await;
        // Only Eva's stop matters here; the other employee has not started and is listed too.
        let deviation = |o: &TodayOverviewDto| {
            o.attention
                .iter()
                .find(|r| r.id == s.emp_a)
                .map(|r| r.stop_deviation)
        };
        let o = today_overview(&e, &s.admin, None, now).await.unwrap();
        assert_eq!(deviation(&o), Some(Some(StopDeviation::Early(25))));
        // The first event was recorded at school A: a day off of school B changes nothing, one
        // of school A removes the signal.
        let today = chrono::NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        days_off::create(&e, &s.admin, Some(s.site_b), today, today, "Studiedag")
            .await
            .unwrap();
        let o = today_overview(&e, &s.admin, None, now).await.unwrap();
        assert_eq!(deviation(&o), Some(Some(StopDeviation::Early(25))));
        days_off::create(&e, &s.admin, Some(s.site_a), today, today, "Studiedag")
            .await
            .unwrap();
        let o = today_overview(&e, &s.admin, None, now).await.unwrap();
        assert_eq!(deviation(&o), None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn today_overview_signals_a_missing_start_by_scope(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        contract_tuesday(&pool, s.emp_a).await;
        contract_tuesday(&pool, s.emp_b).await;
        // Half past nine local time: the signal time of 10:00 has not passed.
        let o = today_overview(&e, &s.admin, None, ts(8, 30)).await.unwrap();
        assert_eq!(status_of(&o, s.emp_a), TodayStatusDto::NotStarted);
        assert_eq!(o.signals, 0);
        // At ten exactly it counts; the manager of school A only sees their own school.
        let o = today_overview(&e, &s.mgr_a, None, ts(9, 0)).await.unwrap();
        assert_eq!(
            o.attention.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![s.emp_a]
        );
        assert_eq!(
            o.attention[0].today,
            TodayStatusDto::MissingStart {
                since: "10:00".into()
            }
        );
        assert_eq!((o.not_started, o.signals), (1, 1));
        let o = today_overview(&e, &s.admin, None, ts(9, 0)).await.unwrap();
        assert_eq!((o.not_started, o.signals), (2, 2));
        assert_eq!(o.attention.len(), 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_site_override_wins_over_the_organisation(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        contract_tuesday(&pool, s.emp_a).await;
        contract_tuesday(&pool, s.emp_b).await;
        site::set_signals(
            &pool,
            s.site_b,
            SignalOverrides {
                missing_start_after: chrono::NaiveTime::from_hms_opt(11, 0, 0),
                ..SignalOverrides::default()
            },
        )
        .await
        .unwrap();
        // 10:30 local time: school A follows the organisation (10:00), school B its own 11:00.
        let o = today_overview(&e, &s.admin, None, ts(9, 30)).await.unwrap();
        assert_eq!(
            status_of(&o, s.emp_a),
            TodayStatusDto::MissingStart {
                since: "10:00".into()
            }
        );
        assert_eq!(status_of(&o, s.emp_b), TodayStatusDto::NotStarted);
        assert_eq!(o.signals, 1);
        let o = today_overview(&e, &s.admin, None, ts(10, 0)).await.unwrap();
        assert_eq!(
            status_of(&o, s.emp_b),
            TodayStatusDto::MissingStart {
                since: "11:00".into()
            }
        );
        assert_eq!(o.signals, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_switched_off_start_signal_shows_nothing(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        contract_tuesday(&pool, s.emp_a).await;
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
        let o = today_overview(&e, &s.admin, None, ts(13, 0)).await.unwrap();
        assert_eq!(status_of(&o, s.emp_a), TodayStatusDto::NotStarted);
        assert_eq!(o.signals, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_open_start_becomes_a_missing_stop_after_the_configured_time(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        time_event::append(
            &pool,
            &k.0,
            time_event::NewEvent {
                person_id: s.emp_a,
                kind: EventKind::Start,
                server_ts: ts(6, 0),
                client_ts: None,
                site_id: Some(s.site_a),
                location: None,
                zone_status: ZoneStatus::InZone,
                source: "personal",
            },
        )
        .await
        .unwrap();
        // 17:59 local time: open for 10 h 59 min, still at work.
        let o = today_overview(&e, &s.admin, Some(s.site_a), ts(16, 59))
            .await
            .unwrap();
        assert_eq!(
            o.working_rows[0].today,
            TodayStatusDto::Started("07:00".into())
        );
        assert_eq!(o.signals, 0);
        // 19:00 local time: exactly 720 minutes after the start.
        let o = today_overview(&e, &s.admin, Some(s.site_a), ts(18, 0))
            .await
            .unwrap();
        assert_eq!(
            o.attention[0].today,
            TodayStatusDto::MissingStop {
                since: "07:00".into()
            }
        );
        assert_eq!((o.not_stopped, o.signals), (1, 1));
        assert!(o.working_rows.is_empty());
        // A stop added by a correction ends the signal.
        correction::append(
            &pool,
            &k.0,
            &correction::NewCorrection {
                person_id: s.emp_a,
                target: correction::Target::None,
                kind: EventKind::Stop,
                corrected_ts: ts(15, 0),
                voids_event: false,
                reason: "vergat uit te klokken".into(),
                created_by: s.admin.person_id,
            },
        )
        .await
        .unwrap();
        let o = today_overview(&e, &s.admin, Some(s.site_a), ts(18, 0))
            .await
            .unwrap();
        // The effective events decide: the day is stopped, so Eva is in no list.
        assert!(o.attention.is_empty() && o.working_rows.is_empty());
        assert_eq!(o.signals, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn people_are_scoped_and_flag_what_may_be_managed(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let both = two_site_employee(&pool, &k, &s).await;
        passkey::insert(&pool, s.emp_a, b"emp-a", serde_json::json!({}))
            .await
            .unwrap();
        // Admin: everyone, optionally by site.
        let all = people(&e, &s.admin, None, None, Utc::now()).await.unwrap();
        assert_eq!(all.len(), 5);
        let in_b = people(&e, &s.admin, Some(s.site_b), None, Utc::now())
            .await
            .unwrap();
        let mut ids: Vec<_> = in_b.iter().map(|p| p.id).collect();
        ids.sort();
        let mut want = vec![s.emp_b, both];
        want.sort();
        assert_eq!(ids, want);
        // Manager of A: the people of A, read-only for managers and for people of other sites too.
        let mine = people(&e, &s.mgr_a, None, None, Utc::now()).await.unwrap();
        let row = |id| mine.iter().find(|p| p.id == id).unwrap();
        assert_eq!(mine.len(), 3);
        assert!(!mine.iter().any(|p| p.id == s.emp_b));
        assert!(row(s.emp_a).can_manage && row(s.emp_a).device_linked);
        assert!(!row(both).can_manage);
        assert!(!row(s.mgr_a_id).can_manage);
        assert!(all.iter().all(|p| p.can_manage));
        assert_eq!(
            people(&e, &s.mgr_a, Some(s.site_b), None, Utc::now())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
    }

    /// Adds an employee, the old `add_member` call shape.
    async fn add_member(
        e: &StaffEnv<'_>,
        scope: &StaffScope,
        site: Uuid,
        name: &str,
    ) -> Result<TeamMemberDto> {
        add_person_with_role(e, scope, name, RoleDto::Employee, Some(site)).await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_adds_a_manager_or_an_admin_in_one_transaction(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let m = add_person_with_role(
            &e,
            &s.admin,
            "Mara Manager",
            RoleDto::Manager,
            Some(s.site_b),
        )
        .await
        .unwrap();
        assert_eq!(
            role::roles_of(&pool, m.id).await.unwrap(),
            vec![role::RoleAssignment {
                role: Role::Manager,
                site_id: Some(s.site_b)
            }]
        );
        let a = add_person_with_role(&e, &s.admin, "Adam Admin", RoleDto::Admin, None)
            .await
            .unwrap();
        assert_eq!(
            role::roles_of(&pool, a.id).await.unwrap(),
            vec![role::RoleAssignment {
                role: Role::Admin,
                site_id: None
            }]
        );
        // Rows of one transaction share their timestamp, so compare without order.
        let mut actions = audit_actions(&pool).await;
        actions.sort();
        assert_eq!(
            actions,
            vec![
                "person.created",
                "person.created",
                "role.changed",
                "role.changed"
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn manager_may_only_add_employees_at_own_sites(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        for (role, site) in [(RoleDto::Manager, Some(s.site_a)), (RoleDto::Admin, None)] {
            assert_eq!(
                add_person_with_role(&e, &s.mgr_a, "Nina", role, site)
                    .await
                    .unwrap_err(),
                StaffError::Forbidden
            );
        }
        assert_eq!(
            add_person_with_role(&e, &s.mgr_a, "Nina", RoleDto::Employee, Some(s.site_b))
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        assert!(audit_actions(&pool).await.is_empty());
        let people: i64 = sqlx::query_scalar("SELECT count(*) FROM person WHERE created_by = $1")
            .bind(s.mgr_a_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(people, 0, "nothing was created");
        assert!(
            add_person_with_role(&e, &s.mgr_a, "Nina", RoleDto::Employee, Some(s.site_a))
                .await
                .is_ok()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn school_rules_per_role(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        for role in [RoleDto::Employee, RoleDto::Manager] {
            assert!(matches!(
                add_person_with_role(&e, &s.admin, "Nina", role, None).await,
                Err(StaffError::Invalid("site"))
            ));
        }
        assert!(matches!(
            add_person_with_role(&e, &s.admin, "Nina", RoleDto::Admin, Some(s.site_a)).await,
            Err(StaffError::Invalid("site"))
        ));
        assert!(audit_actions(&pool).await.is_empty());
        assert!(
            add_person_with_role(&e, &s.admin, "Nina", RoleDto::Admin, None)
                .await
                .is_ok()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_failing_role_assignment_rolls_the_person_back(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let before: i64 = sqlx::query_scalar("SELECT count(*) FROM person")
            .fetch_one(&pool)
            .await
            .unwrap();
        // Every new role assignment now fails, after the person row was inserted.
        sqlx::query("ALTER TABLE role_assignment ADD CONSTRAINT no_roles CHECK (false) NOT VALID")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            add_person_with_role(&e, &s.admin, "Nina", RoleDto::Admin, None)
                .await
                .is_err()
        );
        let after: i64 = sqlx::query_scalar("SELECT count(*) FROM person")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(before, after);
        assert!(audit_actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn add_member_creates_person_role_and_audit(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let dto = add_member(&e, &s.mgr_a, s.site_a, "  Nina Nieuw ")
            .await
            .unwrap();
        assert_eq!(dto.name, "Nina Nieuw");
        assert!(dto.active && !dto.device_linked);
        assert_eq!(dto.today, TodayStatusDto::NotStarted);
        let roles = role::roles_of(&pool, dto.id).await.unwrap();
        assert_eq!(
            roles,
            vec![role::RoleAssignment {
                role: Role::Employee,
                site_id: Some(s.site_a)
            }]
        );
        assert_eq!(audit_actions(&pool).await, vec!["person.created"]);
        let (actor, entity_id): (Option<Uuid>, Option<Uuid>) =
            sqlx::query_as("SELECT actor_id, entity_id FROM audit_log")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(actor, Some(s.mgr_a_id));
        assert_eq!(entity_id, Some(dto.id));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn add_member_is_scoped_and_validated(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        assert_eq!(
            add_member(&e, &s.mgr_a, s.site_b, "Nina")
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        assert!(matches!(
            add_member(&e, &s.mgr_a, s.site_a, "   ").await,
            Err(StaffError::Invalid(_))
        ));
        assert!(matches!(
            add_member(&e, &s.mgr_a, s.site_a, &"x".repeat(101)).await,
            Err(StaffError::Invalid(_))
        ));
        assert_eq!(
            add_member(&e, &s.admin, Uuid::new_v4(), "Nina")
                .await
                .unwrap_err(),
            StaffError::NotFound
        );
        assert!(audit_actions(&pool).await.is_empty());
        assert!(add_member(&e, &s.admin, s.site_b, "Nina").await.is_ok());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deactivate_is_scoped_and_audited(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        assert_eq!(
            set_person_active(&e, &s.mgr_a, s.emp_b, false)
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        assert!(person::is_active(&pool, s.emp_b).await.unwrap());
        // A manager may not touch a manager or admin, even if they are an employee of the site.
        assert_eq!(
            set_person_active(&e, &s.mgr_a, s.admin.person_id, false)
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        set_person_active(&e, &s.mgr_a, s.emp_a, false)
            .await
            .unwrap();
        assert!(!person::is_active(&pool, s.emp_a).await.unwrap());
        set_person_active(&e, &s.mgr_a, s.emp_a, true)
            .await
            .unwrap();
        assert!(person::is_active(&pool, s.emp_a).await.unwrap());
        assert_eq!(
            audit_actions(&pool).await,
            vec!["person.deactivated", "person.activated"]
        );
        // Admin may act on anyone but not deactivate themselves.
        assert!(matches!(
            set_person_active(&e, &s.admin, s.admin.person_id, false).await,
            Err(StaffError::Invalid(_))
        ));
        set_person_active(&e, &s.admin, s.emp_b, false)
            .await
            .unwrap();
    }

    async fn rows_of(pool: &PgPool, table: &str, person_id: Uuid) -> i64 {
        // Test-only: `table` is always a literal from the test itself.
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE person_id = $1"
        )))
        .bind(person_id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn person_exists(pool: &PgPool, id: Uuid) -> bool {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM person WHERE id = $1)")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// Everything that is only there because the person was set up.
    const SETUP_TABLES: [&str; 7] = [
        "role_assignment",
        "enrollment_token",
        "passkey",
        "push_subscription",
        "push_notice_sent",
        "work_schedule",
        "email_verification",
    ];

    async fn give_setup_rows(pool: &PgPool, e: &StaffEnv<'_>, s: &Seed, person_id: Uuid) {
        start_enrollment(e, &s.admin, person_id, fresh())
            .await
            .unwrap();
        passkey::insert(pool, person_id, b"setup-passkey", serde_json::json!({}))
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO push_subscription (person_id, endpoint_enc, keys_enc, endpoint_hash) \
             VALUES ($1, '\\x01', '\\x02', '\\x03')",
        )
        .bind(person_id)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO push_notice_sent (person_id, kind, day) VALUES ($1, 'x', now())")
            .bind(person_id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO work_schedule (person_id, weekday, minutes) VALUES ($1, 1, 480)")
            .bind(person_id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO email_verification (person_id, code_hmac, expires_at, issued_on, issued_today) \
             VALUES ($1, '\\x01', now(), now(), 1)",
        )
        .bind(person_id)
        .execute(pool)
        .await
        .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_removes_a_fresh_person_with_all_setup_rows_and_audits(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        give_setup_rows(&pool, &e, &s, s.emp_a).await;
        for table in SETUP_TABLES {
            assert_eq!(rows_of(&pool, table, s.emp_a).await, 1, "{table} before");
        }
        delete_person(&e, &s.mgr_a, s.emp_a, fresh()).await.unwrap();
        for table in SETUP_TABLES {
            assert_eq!(rows_of(&pool, table, s.emp_a).await, 0, "{table}");
        }
        assert!(!person_exists(&pool, s.emp_a).await);
        assert!(
            audit_actions(&pool)
                .await
                .ends_with(&["person.deleted".to_string()])
        );
        assert_eq!(
            delete_person(&e, &s.mgr_a, s.emp_a, fresh())
                .await
                .unwrap_err(),
            // A person who is gone is out of every scope; existence is not revealed.
            StaffError::Forbidden
        );
    }

    /// The person stays complete: the refusal changes nothing, not even their setup rows.
    async fn assert_kept(pool: &PgPool, e: &StaffEnv<'_>, scope: &StaffScope, person_id: Uuid) {
        assert_eq!(
            delete_person(e, scope, person_id, fresh())
                .await
                .unwrap_err(),
            StaffError::Conflict("has_history")
        );
        assert!(person_exists(pool, person_id).await);
        assert!(person::is_active(pool, person_id).await.unwrap());
        assert_eq!(rows_of(pool, "role_assignment", person_id).await, 1);
        assert!(
            !audit_actions(pool)
                .await
                .contains(&"person.deleted".to_string())
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_with_a_registration_is_refused(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        sqlx::query(
            "INSERT INTO time_event (id, person_id, kind, server_ts, zone_status, site_id) \
             VALUES ($1, $2, 'start', now(), 'in_zone', $3)",
        )
        .bind(Uuid::new_v4())
        .bind(s.emp_a)
        .bind(s.site_a)
        .execute(&pool)
        .await
        .unwrap();
        assert_kept(&pool, &e, &s.mgr_a, s.emp_a).await;
        assert_eq!(rows_of(&pool, "time_event", s.emp_a).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_with_other_history_is_refused(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Authored a message.
        sqlx::query("INSERT INTO message (author_id, audience) VALUES ($1, 'organisation')")
            .bind(s.emp_a)
            .execute(&pool)
            .await
            .unwrap();
        assert_kept(&pool, &e, &s.mgr_a, s.emp_a).await;
        // Created another person.
        let made = mk_person(&pool, &k, "Gemaakt Door").await;
        sqlx::query("UPDATE person SET created_by = $1 WHERE id = $2")
            .bind(s.emp_b)
            .bind(made)
            .execute(&pool)
            .await
            .unwrap();
        assert_kept(&pool, &e, &s.admin, s.emp_b).await;
        // Acted in the audit trail, which has no foreign key.
        let actor = mk_person(&pool, &k, "Actor Persoon").await;
        role::assign(&pool, actor, Role::Employee, Some(s.site_a), None)
            .await
            .unwrap();
        audit::record(&pool, Some(actor), "x.y", "person", None, &[])
            .await
            .unwrap();
        assert_kept(&pool, &e, &s.mgr_a, actor).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_in_an_exported_period_of_their_school_is_refused(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        sqlx::query(
            "INSERT INTO export_batch (profile, profile_sha256, period_from, period_to, \
             site_ids, time_basis, row_count, sha256) \
             VALUES ('generic-csv', repeat('a', 64), '2026-01-01', current_date, $1, \
             'registered', 0, repeat('b', 64))",
        )
        .bind(vec![s.site_a])
        .execute(&pool)
        .await
        .unwrap();
        assert_kept(&pool, &e, &s.mgr_a, s.emp_a).await;
        // An export of another school does not concern a person of this one.
        delete_person(&e, &s.admin, s.emp_b, fresh()).await.unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_in_an_exported_steering_group_period_is_refused(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let group = store::repo::steering_group::create(&pool, "1111", "Sturing Een")
            .await
            .unwrap()
            .id;
        let mut conn = pool.acquire().await.unwrap();
        let day = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        store::repo::steering_group::set_link(&mut conn, s.emp_a, None, Some(group), day, None)
            .await
            .unwrap();
        drop(conn);
        // An export per steering group has no sites of its own.
        sqlx::query(
            "INSERT INTO export_batch (profile, profile_sha256, period_from, period_to, \
             site_ids, steering_group_ids, time_basis, row_count, sha256) \
             VALUES ('generic-csv', repeat('a', 64), '2026-01-01', current_date, '{}', $1, \
             'registered', 0, repeat('b', 64))",
        )
        .bind(vec![group])
        .execute(&pool)
        .await
        .unwrap();
        assert_kept(&pool, &e, &s.mgr_a, s.emp_a).await;
        // Somebody without a link to that group is not in the export.
        delete_person(&e, &s.admin, s.emp_b, fresh()).await.unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_in_a_validated_period_is_refused_until_it_is_reopened(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        sqlx::query(
            "INSERT INTO period_validation (site_id, period_start, period_end, validated_by) \
             VALUES ($1, '2026-01-01', current_date, $2)",
        )
        .bind(s.site_a)
        .bind(s.mgr_a_id)
        .execute(&pool)
        .await
        .unwrap();
        assert_kept(&pool, &e, &s.mgr_a, s.emp_a).await;
        sqlx::query("UPDATE period_validation SET reopened_by = $1, reopened_at = now()")
            .bind(s.mgr_a_id)
            .execute(&pool)
            .await
            .unwrap();
        delete_person(&e, &s.mgr_a, s.emp_a, fresh()).await.unwrap();
        assert!(!person_exists(&pool, s.emp_a).await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_is_scoped(pool: PgPool) {
        let k = keys();
        let w = world(&pool, &k).await;
        let e = env(&pool, &k);
        let s = &w.s;
        assert_eq!(
            delete_person(&e, &s.mgr_a, s.emp_b, fresh())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        // Linked to a school in scope and one out of scope.
        let both = mk_person(&pool, &k, "Beide Scholen").await;
        for site in [s.site_a, s.site_b] {
            role::assign(&pool, both, Role::Employee, Some(site), None)
                .await
                .unwrap();
        }
        assert_eq!(
            delete_person(&e, &s.mgr_a, both, fresh())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        // A manager does not delete a manager or an admin, HR does not delete HR or an admin.
        let manager = fresh_target(&pool, &k, &w, Target::Manager).await;
        assert_eq!(
            delete_person(&e, &s.mgr_a, manager, fresh())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        for kind in [Target::Hr, Target::Admin] {
            let target = fresh_target(&pool, &k, &w, kind).await;
            assert_eq!(
                delete_person(&e, &w.hr, target, fresh()).await.unwrap_err(),
                StaffError::Forbidden
            );
            assert!(person_exists(&pool, target).await);
        }
        for id in [s.emp_b, both, manager] {
            assert!(person_exists(&pool, id).await);
        }
        assert!(audit_actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_refuses_self_and_last_admin(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        assert!(matches!(
            delete_person(&e, &s.admin, s.admin.person_id, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        let other = mk_person(&pool, &k, "Olga Admin").await;
        role::assign(&pool, other, Role::Admin, None, None)
            .await
            .unwrap();
        passkey::insert(&pool, other, b"other-admin", serde_json::json!({}))
            .await
            .unwrap();
        assert!(matches!(
            delete_person(&e, &s.admin, other, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        assert_eq!(rows_of(&pool, "role_assignment", other).await, 1);
        assert!(audit_actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn delete_person_needs_a_passkey_check_for_staff_and_devices(pool: PgPool) {
        let k = keys();
        let w = world(&pool, &k).await;
        let e = env(&pool, &k);
        let s = &w.s;
        let manager = fresh_target(&pool, &k, &w, Target::Manager).await;
        passkey::insert(&pool, s.emp_a, b"emp-a", serde_json::json!({}))
            .await
            .unwrap();
        for reauth in unfresh() {
            assert_eq!(
                delete_person(&e, &s.admin, manager, reauth)
                    .await
                    .unwrap_err(),
                StaffError::ReauthRequired
            );
            assert_eq!(
                delete_person(&e, &s.mgr_a, s.emp_a, reauth)
                    .await
                    .unwrap_err(),
                StaffError::ReauthRequired
            );
        }
        // An employee without a device needs no check.
        let [stale, _] = unfresh();
        let nobody = fresh_target(&pool, &k, &w, Target::Employee).await;
        delete_person(&e, &s.mgr_a, nobody, stale).await.unwrap();
        assert!(person_exists(&pool, manager).await && person_exists(&pool, s.emp_a).await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn revoke_devices_is_scoped_and_audited(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        assert_eq!(
            revoke_devices(&e, &s.mgr_a, s.emp_b, fresh())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        revoke_devices(&e, &s.mgr_a, s.emp_a, fresh())
            .await
            .unwrap();
        assert_eq!(audit_actions(&pool).await, vec!["passkey.revoked"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn enrollment_scope_rules(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        assert_eq!(
            start_enrollment(&e, &s.mgr_a, s.emp_b, fresh())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        // A manager cannot enroll a manager (or admin), even themselves.
        assert_eq!(
            start_enrollment(&e, &s.mgr_a, s.mgr_a_id, fresh())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        assert_eq!(
            start_enrollment(&e, &s.mgr_a, s.admin.person_id, fresh())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        assert!(audit_actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn enrollment_issues_token_qr_and_audit(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let dto = start_enrollment(&e, &s.mgr_a, s.emp_a, fresh())
            .await
            .unwrap();
        assert!(dto.url.starts_with("https://tijd.example.org/koppel#"));
        assert!(dto.qr_svg.contains("<svg"));
        assert_eq!(dto.expires_at - dto.issued_at, 15 * 60 * 1000);
        assert_eq!(audit_actions(&pool).await, vec!["enrollment.issued"]);
        // The typed code leads to the same token as the link.
        assert_eq!(dto.code.len(), 14);
        let found = enrollment::peek_code(&pool, &k.1, &dto.code)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.person_id, s.emp_a);
        let raw = dto.url.rsplit('#').next().unwrap();
        assert_eq!(found.token_hash, enrollment::token_hash(raw));
        // Only an admin may enroll a manager.
        assert!(
            start_enrollment(&e, &s.admin, s.mgr_a_id, fresh())
                .await
                .is_ok()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn enrollment_status_states(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let issued = Utc::now();
        let ms = issued.timestamp_millis();
        assert_eq!(
            enrollment_status(&e, &s.mgr_a, s.emp_a, ms, issued)
                .await
                .unwrap(),
            EnrollStateDto::Waiting
        );
        assert_eq!(
            enrollment_status(&e, &s.mgr_a, s.emp_a, ms, issued + Duration::minutes(16))
                .await
                .unwrap(),
            EnrollStateDto::Expired
        );
        assert_eq!(
            enrollment_status(&e, &s.mgr_a, s.emp_b, ms, issued)
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_functions_reject_managers(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let m = &s.mgr_a;
        assert_eq!(list_sites(&e, m).await.unwrap_err(), StaffError::Forbidden);
        assert_eq!(
            save_site(&e, m, form("X")).await.unwrap_err(),
            StaffError::Forbidden
        );
        assert_eq!(
            set_site_active(&e, m, s.site_a, false).await.unwrap_err(),
            StaffError::Forbidden
        );
        assert_eq!(
            set_person_role(&e, m, s.emp_a, RoleDto::Admin, Vec::new())
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        assert!(audit_actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn sites_create_update_deactivate(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let created = save_site(&e, &s.admin, form("School C")).await.unwrap();
        assert!(created.active);
        assert_eq!(created.address, "Voorbeeldstraat 1");
        let mut upd = form("School C2");
        upd.id = Some(created.id);
        upd.radius_m = 200;
        let updated = save_site(&e, &s.admin, upd).await.unwrap();
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.radius_m, 200);
        assert_eq!(updated.name, "School C2");
        let mut bad = form("Bad");
        bad.radius_m = 1;
        assert!(matches!(
            save_site(&e, &s.admin, bad).await,
            Err(StaffError::Invalid(_))
        ));
        let mut ghost = form("Ghost");
        ghost.id = Some(Uuid::new_v4());
        assert_eq!(
            save_site(&e, &s.admin, ghost).await.unwrap_err(),
            StaffError::NotFound
        );
        set_site_active(&e, &s.admin, created.id, false)
            .await
            .unwrap();
        let all = list_sites(&e, &s.admin).await.unwrap();
        assert_eq!(all.len(), 3);
        assert!(!all.iter().find(|r| r.id == created.id).unwrap().active);
        assert_eq!(
            audit_actions(&pool).await,
            vec!["site.created", "site.updated", "site.deactivated"]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_school_saves_its_signal_overrides_and_audits_the_fields(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let mut with = form("School C");
        with.missing_start_after = Some("09:15".into());
        with.missing_stop_after_minutes = Some(600);
        let created = save_site(&e, &s.admin, with).await.unwrap();
        assert!(!created.missing_start_off);
        assert_eq!(
            (
                created.missing_start_after.as_deref(),
                created.missing_stop_after_minutes
            ),
            (Some("09:15"), Some(600))
        );
        // Saving the same form again writes nothing and adds no audit row.
        let again = SiteFormDto {
            id: Some(created.id),
            missing_start_after: Some("09:15".into()),
            missing_stop_after_minutes: Some(600),
            ..form("School C")
        };
        let unchanged = save_site(&e, &s.admin, again.clone()).await.unwrap();
        assert_eq!(unchanged, created);
        // An edit that only clears the start override names just that field.
        let clear = SiteFormDto {
            missing_start_after: None,
            ..again.clone()
        };
        let updated = save_site(&e, &s.admin, clear.clone()).await.unwrap();
        assert_eq!(updated.missing_start_after, None);
        assert_eq!(updated.missing_stop_after_minutes, Some(600));
        // A school may switch the start signal off; deactivating keeps what is set.
        let off = SiteFormDto {
            missing_start_off: true,
            missing_stop_after_minutes: Some(480),
            ..clear.clone()
        };
        let updated = save_site(&e, &s.admin, off).await.unwrap();
        assert!(updated.missing_start_off && updated.missing_start_after.is_none());
        set_site_active(&e, &s.admin, created.id, false)
            .await
            .unwrap();
        let kept = site::get_site(&pool, &k.0, created.id)
            .await
            .unwrap()
            .unwrap();
        assert!(kept.missing_start_off);
        assert_eq!(kept.missing_stop_after_minutes, Some(480));
        // Admins only, and only valid values.
        assert_eq!(
            save_site(&e, &s.mgr_a, form("X")).await.unwrap_err(),
            StaffError::Forbidden
        );
        for (bad, expected) in [
            (
                SiteFormDto {
                    missing_start_after: Some("9:15".into()),
                    ..form("Bad")
                },
                StaffError::Invalid("missing_start_after"),
            ),
            (
                SiteFormDto {
                    missing_start_off: true,
                    missing_start_after: Some("09:15".into()),
                    ..form("Bad")
                },
                StaffError::Invalid("missing_start_after"),
            ),
            (
                SiteFormDto {
                    missing_stop_after_minutes: Some(0),
                    ..form("Bad")
                },
                StaffError::Invalid("missing_stop_after_minutes"),
            ),
        ] {
            assert_eq!(save_site(&e, &s.admin, bad).await.unwrap_err(), expected);
        }
        let fields: Vec<Vec<String>> = sqlx::query_scalar(
            "SELECT changed_fields FROM audit_log WHERE action LIKE 'site.%' ORDER BY at, id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            fields,
            vec![
                names(&["name", "missing_start_after", "missing_stop_after_minutes"]),
                names(&["missing_start_after"]),
                names(&["missing_start_off", "missing_stop_after_minutes"]),
                names(&["active"]),
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_school_saves_its_own_follow_up_period_and_audits_it(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let mut with = form("School C");
        with.follow_up_period = Some(FollowUpPeriod::Month);
        let created = save_site(&e, &s.admin, with.clone()).await.unwrap();
        assert_eq!(created.follow_up_period, Some(FollowUpPeriod::Month));
        // Saving the same form again changes nothing.
        let again = SiteFormDto {
            id: Some(created.id),
            ..with
        };
        assert_eq!(
            save_site(&e, &s.admin, again.clone()).await.unwrap(),
            created
        );
        // Back to "as the organisation".
        let cleared = save_site(
            &e,
            &s.admin,
            SiteFormDto {
                follow_up_period: None,
                ..again
            },
        )
        .await
        .unwrap();
        assert_eq!(cleared.follow_up_period, None);
        let fields: Vec<Vec<String>> = sqlx::query_scalar(
            "SELECT changed_fields FROM audit_log WHERE action LIKE 'site.%' ORDER BY at, id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            fields,
            vec![
                vec!["name".to_string(), "follow_up_period".to_string()],
                vec!["follow_up_period".to_string()],
            ]
        );
    }

    /// A contract on Tuesday 10 March 2026 for `person_id`.
    async fn clock_event(
        pool: &PgPool,
        k: &Keys,
        person_id: Uuid,
        site_id: Option<Uuid>,
        kind: EventKind,
        at: DateTime<Utc>,
        zone: ZoneStatus,
    ) -> Uuid {
        time_event::append(
            pool,
            &k.0,
            time_event::NewEvent {
                person_id,
                kind,
                server_ts: at,
                client_ts: None,
                site_id,
                location: None,
                zone_status: zone,
                source: "personal",
            },
        )
        .await
        .unwrap()
        .id
    }

    async fn add_event(
        pool: &PgPool,
        k: &Keys,
        person_id: Uuid,
        kind: EventKind,
        at: DateTime<Utc>,
        by: Uuid,
    ) {
        correction::append(
            pool,
            &k.0,
            &correction::NewCorrection {
                person_id,
                target: correction::Target::None,
                kind,
                corrected_ts: at,
                voids_event: false,
                reason: "vergat uit te klokken".into(),
                created_by: by,
            },
        )
        .await
        .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_most_lenient_school_applies_until_something_is_recorded(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Eva works at school A (10:00, the organisation) and at school B (starts at 13:30).
        role::assign(&pool, s.emp_a, Role::Employee, Some(s.site_b), None)
            .await
            .unwrap();
        site::set_signals(
            &pool,
            s.site_b,
            SignalOverrides {
                missing_start_after: chrono::NaiveTime::from_hms_opt(13, 30, 0),
                ..SignalOverrides::default()
            },
        )
        .await
        .unwrap();
        contract_tuesday(&pool, s.emp_a).await;
        contract_tuesday(&pool, s.emp_b).await;
        let o = today_overview(&e, &s.admin, None, ts(9, 5)).await.unwrap();
        assert_eq!(status_of(&o, s.emp_a), TodayStatusDto::NotStarted);
        assert_eq!(status_of(&o, s.emp_b), TodayStatusDto::NotStarted);
        assert_eq!(o.signals, 0);
        let o = today_overview(&e, &s.admin, None, ts(12, 35))
            .await
            .unwrap();
        assert_eq!(
            status_of(&o, s.emp_a),
            TodayStatusDto::MissingStart {
                since: "13:30".into()
            }
        );
        // Bob, who only works at school B, follows the same time; a school with the start signal
        // off shows it to nobody.
        assert_eq!(
            status_of(&o, s.emp_b),
            TodayStatusDto::MissingStart {
                since: "13:30".into()
            }
        );
        site::set_signals(
            &pool,
            s.site_a,
            SignalOverrides {
                missing_start_off: true,
                ..SignalOverrides::default()
            },
        )
        .await
        .unwrap();
        let o = today_overview(&e, &s.admin, None, ts(12, 35))
            .await
            .unwrap();
        assert_eq!(
            status_of(&o, s.emp_a),
            TodayStatusDto::NotStarted,
            "off at one of her schools"
        );
        assert_eq!(
            status_of(&o, s.emp_b),
            TodayStatusDto::MissingStart {
                since: "13:30".into()
            }
        );
        // Once something is recorded today, the school of that event decides: Eva clocks at school
        // B, which follows 720 minutes for the stop.
        site::set_signals(
            &pool,
            s.site_b,
            SignalOverrides {
                missing_stop_after_minutes: Some(60),
                ..SignalOverrides::default()
            },
        )
        .await
        .unwrap();
        clock_event(
            &pool,
            &k,
            s.emp_a,
            Some(s.site_b),
            EventKind::Start,
            ts(11, 0),
            ZoneStatus::InZone,
        )
        .await;
        let o = today_overview(&e, &s.admin, None, ts(12, 0)).await.unwrap();
        assert_eq!(
            status_of(&o, s.emp_a),
            TodayStatusDto::MissingStop {
                since: "12:00".into()
            },
            "60 minutes after the start at school B"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_forgotten_stop_fixed_by_a_correction_gives_no_row_and_no_badge_count(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Friday 6 March 2026, Eva started and never stopped.
        let friday = Utc.with_ymd_and_hms(2026, 3, 6, 7, 0, 0).unwrap();
        clock_event(
            &pool,
            &k,
            s.emp_a,
            Some(s.site_a),
            EventKind::Start,
            friday,
            ZoneStatus::InZone,
        )
        .await;
        let monday = Utc.with_ymd_and_hms(2026, 3, 9, 9, 0, 0).unwrap();
        let o = today_overview(&e, &s.admin, None, monday).await.unwrap();
        assert_eq!(
            status_of(&o, s.emp_a),
            TodayStatusDto::MissingStop {
                since: "vr 06/03 08:00".into()
            }
        );
        assert_eq!(today_signal_count(&e, &s.admin, monday).await.unwrap(), 1);
        // The stop is added afterwards: no row, no badge.
        add_event(
            &pool,
            &k,
            s.emp_a,
            EventKind::Stop,
            friday + Duration::hours(8),
            s.admin.person_id,
        )
        .await;
        let o = today_overview(&e, &s.admin, None, monday).await.unwrap();
        assert_eq!(status_of(&o, s.emp_a), TodayStatusDto::NotStarted);
        assert_eq!(o.signals, 0);
        assert_eq!(today_signal_count(&e, &s.admin, monday).await.unwrap(), 0);
        // Voiding the start instead has the same effect.
        let start = time_event::last_events_before(&pool, &[s.emp_a], monday)
            .await
            .unwrap()
            .remove(0)
            .id;
        correction::append(
            &pool,
            &k.0,
            &correction::NewCorrection {
                person_id: s.emp_a,
                target: correction::Target::Event(start),
                kind: EventKind::Start,
                corrected_ts: friday,
                voids_event: true,
                reason: "verkeerde registratie".into(),
                created_by: s.admin.person_id,
            },
        )
        .await
        .unwrap();
        let o = today_overview(&e, &s.admin, None, monday).await.unwrap();
        assert_eq!(status_of(&o, s.emp_a), TodayStatusDto::NotStarted);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_start_added_by_a_correction_shows_as_started(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        contract_tuesday(&pool, s.emp_a).await;
        contract_tuesday(&pool, s.emp_b).await;
        // Eva stopped without a start (the stop was recorded), Bob has nothing at all; both get
        // their start added by a correction.
        clock_event(
            &pool,
            &k,
            s.emp_a,
            Some(s.site_a),
            EventKind::Stop,
            ts(15, 0),
            ZoneStatus::OutOfZone,
        )
        .await;
        add_event(
            &pool,
            &k,
            s.emp_a,
            EventKind::Start,
            ts(7, 0),
            s.admin.person_id,
        )
        .await;
        add_event(
            &pool,
            &k,
            s.emp_b,
            EventKind::Start,
            ts(7, 30),
            s.admin.person_id,
        )
        .await;
        let o = today_overview(&e, &s.admin, None, ts(13, 0)).await.unwrap();
        // Without the corrections both would be "Geen start sinds 10:00" at 14:00. Eva's day is
        // stopped: she is not working, and if she needs attention it is only for the length of
        // her day against her contract, never for a missing start; Bob's day is started.
        assert!(o.working_rows.iter().all(|r| r.id != s.emp_a));
        assert!(
            o.attention
                .iter()
                .filter(|r| r.id == s.emp_a)
                .all(|r| r.stop_deviation.is_some())
        );
        assert_eq!(
            o.working_rows
                .iter()
                .find(|r| r.id == s.emp_b)
                .unwrap()
                .today,
            TodayStatusDto::Started("08:30".into())
        );
        assert_eq!(o.signals, 0);
        assert_eq!((o.not_started, o.working), (0, 1));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn no_missing_start_before_the_person_existed(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Eva was created on 20 March; she has a contract every day.
        sqlx::query("UPDATE person SET created_at = $1 WHERE id = $2")
            .bind(Utc.with_ymd_and_hms(2026, 3, 20, 7, 0, 0).unwrap())
            .bind(s.emp_a)
            .execute(&pool)
            .await
            .unwrap();
        hours::set_contract(&e, &s.admin, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        let day = |d: u32| chrono::NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        // The 23rd: every day of the range lies in the past.
        let now = Utc.with_ymd_and_hms(2026, 3, 23, 9, 0, 0).unwrap();
        let out = hours::hours(&e, &s.admin, day(2), day(21), None, None, now)
            .await
            .unwrap();
        let days = &out.people[0].days;
        // The days before she existed have no contract minutes and no events: they are not
        // listed at all, so none of them can carry a missing start.
        assert_eq!(
            days.iter().map(|d| d.date).collect::<Vec<_>>(),
            vec![day(20), day(21)]
        );
        for d in days {
            assert!(d.flags.missing_start, "{}", d.date);
        }
        // Vandaag (10 March, before she existed) shows no start signal either.
        let o = today_overview(&e, &s.admin, None, ts(13, 0)).await.unwrap();
        assert_eq!(status_of(&o, s.emp_a), TodayStatusDto::NotStarted);
        let o = today_overview(
            &e,
            &s.admin,
            None,
            Utc.with_ymd_and_hms(2026, 3, 23, 9, 0, 0).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            status_of(&o, s.emp_a),
            TodayStatusDto::MissingStart {
                since: "10:00".into()
            }
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn moving_a_person_to_another_school_keeps_the_flags_of_the_days_before(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        hours::set_contract(&e, &s.admin, s.emp_a, [456; 7], [None; 7])
            .await
            .unwrap();
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 3, 23, 9, 0, 0).unwrap();
        let flagged = |out: &crate::api::hours::HoursDto| {
            out.people[0]
                .days
                .iter()
                .filter(|d| d.flags.missing_start)
                .count()
        };
        let before = hours::hours(&e, &s.admin, day(2), day(21), None, None, now)
            .await
            .unwrap();
        assert_eq!(flagged(&before), 20);
        // Moved from school A to school B: the role rows are replaced, the person is not.
        set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_b])
            .await
            .unwrap();
        let after = hours::hours(&e, &s.admin, day(2), day(21), None, None, now)
            .await
            .unwrap();
        assert_eq!(flagged(&after), 20);
        let o = today_overview(&e, &s.admin, None, ts(13, 0)).await.unwrap();
        assert_eq!(
            status_of(&o, s.emp_a),
            TodayStatusDto::MissingStart {
                since: "10:00".into()
            }
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_badge_count_equals_the_overview_for_admin_and_manager(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        contract_tuesday(&pool, s.emp_a).await;
        // Bob's start of 01:00 local time is open for twelve hours at 13:00.
        clock_event(
            &pool,
            &k,
            s.emp_b,
            Some(s.site_b),
            EventKind::Start,
            ts(0, 0),
            ZoneStatus::InZone,
        )
        .await;
        for scope in [&s.admin, &s.mgr_a] {
            let o = today_overview(&e, scope, None, ts(13, 0)).await.unwrap();
            assert_eq!(
                today_signal_count(&e, scope, ts(13, 0)).await.unwrap(),
                o.signals
            );
        }
        // The manager of school A does not see Bob, who is at school B only.
        assert_eq!(
            today_signal_count(&e, &s.mgr_a, ts(13, 0)).await.unwrap(),
            1,
            "Eva without a start"
        );
        assert_eq!(
            today_overview(&e, &s.admin, None, ts(13, 0))
                .await
                .unwrap()
                .signals,
            2,
            "Eva without a start, Bob with an open start since 01:00"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_employee_is_refused_for_the_badge_count(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        // `today_signal_count` sits behind `auth::require_staff`, which resolves the scope of the
        // signed-in person: a plain employee gets none, whatever the kind of session.
        let now = Utc::now();
        for kind in [session::SessionKind::Staff, session::SessionKind::Employee] {
            let user = session::SessionUser {
                person_id: s.emp_a,
                kind,
                authenticated_at: now,
                passkey_id: Uuid::nil(),
                impersonated_by: None,
            };
            match auth::staff_scope_of(&pool, &user).await.unwrap_err() {
                ServerFnError::ServerError { code, .. } => assert_eq!(code, 403),
                other => panic!("{other:?}"),
            }
        }
        // The manager of school A passes the same guard.
        let manager = session::SessionUser {
            person_id: s.mgr_a_id,
            kind: session::SessionKind::Staff,
            authenticated_at: now,
            passkey_id: Uuid::nil(),
            impersonated_by: None,
        };
        assert_eq!(
            auth::staff_scope_of(&pool, &manager).await.unwrap(),
            s.mgr_a
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn role_changes_keep_the_sites_and_are_audited(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let p = add_member(&e, &s.admin, s.site_b, "Piet Nieuw")
            .await
            .unwrap()
            .id;
        let roles = || async { role::roles_of(&pool, p).await.unwrap() };
        let at_b = |r: Role| role::RoleAssignment {
            role: r,
            site_id: Some(s.site_b),
        };
        set_person_role(&e, &s.admin, p, RoleDto::Manager, Vec::new())
            .await
            .unwrap();
        assert_eq!(roles().await, vec![at_b(Role::Manager)]);
        set_person_role(&e, &s.admin, p, RoleDto::Employee, Vec::new())
            .await
            .unwrap();
        assert_eq!(roles().await, vec![at_b(Role::Employee)]);
        set_person_role(&e, &s.admin, p, RoleDto::Admin, Vec::new())
            .await
            .unwrap();
        assert!(role::is_admin(&pool, p).await.unwrap());
        set_person_role(&e, &s.admin, p, RoleDto::Employee, Vec::new())
            .await
            .unwrap();
        assert!(!role::is_admin(&pool, p).await.unwrap());
        assert_eq!(roles().await, vec![at_b(Role::Employee)]);
        // A manager needs a school; unknown people are not found.
        let nobody = mk_person(&pool, &k, "Zonder School").await;
        assert!(matches!(
            set_person_role(&e, &s.admin, nobody, RoleDto::Manager, Vec::new()).await,
            Err(StaffError::Invalid(_))
        ));
        assert_eq!(
            set_person_role(&e, &s.admin, Uuid::new_v4(), RoleDto::Admin, Vec::new()).await,
            Err(StaffError::NotFound)
        );
        assert_eq!(
            audit_actions(&pool).await,
            vec![
                "person.created",
                "role.changed",
                "role.changed",
                "role.changed",
                "role.changed"
            ]
        );
    }
    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_cannot_change_own_role(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        assert!(matches!(
            set_person_role(
                &e,
                &s.admin,
                s.admin.person_id,
                RoleDto::Employee,
                Vec::new()
            )
            .await,
            Err(StaffError::Invalid(_))
        ));
        assert!(role::is_admin(&pool, s.admin.person_id).await.unwrap());
        // Another admin can be demoted by this admin.
        set_person_role(&e, &s.admin, s.emp_a, RoleDto::Admin, Vec::new())
            .await
            .unwrap();
        set_person_role(&e, &s.admin, s.emp_a, RoleDto::Employee, Vec::new())
            .await
            .unwrap();
        assert!(!role::is_admin(&pool, s.emp_a).await.unwrap());
    }
    #[sqlx::test(migrations = "../../migrations")]
    async fn an_organisation_role_becomes_employee_with_the_given_site(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let hr = mk_person(&pool, &k, "Hanne Personeel").await;
        role::assign(&pool, hr, Role::Hr, None, None).await.unwrap();
        // Without a site there is nothing to be employee at.
        assert_eq!(
            set_person_role(&e, &s.admin, hr, RoleDto::Employee, Vec::new()).await,
            Err(StaffError::Invalid("site"))
        );
        // An inactive or unknown site is refused and nothing changes.
        set_site_active(&e, &s.admin, s.site_b, false)
            .await
            .unwrap();
        assert_eq!(
            set_person_role(&e, &s.admin, hr, RoleDto::Employee, vec![s.site_b]).await,
            Err(StaffError::Invalid("site"))
        );
        assert_eq!(
            set_person_role(&e, &s.admin, hr, RoleDto::Manager, vec![Uuid::new_v4()]).await,
            Err(StaffError::NotFound)
        );
        let held = role::RoleAssignment {
            role: Role::Hr,
            site_id: None,
        };
        assert_eq!(role::roles_of(&pool, hr).await.unwrap(), vec![held]);
        let before = audit_actions(&pool).await;
        set_person_role(&e, &s.admin, hr, RoleDto::Employee, vec![s.site_a])
            .await
            .unwrap();
        assert_eq!(
            role::roles_of(&pool, hr).await.unwrap(),
            vec![role::RoleAssignment {
                role: Role::Employee,
                site_id: Some(s.site_a),
            }]
        );
        let after = audit_actions(&pool).await;
        assert_eq!(after.len(), before.len() + 1);
        assert_eq!(after.last().map(String::as_str), Some("role.changed"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_site_outside_the_reach_of_the_caller_is_refused_for_a_role_change(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        assert_eq!(
            set_person_role(&e, &s.mgr_a, s.emp_a, RoleDto::Manager, vec![s.site_b]).await,
            Err(StaffError::Forbidden)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn sites_of_a_person_are_replaced_within_scope(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let sites = || async { role::employee_sites(&pool, s.emp_a).await.unwrap() };
        // The manager of A may add only sites they manage and may not empty the list.
        assert_eq!(
            set_person_sites(&e, &s.mgr_a, s.emp_a, vec![s.site_a, s.site_b]).await,
            Err(StaffError::Forbidden)
        );
        assert!(matches!(
            set_person_sites(&e, &s.mgr_a, s.emp_a, vec![]).await,
            Err(StaffError::Invalid(_))
        ));
        assert_eq!(
            set_person_sites(&e, &s.mgr_a, s.emp_b, vec![s.site_a]).await,
            Err(StaffError::Forbidden)
        );
        assert_eq!(sites().await, vec![s.site_a]);
        assert!(audit_actions(&pool).await.is_empty());
        // Admin: add, then move, then unknown site.
        set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_a, s.site_b, s.site_b])
            .await
            .unwrap();
        let mut both = vec![s.site_a, s.site_b];
        both.sort();
        assert_eq!(sites().await, both);
        set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_b])
            .await
            .unwrap();
        assert_eq!(sites().await, vec![s.site_b]);
        assert_eq!(
            set_person_sites(&e, &s.admin, s.emp_a, vec![Uuid::new_v4()]).await,
            Err(StaffError::NotFound)
        );
        // Unchanged sets write no audit row.
        set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_b])
            .await
            .unwrap();
        assert_eq!(
            audit_actions(&pool).await,
            vec!["person.sites_changed", "person.sites_changed"]
        );
    }
    #[sqlx::test(migrations = "../../migrations")]
    async fn manager_sites_stay_manager_roles(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_person_sites(&e, &s.admin, s.mgr_a_id, vec![s.site_a, s.site_b])
            .await
            .unwrap();
        let managed = role::managed_sites(&pool, s.mgr_a_id).await.unwrap();
        assert_eq!(managed.len(), 2);
    }
    #[sqlx::test(migrations = "../../migrations")]
    async fn overview_shows_a_forgotten_stop_from_an_earlier_day(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let yesterday = ts(6, 42);
        for (p, kind, at) in [
            (s.emp_a, EventKind::Start, yesterday),
            (s.mgr_a_id, EventKind::Start, yesterday),
            (s.mgr_a_id, EventKind::Stop, yesterday + Duration::hours(8)),
        ] {
            time_event::append(
                &pool,
                &k.0,
                time_event::NewEvent {
                    person_id: p,
                    kind,
                    server_ts: at,
                    client_ts: None,
                    site_id: None,
                    location: None,
                    zone_status: ZoneStatus::InZone,
                    source: "personal",
                },
            )
            .await
            .unwrap();
        }
        role::assign(&pool, s.mgr_a_id, Role::Employee, Some(s.site_a), None)
            .await
            .unwrap();
        let today = yesterday + Duration::days(1);
        let o = today_overview(&e, &s.mgr_a, Some(s.site_a), today)
            .await
            .unwrap();
        let status = |id| {
            o.attention
                .iter()
                .find(|m| m.id == id)
                .unwrap()
                .today
                .clone()
        };
        assert_eq!(
            status(s.emp_a),
            TodayStatusDto::MissingStop {
                since: "di 10/03 07:42".into()
            }
        );
        assert_eq!(status(s.mgr_a_id), TodayStatusDto::NotStarted);
        // Same day it is simply a started day.
        let same = today_overview(&e, &s.mgr_a, Some(s.site_a), yesterday + Duration::hours(1))
            .await
            .unwrap();
        assert_eq!(
            same.working_rows
                .iter()
                .find(|m| m.id == s.emp_a)
                .unwrap()
                .today,
            TodayStatusDto::Started("07:42".into())
        ); // The earlier day's effective events decide: a stop added by a correction clears it.
        correction::append(
            &pool,
            &k.0,
            &correction::NewCorrection {
                person_id: s.emp_a,
                target: correction::Target::None,
                kind: EventKind::Stop,
                corrected_ts: yesterday + Duration::hours(8),
                voids_event: false,
                reason: "vergat uit te klokken".into(),
                created_by: s.admin.person_id,
            },
        )
        .await
        .unwrap();
        let fixed = today_overview(&e, &s.mgr_a, Some(s.site_a), today)
            .await
            .unwrap();
        assert_eq!(
            fixed
                .attention
                .iter()
                .find(|m| m.id == s.emp_a)
                .unwrap()
                .today,
            TodayStatusDto::NotStarted
        );
        assert_eq!(fixed.signals, 0);
    }
    // --- cross-site identity actions ---

    /// An employee of both school A and school B.
    async fn two_site_employee(pool: &PgPool, k: &Keys, s: &Seed) -> Uuid {
        let p = mk_person(pool, k, "Tom Tweeschool").await;
        for site in [s.site_a, s.site_b] {
            role::assign(pool, p, Role::Employee, Some(site), None)
                .await
                .unwrap();
        }
        p
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn manager_cannot_run_identity_actions_on_people_of_other_sites_too(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let both = two_site_employee(&pool, &k, &s).await;
        let forbidden = Err(StaffError::Forbidden);
        assert_eq!(
            set_person_active(&e, &s.mgr_a, both, false).await,
            forbidden
        );
        assert_eq!(revoke_devices(&e, &s.mgr_a, both, fresh()).await, forbidden);
        assert_eq!(
            start_enrollment(&e, &s.mgr_a, both, fresh())
                .await
                .map(|_| ()),
            forbidden
        );
        assert_eq!(
            enrollment_status(&e, &s.mgr_a, both, 0, Utc::now()).await,
            forbidden.map(|()| EnrollStateDto::Waiting)
        );
        assert!(person::is_active(&pool, both).await.unwrap());
        assert!(audit_actions(&pool).await.is_empty());
        // Listing in the team of the own site is unchanged.
        let o = today_overview(&e, &s.mgr_a, Some(s.site_a), ts(9, 0))
            .await
            .unwrap();
        assert!(o.attention.iter().any(|m| m.id == both));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_and_multi_site_manager_may_act_on_cross_site_people(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let both = two_site_employee(&pool, &k, &s).await;
        set_person_active(&e, &s.admin, both, false).await.unwrap();
        revoke_devices(&e, &s.admin, both, fresh()).await.unwrap();
        // A manager of both sites covers all of the person's sites.
        let mut mgr_ab = s.mgr_a.clone();
        mgr_ab.site_ids.push(s.site_b);
        set_person_active(&e, &mgr_ab, both, true).await.unwrap();
        start_enrollment(&e, &mgr_ab, both, fresh()).await.unwrap();
    }

    // --- admin lockout ---

    struct Admins {
        /// Admin with an active passkey.
        working: StaffScope,
        /// Admin without any passkey.
        keyless: StaffScope,
    }

    async fn two_admins(pool: &PgPool, k: &Keys) -> Admins {
        let mk = |name: &'static str| async move {
            let id = mk_person(pool, k, name).await;
            role::assign(pool, id, Role::Admin, None, None)
                .await
                .unwrap();
            role::scope_from_roles(id, &role::roles_of(pool, id).await.unwrap()).unwrap()
        };
        let working = mk("Wim Werkend").await;
        let keyless = mk("Kim Zondersleutel").await;
        passkey::insert(
            pool,
            working.person_id,
            working.person_id.as_bytes(),
            serde_json::json!({}),
        )
        .await
        .unwrap();
        Admins { working, keyless }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last_working_admin_cannot_be_locked_out(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let a = two_admins(&pool, &k).await;
        let target = a.working.person_id;
        let school = mk_site(&pool, &k, "School A").await;
        role::assign(&pool, target, Role::Employee, Some(school), None)
            .await
            .unwrap();
        // `keyless` is an admin but cannot sign in, so `working` is the only usable admin.
        assert!(matches!(
            set_person_role(&e, &a.keyless, target, RoleDto::Employee, Vec::new()).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(matches!(
            set_person_active(&e, &a.keyless, target, false).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(matches!(
            revoke_devices(&e, &a.keyless, target, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        // Self-revoke of the only admin's devices is refused as well.
        assert!(matches!(
            revoke_devices(&e, &a.working, target, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(role::is_admin(&pool, target).await.unwrap());
        assert!(person::is_active(&pool, target).await.unwrap());
        assert_eq!(passkey::count_active(&pool, target).await.unwrap(), 1);
        assert!(audit_actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_actions_are_allowed_while_another_working_admin_remains(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let a = two_admins(&pool, &k).await;
        let school = mk_site(&pool, &k, "School A").await;
        role::assign(
            &pool,
            a.working.person_id,
            Role::Employee,
            Some(school),
            None,
        )
        .await
        .unwrap();
        passkey::insert(
            &pool,
            a.keyless.person_id,
            a.keyless.person_id.as_bytes(),
            serde_json::json!({}),
        )
        .await
        .unwrap();
        // Both can sign in now; one may lose devices, then the other must stay.
        revoke_devices(&e, &a.working, a.working.person_id, fresh())
            .await
            .unwrap();
        assert!(matches!(
            revoke_devices(&e, &a.keyless, a.keyless.person_id, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(matches!(
            set_person_role(
                &e,
                &a.keyless,
                a.working.person_id,
                RoleDto::Employee,
                Vec::new()
            )
            .await,
            Ok(())
        ));
    }

    // --- atomic audit ---

    /// Makes inserting an audit row with this action fail (replaces an earlier choice).
    async fn fail_audit_of(pool: &PgPool, action: &str) {
        for ddl in [
            "CREATE TABLE IF NOT EXISTS fail_on (action text NOT NULL)",
            "CREATE OR REPLACE FUNCTION fail_audit() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN IF EXISTS (SELECT 1 FROM fail_on WHERE action = NEW.action) THEN \
             RAISE EXCEPTION 'audit down'; END IF; RETURN NEW; END; $$",
            "DROP TRIGGER IF EXISTS fail_audit ON audit_log",
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit_log \
             FOR EACH ROW EXECUTE FUNCTION fail_audit()",
            "DELETE FROM fail_on",
        ] {
            sqlx::query(ddl).execute(pool).await.unwrap();
        }
        sqlx::query("INSERT INTO fail_on (action) VALUES ($1)")
            .bind(action)
            .execute(pool)
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn mutation_is_not_kept_when_its_audit_row_fails(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let other_admin = mk_person(&pool, &k, "Olga Andere").await;
        role::assign(&pool, other_admin, Role::Admin, None, None)
            .await
            .unwrap();
        role::assign(&pool, other_admin, Role::Employee, Some(s.site_a), None)
            .await
            .unwrap();
        passkey::insert(&pool, s.emp_a, b"emp-a", serde_json::json!({}))
            .await
            .unwrap();

        fail_audit_of(&pool, "person.deactivated").await;
        assert_eq!(
            set_person_active(&e, &s.admin, s.emp_a, false).await,
            Err(StaffError::Internal)
        );
        assert!(person::is_active(&pool, s.emp_a).await.unwrap());

        fail_audit_of(&pool, "passkey.revoked").await;
        assert_eq!(
            revoke_devices(&e, &s.admin, s.emp_a, fresh()).await,
            Err(StaffError::Internal)
        );
        assert_eq!(passkey::count_active(&pool, s.emp_a).await.unwrap(), 1);

        fail_audit_of(&pool, "role.changed").await;
        assert_eq!(
            set_person_role(&e, &s.admin, other_admin, RoleDto::Employee, Vec::new()).await,
            Err(StaffError::Internal)
        );
        assert!(role::is_admin(&pool, other_admin).await.unwrap());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn creations_are_not_kept_when_their_audit_row_fails(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let count = |table: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table}"
                )))
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let (people, sites) = (count("person").await, count("site").await);

        fail_audit_of(&pool, "site.created").await;
        assert_eq!(
            save_site(&e, &s.admin, form("School C")).await,
            Err(StaffError::Internal)
        );
        assert_eq!(count("site").await, sites);

        fail_audit_of(&pool, "person.created").await;
        assert_eq!(
            add_member(&e, &s.admin, s.site_a, "Nick Nieuw").await,
            Err(StaffError::Internal)
        );
        assert_eq!(count("person").await, people);
        assert_eq!(count("role_assignment").await, 4);

        fail_audit_of(&pool, "site.updated").await;
        let mut f = form("Hernoemd");
        f.id = Some(s.site_a);
        assert_eq!(save_site(&e, &s.admin, f).await, Err(StaffError::Internal));
        assert_eq!(
            site::get_site(&pool, &k.0, s.site_a)
                .await
                .unwrap()
                .unwrap()
                .name,
            "School A"
        );

        fail_audit_of(&pool, "site.deactivated").await;
        assert_eq!(
            set_site_active(&e, &s.admin, s.site_a, false).await,
            Err(StaffError::Internal)
        );
        assert!(
            site::get_site(&pool, &k.0, s.site_a)
                .await
                .unwrap()
                .unwrap()
                .active
        );

        fail_audit_of(&pool, "enrollment.issued").await;
        assert_eq!(
            start_enrollment(&e, &s.admin, s.emp_a, fresh())
                .await
                .map(|_| ()),
            Err(StaffError::Internal)
        );
        let tokens: i64 = sqlx::query_scalar("SELECT count(*) FROM enrollment_token")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(tokens, 0);
    }

    /// Every lockout-protected mutation holds one transaction connection; none may ask the pool
    /// for a second one meanwhile, or more concurrent calls than connections would deadlock.
    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_mutations_do_not_starve_a_small_pool(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let small = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let e = env(&small, &k);
        let (a, b) = (&s.admin, s.emp_a);
        let results = tokio::join!(
            revoke_devices(&e, a, b, fresh()),
            set_person_active(&e, a, b, false),
            revoke_devices(&e, a, b, fresh()),
            set_person_active(&e, a, b, true),
            revoke_devices(&e, a, b, fresh()),
            set_person_active(&e, a, b, false),
            revoke_devices(&e, a, b, fresh()),
            start_enrollment(&e, a, s.emp_b, fresh()),
            save_site(&e, a, form("School D")),
            async { add_member(&e, a, s.site_a, "Nina Nieuw").await.map(|_| ()) },
        );
        let (r1, r2, r3, r4, r5, r6, r7, r8, r9, r10) = results;
        assert_eq!(r1, Ok(()));
        assert_eq!(r2, Ok(()));
        assert_eq!(r3, Ok(()));
        assert_eq!(r4, Ok(()));
        assert_eq!(r5, Ok(()));
        assert_eq!(r6, Ok(()));
        assert_eq!(r7, Ok(()));
        assert!(r8.is_ok() && r9.is_ok());
        assert_eq!(r10, Ok(()));
    }

    /// The CSP allows inline scripts, so a raw-HTML sink must never receive anything but static
    /// icon markup or the server-generated QR SVG. A new use has to be reviewed on purpose.
    #[test]
    fn raw_html_sinks_stay_on_the_allow_list() {
        const ALLOWED: [&str; 2] = ["client/components/icon.rs", "client/staff/enroll.rs"];
        let sink = concat!("dangerous_", "inner_html");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![root.clone()];
        let mut offenders = Vec::new();
        let mut seen_allowed = 0;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    if !source.contains(sink) {
                        continue;
                    }
                    let rel = path.strip_prefix(&root).unwrap().to_string_lossy();
                    if ALLOWED.contains(&rel.as_ref()) {
                        seen_allowed += 1;
                    } else {
                        offenders.push(rel.into_owned());
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "raw HTML sink outside the allow-list (CSP allows inline scripts): {offenders:?}"
        );
        assert_eq!(seen_allowed, ALLOWED.len(), "allow-list is stale");
    }

    // --- permission matrix (HR / personeelsdienst) ---

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Actor {
        Admin,
        Hr,
        ManagerOwnSite,
        ManagerOtherSite,
        Employee,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Target {
        Employee,
        Manager,
        Hr,
        Admin,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Act {
        ViewToday,
        ListPeople,
        AddEmployee,
        AddManager,
        AddHr,
        AddAdmin,
        SetRoleEmployee,
        SetRoleManager,
        SetRoleHr,
        SetRoleAdmin,
        SetSitesOwn,
        SetSitesBoth,
        Deactivate,
        RevokeDevices,
        StartEnrollment,
        EnrollmentStatus,
        ListSites,
        SaveSite,
        SetSiteActive,
    }

    /// Acts on a person (as opposed to the organisation or a list).
    fn targeted(act: Act) -> bool {
        use Act::*;
        matches!(
            act,
            SetRoleEmployee
                | SetRoleManager
                | SetRoleHr
                | SetRoleAdmin
                | SetSitesOwn
                | SetSitesBoth
                | Deactivate
                | RevokeDevices
                | StartEnrollment
                | EnrollmentStatus
        )
    }

    /// The plan (section 4.2): the single place that states who may do what. `site A` is the
    /// school of `ManagerOwnSite` and of every target; `ManagerOtherSite` manages school B.
    fn expected(actor: Actor, act: Act, target: Target) -> bool {
        use Act::*;
        if targeted(act) && actor != Actor::Admin {
            let plain = target == Target::Employee;
            match actor {
                Actor::Hr => {
                    if matches!(target, Target::Hr | Target::Admin) {
                        return false;
                    }
                }
                Actor::ManagerOwnSite => {
                    if !plain {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        match actor {
            Actor::Admin => true,
            Actor::Hr => !matches!(
                act,
                AddHr | AddAdmin | SetRoleHr | SetRoleAdmin | ListSites | SaveSite | SetSiteActive
            ),
            Actor::ManagerOwnSite => matches!(
                act,
                ViewToday
                    | ListPeople
                    | AddEmployee
                    | SetSitesOwn
                    | Deactivate
                    | RevokeDevices
                    | StartEnrollment
                    | EnrollmentStatus
            ),
            Actor::ManagerOtherSite => matches!(act, ListPeople),
            Actor::Employee => false,
        }
    }

    struct World {
        s: Seed,
        hr: StaffScope,
        mgr_b: StaffScope,
        employee: Uuid,
    }

    async fn world(pool: &PgPool, k: &Keys) -> World {
        let s = seed(pool, k).await;
        let scope_of = |id: Uuid| async move {
            role::scope_from_roles(id, &role::roles_of(pool, id).await.unwrap())
        };
        let hr_id = mk_person(pool, k, "Hanne Personeel").await;
        role::assign(pool, hr_id, Role::Hr, None, None)
            .await
            .unwrap();
        let mgr_b_id = mk_person(pool, k, "Bart Beheer").await;
        role::assign(pool, mgr_b_id, Role::Manager, Some(s.site_b), None)
            .await
            .unwrap();
        World {
            hr: scope_of(hr_id).await.unwrap(),
            mgr_b: scope_of(mgr_b_id).await.unwrap(),
            employee: s.emp_a,
            s,
        }
    }

    /// A new person of this kind at school A (admin and HR people also work at A, so a role
    /// switch to employee or manager has a school to keep).
    async fn fresh_target(pool: &PgPool, k: &Keys, w: &World, kind: Target) -> Uuid {
        let id = mk_person(pool, k, "Doel Persoon").await;
        let (role, site) = match kind {
            Target::Employee => (Role::Employee, Some(w.s.site_a)),
            Target::Manager => (Role::Manager, Some(w.s.site_a)),
            Target::Hr => (Role::Hr, None),
            Target::Admin => (Role::Admin, None),
        };
        role::assign(pool, id, role, site, None).await.unwrap();
        if site.is_none() {
            role::assign(pool, id, Role::Employee, Some(w.s.site_a), None)
                .await
                .unwrap();
        }
        id
    }

    async fn run_act(
        e: &StaffEnv<'_>,
        w: &World,
        scope: &StaffScope,
        act: Act,
        target: Uuid,
    ) -> Result<()> {
        let site_a = w.s.site_a;
        let add = |role, site| add_person_with_role(e, scope, "Nieuw Persoon", role, site);
        match act {
            Act::ViewToday => today_overview(e, scope, Some(site_a), Utc::now())
                .await
                .map(drop),
            Act::ListPeople => people(e, scope, None, None, Utc::now()).await.map(drop),
            Act::AddEmployee => add(RoleDto::Employee, Some(site_a)).await.map(drop),
            Act::AddManager => add(RoleDto::Manager, Some(site_a)).await.map(drop),
            Act::AddHr => add(RoleDto::Hr, None).await.map(drop),
            Act::AddAdmin => add(RoleDto::Admin, None).await.map(drop),
            Act::SetRoleEmployee => {
                set_person_role(e, scope, target, RoleDto::Employee, Vec::new()).await
            }
            Act::SetRoleManager => {
                set_person_role(e, scope, target, RoleDto::Manager, Vec::new()).await
            }
            Act::SetRoleHr => set_person_role(e, scope, target, RoleDto::Hr, Vec::new()).await,
            Act::SetRoleAdmin => {
                set_person_role(e, scope, target, RoleDto::Admin, Vec::new()).await
            }
            Act::SetSitesOwn => set_person_sites(e, scope, target, vec![site_a]).await,
            Act::SetSitesBoth => set_person_sites(e, scope, target, vec![site_a, w.s.site_b]).await,
            Act::Deactivate => set_person_active(e, scope, target, false).await,
            Act::RevokeDevices => revoke_devices(e, scope, target, fresh()).await,
            Act::StartEnrollment => start_enrollment(e, scope, target, fresh()).await.map(drop),
            Act::EnrollmentStatus => {
                enrollment_status(e, scope, target, Utc::now().timestamp_millis(), Utc::now())
                    .await
                    .map(drop)
            }
            Act::ListSites => list_sites(e, scope).await.map(drop),
            Act::SaveSite => save_site(e, scope, form("School Z")).await.map(drop),
            Act::SetSiteActive => set_site_active(e, scope, site_a, true).await,
        }
    }

    const ALL_ACTS: [Act; 19] = [
        Act::ViewToday,
        Act::ListPeople,
        Act::AddEmployee,
        Act::AddManager,
        Act::AddHr,
        Act::AddAdmin,
        Act::SetRoleEmployee,
        Act::SetRoleManager,
        Act::SetRoleHr,
        Act::SetRoleAdmin,
        Act::SetSitesOwn,
        Act::SetSitesBoth,
        Act::Deactivate,
        Act::RevokeDevices,
        Act::StartEnrollment,
        Act::EnrollmentStatus,
        Act::ListSites,
        Act::SaveSite,
        Act::SetSiteActive,
    ];

    #[sqlx::test(migrations = "../../migrations")]
    async fn permission_matrix(pool: PgPool) {
        let k = keys();
        let w = world(&pool, &k).await;
        let e = env(&pool, &k);
        // An employee gets no staff scope at all, so every staff guard refuses them.
        assert!(
            role::scope_from_roles(
                w.employee,
                &role::roles_of(&pool, w.employee).await.unwrap()
            )
            .is_none()
        );
        let actors = [
            (Actor::Admin, Some(&w.s.admin)),
            (Actor::Hr, Some(&w.hr)),
            (Actor::ManagerOwnSite, Some(&w.s.mgr_a)),
            (Actor::ManagerOtherSite, Some(&w.mgr_b)),
            (Actor::Employee, None),
        ];
        let targets = [Target::Employee, Target::Manager, Target::Hr, Target::Admin];
        for (actor, scope) in actors {
            for act in ALL_ACTS {
                let kinds: &[Target] = if targeted(act) {
                    &targets
                } else {
                    &[Target::Employee]
                };
                for &kind in kinds {
                    let want = expected(actor, act, kind);
                    let Some(scope) = scope else {
                        assert!(!want);
                        continue;
                    };
                    let target = fresh_target(&pool, &k, &w, kind).await;
                    let audits = audit_actions(&pool).await.len();
                    let got = run_act(&e, &w, scope, act, target).await;
                    let case = format!("{actor:?} {act:?} on {kind:?}: {got:?}");
                    if want {
                        assert!(got.is_ok(), "should be allowed: {case}");
                    } else {
                        assert_eq!(
                            got,
                            Err(StaffError::Forbidden),
                            "should be forbidden: {case}"
                        );
                        assert_eq!(
                            audit_actions(&pool).await.len(),
                            audits,
                            "a refused action leaves no audit row: {case}"
                        );
                    }
                }
            }
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_who_also_manages_a_school_hears_about_both_notices(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let id = mk_person(&pool, &k, "Hanne Personeel").await;
        role::assign(&pool, id, Role::Hr, None, None).await.unwrap();
        role::assign(&pool, id, Role::Manager, Some(s.site_a), None)
            .await
            .unwrap();
        let scope = role::scope_from_roles(id, &role::roles_of(&pool, id).await.unwrap()).unwrap();
        let ctx = staff_context(&env(&pool, &k), &scope).await.unwrap();
        assert_eq!(ctx.notices, NoticeAudience::ManagerAndHr);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_sees_every_site_but_is_no_admin(pool: PgPool) {
        let k = keys();
        let w = world(&pool, &k).await;
        let e = env(&pool, &k);
        let ctx = staff_context(&e, &w.hr).await.unwrap();
        assert!(ctx.is_hr && !ctx.is_admin && ctx.can_view_all_sites());
        assert_eq!(ctx.notices, NoticeAudience::Hr);
        assert_eq!(ctx.sites.len(), 2);
        let today = today_overview(&e, &w.hr, None, Utc::now()).await.unwrap();
        assert_eq!(today.not_started, 2, "both schools' employees are counted");
        let all = people(&e, &w.hr, None, None, Utc::now()).await.unwrap();
        let hr_row = all.iter().find(|p| p.id == w.hr.person_id).unwrap();
        assert!(!hr_row.can_manage, "HR may view but not manage HR people");
        let emp_row = all.iter().find(|p| p.id == w.s.emp_b).unwrap();
        assert!(emp_row.can_manage);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_switches_people_between_employee_and_manager_with_audit(pool: PgPool) {
        let k = keys();
        let w = world(&pool, &k).await;
        let e = env(&pool, &k);
        set_person_role(&e, &w.hr, w.s.emp_b, RoleDto::Manager, Vec::new())
            .await
            .unwrap();
        assert_eq!(
            role::roles_of(&pool, w.s.emp_b).await.unwrap(),
            vec![role::RoleAssignment {
                role: Role::Manager,
                site_id: Some(w.s.site_b)
            }]
        );
        set_person_role(&e, &w.hr, w.s.emp_b, RoleDto::Employee, Vec::new())
            .await
            .unwrap();
        set_person_sites(&e, &w.hr, w.s.emp_b, vec![w.s.site_a])
            .await
            .unwrap();
        assert_eq!(audit_actions(&pool).await.len(), 3);
        let added =
            add_person_with_role(&e, &w.hr, "Mia Nieuw", RoleDto::Manager, Some(w.s.site_b))
                .await
                .unwrap();
        assert_eq!(
            role::managed_sites(&pool, added.id).await.unwrap(),
            vec![w.s.site_b]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_grants_and_revokes_hr_without_a_school(pool: PgPool) {
        let k = keys();
        let w = world(&pool, &k).await;
        let e = env(&pool, &k);
        let added = add_person_with_role(&e, &w.s.admin, "Hugo Personeel", RoleDto::Hr, None)
            .await
            .unwrap();
        assert_eq!(
            role::roles_of(&pool, added.id).await.unwrap(),
            vec![role::RoleAssignment {
                role: Role::Hr,
                site_id: None
            }]
        );
        assert!(matches!(
            add_person_with_role(&e, &w.s.admin, "X", RoleDto::Hr, Some(w.s.site_a)).await,
            Err(StaffError::Invalid(_))
        ));
        set_person_role(&e, &w.s.admin, w.s.emp_a, RoleDto::Hr, Vec::new())
            .await
            .unwrap();
        let roles = role::roles_of(&pool, w.s.emp_a).await.unwrap();
        assert!(roles.iter().any(|r| r.role == Role::Hr));
        // Admin replaces HR (admin outranks it), then back to a plain employee.
        set_person_role(&e, &w.s.admin, w.s.emp_a, RoleDto::Admin, Vec::new())
            .await
            .unwrap();
        let roles = role::roles_of(&pool, w.s.emp_a).await.unwrap();
        assert!(roles.iter().all(|r| r.role != Role::Hr));
        assert!(role::is_admin(&pool, w.s.emp_a).await.unwrap());
        set_person_role(&e, &w.s.admin, w.s.emp_a, RoleDto::Employee, Vec::new())
            .await
            .unwrap();
        let roles = role::roles_of(&pool, w.s.emp_a).await.unwrap();
        assert!(roles.iter().all(|r| r.role == Role::Employee));
        // An admin cannot demote themselves to HR.
        assert_eq!(
            set_person_role(&e, &w.s.admin, w.s.admin.person_id, RoleDto::Hr, Vec::new()).await,
            Err(StaffError::Invalid("self"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_does_not_count_as_a_working_admin(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let a = two_admins(&pool, &k).await;
        let hr_id = mk_person(&pool, &k, "Hanne Personeel").await;
        role::assign(&pool, hr_id, Role::Hr, None, None)
            .await
            .unwrap();
        passkey::insert(&pool, hr_id, hr_id.as_bytes(), serde_json::json!({}))
            .await
            .unwrap();
        // A signed-in HR person is no second admin: the only working admin stays protected.
        assert!(matches!(
            revoke_devices(&e, &a.working, a.working.person_id, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(matches!(
            set_person_role(&e, &a.keyless, a.working.person_id, RoleDto::Hr, Vec::new()).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(role::is_admin(&pool, a.working.person_id).await.unwrap());
    }

    async fn audit_fields(pool: &PgPool, action: &str) -> Vec<Vec<String>> {
        sqlx::query_scalar("SELECT changed_fields FROM audit_log WHERE action = $1 ORDER BY at, id")
            .bind(action)
            .fetch_all(pool)
            .await
            .unwrap()
    }

    // --- concurrent changes between the early checks and the transaction ---

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_role_change_is_refused_when_the_target_became_admin_meanwhile(pool: PgPool) {
        let k = keys();
        let w = world(&pool, &k).await;
        let e = env(&pool, &k);
        let target = w.s.emp_b;
        for new in [RoleDto::Employee, RoleDto::Manager] {
            let promote = async {
                role::assign(&pool, target, Role::Admin, None, None)
                    .await
                    .unwrap();
            };
            assert_eq!(
                set_person_role_gap(&e, &w.hr, target, new, Vec::new(), promote).await,
                Err(StaffError::Forbidden)
            );
            assert!(role::is_admin(&pool, target).await.unwrap());
            role::revoke(&pool, target, Role::Admin, None)
                .await
                .unwrap();
        }
        assert!(audit_actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_site_change_is_refused_when_the_target_became_hr_meanwhile(pool: PgPool) {
        let k = keys();
        let w = world(&pool, &k).await;
        let e = env(&pool, &k);
        let target = w.s.emp_b;
        let promote = async {
            role::assign(&pool, target, Role::Hr, None, None)
                .await
                .unwrap();
        };
        assert_eq!(
            set_person_sites_gap(&e, &w.hr, target, vec![w.s.site_a], promote).await,
            Err(StaffError::Forbidden)
        );
        assert_eq!(
            role::employee_sites(&pool, target).await.unwrap(),
            vec![w.s.site_b]
        );
        assert!(audit_actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn manager_site_change_is_refused_when_the_target_got_another_school_meanwhile(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let widen = async {
            role::assign(&pool, s.emp_a, Role::Employee, Some(s.site_b), None)
                .await
                .unwrap();
        };
        assert_eq!(
            set_person_sites_gap(&e, &s.mgr_a, s.emp_a, vec![s.site_a], widen).await,
            Err(StaffError::Forbidden)
        );
        let mut both = vec![s.site_a, s.site_b];
        both.sort();
        assert_eq!(role::employee_sites(&pool, s.emp_a).await.unwrap(), both);
    }

    // --- nobody ends up without a role ---

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_person_never_ends_up_without_any_role(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // An admin without a school cannot become an employee, and stays admin.
        let ex_admin = mk_person(&pool, &k, "Ex Admin").await;
        role::assign(&pool, ex_admin, Role::Admin, None, None)
            .await
            .unwrap();
        assert_eq!(
            set_person_role(&e, &s.admin, ex_admin, RoleDto::Employee, Vec::new()).await,
            Err(StaffError::Invalid("site"))
        );
        assert!(role::is_admin(&pool, ex_admin).await.unwrap());
        // Neither can someone without any role.
        let nobody = mk_person(&pool, &k, "Zonder Rol").await;
        assert_eq!(
            set_person_role(&e, &s.admin, nobody, RoleDto::Employee, Vec::new()).await,
            Err(StaffError::Invalid("site"))
        );
        // Emptying the schools of someone whose only roles are school roles is refused.
        assert_eq!(
            set_person_sites(&e, &s.admin, s.emp_a, vec![]).await,
            Err(StaffError::Invalid("site"))
        );
        assert_eq!(
            role::employee_sites(&pool, s.emp_a).await.unwrap(),
            vec![s.site_a]
        );
        // Someone who is also admin keeps that role when the schools go.
        role::assign(&pool, s.emp_a, Role::Admin, None, None)
            .await
            .unwrap();
        set_person_sites(&e, &s.admin, s.emp_a, vec![])
            .await
            .unwrap();
        assert_eq!(
            role::roles_of(&pool, s.emp_a).await.unwrap(),
            vec![role::RoleAssignment {
                role: Role::Admin,
                site_id: None
            }]
        );
    }

    // --- audit detail ---

    #[sqlx::test(migrations = "../../migrations")]
    async fn role_and_site_changes_record_what_changed(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_person_role(&e, &s.admin, s.emp_a, RoleDto::Manager, Vec::new())
            .await
            .unwrap();
        assert_eq!(
            audit_fields(&pool, "role.changed").await,
            vec![vec!["role".to_string(), "role:manager".to_string()]]
        );
        set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_b])
            .await
            .unwrap();
        assert_eq!(
            audit_fields(&pool, "person.sites_changed").await,
            vec![vec![
                "site_id".to_string(),
                format!("removed:{}", s.site_a),
                format!("added:{}", s.site_b),
            ]]
        );
        add_person_with_role(&e, &s.admin, "Hugo Personeel", RoleDto::Hr, None)
            .await
            .unwrap();
        assert_eq!(
            audit_fields(&pool, "role.changed").await.last().unwrap(),
            &vec!["role".to_string(), "role:hr".to_string()]
        );
    }

    // --- inactive sites ---

    #[sqlx::test(migrations = "../../migrations")]
    async fn people_cannot_be_put_on_an_inactive_site(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        set_site_active(&e, &s.admin, s.site_b, false)
            .await
            .unwrap();
        let people_before = person::list_all_people(&pool, &k.0).await.unwrap().len();
        assert_eq!(
            add_person_with_role(
                &e,
                &s.admin,
                "Nieuw Persoon",
                RoleDto::Employee,
                Some(s.site_b)
            )
            .await
            .map(drop),
            Err(StaffError::Invalid("site"))
        );
        assert_eq!(
            person::list_all_people(&pool, &k.0).await.unwrap().len(),
            people_before
        );
        assert_eq!(
            set_person_sites(&e, &s.admin, s.emp_a, vec![s.site_a, s.site_b]).await,
            Err(StaffError::Invalid("site"))
        );
        assert_eq!(
            role::employee_sites(&pool, s.emp_a).await.unwrap(),
            vec![s.site_a]
        );
        // A school the person already works at may stay while it is inactive.
        set_person_sites(&e, &s.admin, s.emp_b, vec![s.site_b])
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn save_site_refuses_coordinates_out_of_range(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let sites_before = list_sites(&e, &s.admin).await.unwrap().len();
        for (lat, lng, field) in [
            (90.5, 4.0, "lat"),
            (-91.0, 4.0, "lat"),
            (51.0, 180.5, "lng"),
        ] {
            let mut f = form("School Z");
            f.lat = lat;
            f.lng = lng;
            assert_eq!(
                save_site(&e, &s.admin, f).await.map(drop),
                Err(StaffError::Invalid(field))
            );
        }
        assert_eq!(list_sites(&e, &s.admin).await.unwrap().len(), sites_before);
    }

    // --- several devices for staff ---

    async fn add_passkey(pool: &PgPool, person_id: Uuid, cred: &[u8]) -> Uuid {
        passkey::insert_labeled(pool, person_id, cred, serde_json::json!({}), Some("Test"))
            .await
            .unwrap()
    }

    async fn session_ok(pool: &PgPool, person_id: Uuid, passkey_id: Uuid) -> bool {
        person::session_is_valid(pool, person_id, passkey_id, Utc::now())
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn revoking_one_device_ends_only_its_sessions(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (a, b) = (
            add_passkey(&pool, s.emp_a, b"a").await,
            add_passkey(&pool, s.emp_a, b"b").await,
        );
        let other = add_passkey(&pool, s.emp_b, b"o").await;
        assert!(session_ok(&pool, s.emp_a, a).await);
        revoke_device(&e, &s.mgr_a, s.emp_a, a, fresh())
            .await
            .unwrap();
        assert!(!session_ok(&pool, s.emp_a, a).await);
        assert!(session_ok(&pool, s.emp_a, b).await);
        assert!(session_ok(&pool, s.emp_b, other).await);
        let audit: Vec<(String, Option<Uuid>)> =
            sqlx::query_as("SELECT action, entity_id FROM audit_log")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(audit, vec![("passkey.revoked".to_string(), Some(a))]);
        // Already revoked, or not that person's passkey.
        assert_eq!(
            revoke_device(&e, &s.mgr_a, s.emp_a, a, fresh()).await,
            Err(StaffError::NotFound)
        );
        assert_eq!(
            revoke_device(&e, &s.admin, s.emp_a, other, fresh()).await,
            Err(StaffError::NotFound)
        );
        // Person scope is the same as for revoking all devices.
        assert_eq!(
            revoke_device(&e, &s.mgr_a, s.emp_b, other, fresh()).await,
            Err(StaffError::Forbidden)
        );
        assert!(session_ok(&pool, s.emp_b, other).await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn revoking_a_device_keeps_a_working_admin(pool: PgPool) {
        let k = keys();
        let e = env(&pool, &k);
        let a = two_admins(&pool, &k).await;
        let id = a.working.person_id;
        let first: Uuid = passkey::devices_of(&pool, id).await.unwrap()[0].id;
        // The only usable admin cannot lose the only passkey, by themselves or by another admin.
        assert!(matches!(
            revoke_device(&e, &a.working, id, first, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(matches!(
            revoke_device(&e, &a.keyless, id, first, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(session_ok(&pool, id, first).await);
        // With a second device one may go; the last one stays.
        let second = add_passkey(&pool, id, b"second").await;
        revoke_device(&e, &a.working, id, first, fresh())
            .await
            .unwrap();
        assert!(matches!(
            revoke_device(&e, &a.working, id, second, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
        assert!(session_ok(&pool, id, second).await);
        assert!(audit_actions(&pool).await == vec!["passkey.revoked"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn staff_may_revoke_their_own_device_but_not_peers(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (m1, m2) = (
            add_passkey(&pool, s.mgr_a_id, b"m1").await,
            add_passkey(&pool, s.mgr_a_id, b"m2").await,
        );
        let adm = add_passkey(&pool, s.admin.person_id, b"adm").await;
        revoke_device(&e, &s.mgr_a, s.mgr_a_id, m1, fresh())
            .await
            .unwrap();
        assert!(session_ok(&pool, s.mgr_a_id, m2).await);
        // A manager never touches an admin's devices.
        assert_eq!(
            revoke_device(&e, &s.mgr_a, s.admin.person_id, adm, fresh()).await,
            Err(StaffError::Forbidden)
        );
        assert!(session_ok(&pool, s.admin.person_id, adm).await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn device_list_is_scoped(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let id = add_passkey(&pool, s.emp_a, b"a").await;
        add_passkey(&pool, s.emp_b, b"b").await;
        add_passkey(&pool, s.mgr_a_id, b"m").await;
        let list = devices(&e, &s.mgr_a, s.emp_a).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].label.as_deref(), Some("Test"));
        assert_eq!(list[0].last_used_at, None);
        assert_eq!(
            devices(&e, &s.mgr_a, s.emp_b).await,
            Err(StaffError::Forbidden)
        );
        assert_eq!(
            devices(&e, &s.mgr_a, s.admin.person_id).await,
            Err(StaffError::Forbidden)
        );
        assert_eq!(devices(&e, &s.mgr_a, s.mgr_a_id).await.unwrap().len(), 1);
        assert_eq!(devices(&e, &s.admin, s.emp_b).await.unwrap().len(), 1);
        // Revoked devices are not listed.
        revoke_device(&e, &s.admin, s.emp_a, id, fresh())
            .await
            .unwrap();
        assert!(devices(&e, &s.admin, s.emp_a).await.unwrap().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn staff_enroll_themselves_but_nobody_else_gets_that_path(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let dto = start_own_enrollment(&e, &s.mgr_a, fresh()).await.unwrap();
        assert!(dto.url.starts_with("https://tijd.example.org/koppel#"));
        let raw = dto.url.rsplit('#').next().unwrap();
        assert_eq!(
            enrollment::peek_valid(&pool, raw).await.unwrap(),
            Some(s.mgr_a_id)
        );
        assert_eq!(
            enrollment::peek_code(&pool, &k.1, &dto.code)
                .await
                .unwrap()
                .map(|m| m.person_id),
            Some(s.mgr_a_id)
        );
        assert_eq!(audit_actions(&pool).await, vec!["enrollment.issued"]);
        // The polling status works for the caller's own person only.
        let status = enrollment_status(&e, &s.mgr_a, s.mgr_a_id, dto.issued_at, Utc::now()).await;
        assert_eq!(status, Ok(EnrollStateDto::Waiting));
        // Employees have no staff scope at all, so no server function reaches this code.
        assert!(
            role::scope_from_roles(s.emp_a, &role::roles_of(&pool, s.emp_a).await.unwrap())
                .is_none()
        );
        // Enrolling other staff or people outside the scope stays refused.
        for target in [s.emp_b, s.admin.person_id] {
            assert_eq!(
                start_enrollment(&e, &s.mgr_a, target, fresh())
                    .await
                    .unwrap_err(),
                StaffError::Forbidden
            );
        }
        assert_eq!(
            enrollment_status(&e, &s.mgr_a, s.emp_b, dto.issued_at, Utc::now()).await,
            Err(StaffError::Forbidden)
        );
        // A deactivated caller gets nothing.
        person::set_active(&pool, s.mgr_a_id, false).await.unwrap();
        assert!(matches!(
            start_own_enrollment(&e, &s.mgr_a, fresh()).await,
            Err(StaffError::Invalid(_))
        ));
    }

    // --- step-up passkey check for device management ---

    fn reauth_ago(minutes: i64, seconds: i64) -> Reauth {
        let now = Utc::now();
        Reauth::new(
            Some(now - Duration::minutes(minutes) - Duration::seconds(seconds)),
            now,
        )
    }

    /// Without a check, or with one older than five minutes, every protected action refuses.
    fn unfresh() -> [Reauth; 2] {
        [Reauth::new(None, Utc::now()), reauth_ago(5, 1)]
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn device_actions_need_a_passkey_check_from_the_last_five_minutes(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let own = add_passkey(&pool, s.mgr_a_id, b"own").await;
        let emp = add_passkey(&pool, s.emp_a, b"emp").await;
        let admin_key = add_passkey(&pool, s.admin.person_id, b"adm").await;
        let required = StaffError::ReauthRequired;
        for stale in unfresh() {
            assert_eq!(
                start_own_enrollment(&e, &s.mgr_a, stale).await.unwrap_err(),
                required
            );
            assert_eq!(
                revoke_device(&e, &s.mgr_a, s.mgr_a_id, own, stale).await,
                Err(StaffError::ReauthRequired)
            );
            assert_eq!(
                revoke_device(&e, &s.mgr_a, s.emp_a, emp, stale).await,
                Err(StaffError::ReauthRequired)
            );
            assert_eq!(
                revoke_devices(&e, &s.mgr_a, s.emp_a, stale).await,
                Err(StaffError::ReauthRequired)
            );
            assert_eq!(
                start_enrollment(&e, &s.admin, s.mgr_a_id, stale)
                    .await
                    .unwrap_err(),
                required
            );
            assert_eq!(
                start_enrollment(&e, &s.admin, s.admin.person_id, stale)
                    .await
                    .unwrap_err(),
                required
            );
        }
        // Nothing happened: no device gone, no token, no audit row.
        for (person, id) in [
            (s.mgr_a_id, own),
            (s.emp_a, emp),
            (s.admin.person_id, admin_key),
        ] {
            assert!(session_ok(&pool, person, id).await);
        }
        assert!(audit_actions(&pool).await.is_empty());
        let tokens: i64 = sqlx::query_scalar("SELECT count(*) FROM enrollment_token")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(tokens, 0);

        // Within five minutes everything works.
        let ok = reauth_ago(4, 59);
        start_own_enrollment(&e, &s.mgr_a, ok).await.unwrap();
        start_enrollment(&e, &s.admin, s.mgr_a_id, ok)
            .await
            .unwrap();
        revoke_device(&e, &s.mgr_a, s.emp_a, emp, ok).await.unwrap();
        revoke_devices(&e, &s.admin, s.emp_a, ok).await.unwrap();
        revoke_device(&e, &s.mgr_a, s.mgr_a_id, own, ok)
            .await
            .unwrap();
        assert!(!session_ok(&pool, s.mgr_a_id, own).await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_check_from_the_future_does_not_count(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let now = Utc::now();
        let future = Reauth::new(Some(now + Duration::minutes(1)), now);
        assert_eq!(
            start_own_enrollment(&e, &s.mgr_a, future)
                .await
                .unwrap_err(),
            StaffError::ReauthRequired
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn enrolling_an_employee_needs_no_passkey_check(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let none = Reauth::new(None, Utc::now());
        start_enrollment(&e, &s.mgr_a, s.emp_a, none).await.unwrap();
        start_enrollment(&e, &s.admin, s.emp_b, none).await.unwrap();
        // Scope still comes first.
        assert_eq!(
            start_enrollment(&e, &s.mgr_a, s.emp_b, none)
                .await
                .unwrap_err(),
            StaffError::Forbidden
        );
        assert_eq!(
            audit_actions(&pool).await,
            vec!["enrollment.issued", "enrollment.issued"]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn self_enrollment_is_marked_in_the_audit_log(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        start_own_enrollment(&e, &s.mgr_a, fresh()).await.unwrap();
        start_enrollment(&e, &s.admin, s.mgr_a_id, fresh())
            .await
            .unwrap();
        let fields: Vec<Vec<String>> =
            sqlx::query_scalar("SELECT changed_fields FROM audit_log ORDER BY at, id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            fields,
            vec![
                vec!["enrollment_token".to_string(), "self".to_string()],
                vec!["enrollment_token".to_string()],
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn revoking_a_device_is_refused_when_the_owner_left_scope_meanwhile(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let key = add_passkey(&pool, s.emp_a, b"a").await;
        let promote = async {
            role::assign(&pool, s.emp_a, Role::Manager, Some(s.site_a), None)
                .await
                .unwrap();
        };
        assert_eq!(
            revoke_device_gap(&e, &s.mgr_a, s.emp_a, key, fresh(), promote).await,
            Err(StaffError::Forbidden)
        );
        assert!(session_ok(&pool, s.emp_a, key).await);
        assert!(audit_actions(&pool).await.is_empty());
    }
}
