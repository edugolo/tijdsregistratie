//! Payroll export: neutral rows from validated hours, profiles (shipped and custom), batches and
//! the checks in front of them. HR and admins only (managers get no export for now); custom
//! profiles are admin only. Only days before today (organisation time zone) in a validated
//! period are exportable: later days are left out, anything else is reported as a problem and
//! nothing is produced. A day is exported under the site where it was worked (the site of its
//! events) and needs that site's validation. The file is never stored; a batch records the
//! inputs (with the period cut off at yesterday) and the checksum, and the same inputs give the
//! same bytes (the "generated at" stamp of a file is the end of the period, not the wall clock).
//! At most [`MAX_EXPORT_ROWS`] rows, and [`MAX_CONCURRENT_EXPORTS`] exports are generated at once.
//!
//! Audit rows and batches hold ids, profile keys and counts, never a name or a payroll number.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, NaiveDate, NaiveTime, Timelike, Utc};
use chrono_tz::Tz;
use dioxus::prelude::ServerFnError;
use export::{
    ExportKind, ExportOutput, ExportPeriod, ExportRow, Profile, ProfileProblem, SourceMode,
    TimeBasis,
};
use sqlx::PgPool;
use store::repo::contract_type;
use store::repo::export_batch::{self, Batch, NewBatch};
use store::repo::export_profile::{self, StoredProfile};
use store::repo::role::StaffScope;
use store::repo::site::{self, Site};
use store::repo::steering_group;
use store::repo::{RepoError, audit, person, settings, site_group, time_event, validation};
use tokio::sync::{Semaphore, SemaphorePermit};
use uuid::Uuid;

use super::hours::{
    DayFilters, HoursError, MAX_PERIOD_DAYS, PersonDays, check_period, day_bounds, day_dto,
    day_facts,
};
use super::staff::StaffEnv;
use super::steering_groups;
use crate::api::export::{
    ExportBatchDto, ExportFileDto, ExportPreviewDto, ExportProblemsDto, ExportProfileDto,
    ExportSteeringGroupDto, MissingPayrollDto, MissingSteeringGroupDto, SupersededDto,
    TimeBasisDto, UnencodablePersonDto, UnvalidatedPeriodDto,
};

/// Rows of a preview.
pub const PREVIEW_ROWS: usize = 20;
const HISTORY_MAX: u32 = 200;
const PROFILE_NAME_MAX_CHARS: usize = 100;
const PROFILE_TOML_MAX_BYTES: usize = 65_536;
/// Most rows (person-days) of one export.
pub const MAX_EXPORT_ROWS: usize = 200_000;
/// Person-days that are looked at before the rows are known: twice the row limit, because most
/// people have no hours on weekends and holidays.
const MAX_SCANNED_PERSON_DAYS: i64 = 2 * MAX_EXPORT_ROWS as i64;
/// Exports generated at the same moment; further requests get "busy".
pub const MAX_CONCURRENT_EXPORTS: usize = 2;

/// The global limit on export generation (each export holds every row in memory).
pub struct ExportSlots(Semaphore);

impl ExportSlots {
    pub const fn new(permits: usize) -> Self {
        Self(Semaphore::const_new(permits))
    }

    /// A slot while an export is generated, or `Busy` when all are taken.
    pub fn try_acquire(&self) -> Result<SemaphorePermit<'_>> {
        self.0.try_acquire().map_err(|_| ExportError::Busy)
    }
}

// Unit tests run many exports at once; the limit itself is tested on its own instance.
static EXPORT_SLOTS: ExportSlots = ExportSlots::new(if cfg!(test) {
    64
} else {
    MAX_CONCURRENT_EXPORTS
});

/// Take one of the global export slots for the duration of the request.
pub fn export_slot() -> Result<SemaphorePermit<'static>> {
    EXPORT_SLOTS.try_acquire()
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ExportError {
    #[error("forbidden")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("invalid input: {0}")]
    Invalid(&'static str),
    /// Sites not validated, people without a payroll number or with an unencodable value.
    #[error("export blocked")]
    Blocked(ExportProblemsDto),
    /// An export per steering group without a single row: nothing to export.
    #[error("nothing to export")]
    Empty,
    /// More than [`MAX_EXPORT_ROWS`] rows: choose a shorter period or fewer sites.
    #[error("export too large")]
    TooLarge,
    /// All export slots are taken: try again in a moment.
    #[error("busy")]
    Busy,
    /// The profile cannot be loaded or applied; the problems say what to fix.
    #[error("invalid profile")]
    ProfileInvalid(Vec<ProfileProblem>),
    #[error("internal error")]
    Internal,
}

pub type Result<T> = std::result::Result<T, ExportError>;

impl From<RepoError> for ExportError {
    fn from(e: RepoError) -> Self {
        match e {
            RepoError::NotFound => Self::NotFound,
            // Repository errors carry no personal data, so they may be logged.
            e => {
                tracing::error!(error = %e, "export operation failed");
                Self::Internal
            }
        }
    }
}

impl From<sqlx::Error> for ExportError {
    fn from(e: sqlx::Error) -> Self {
        RepoError::from(e).into()
    }
}

impl From<HoursError> for ExportError {
    fn from(e: HoursError) -> Self {
        match e {
            HoursError::Forbidden => Self::Forbidden,
            HoursError::NotFound => Self::NotFound,
            HoursError::Invalid(what) => Self::Invalid(what),
            HoursError::SameTime => Self::Invalid("time"),
            HoursError::PeriodValidated
            | HoursError::Conflict(_)
            | HoursError::Exported { .. }
            | HoursError::Internal => Self::Internal,
        }
    }
}

impl From<ExportError> for ServerFnError {
    fn from(e: ExportError) -> Self {
        let (code, message, details) = match e {
            ExportError::Forbidden => (403, "forbidden", None),
            ExportError::NotFound => (404, "not found", None),
            ExportError::Invalid(_) => (400, "invalid input", None),
            ExportError::Blocked(problems) => {
                (409, "export blocked", serde_json::to_value(problems).ok())
            }
            // The details are `ProfileProblemDto`s: the wire format of `ProfileProblem`.
            ExportError::ProfileInvalid(problems) => {
                (400, "invalid profile", serde_json::to_value(problems).ok())
            }
            ExportError::Empty => (409, "nothing to export", None),
            ExportError::TooLarge => (413, "export too large", None),
            ExportError::Busy => (429, "busy", None),
            ExportError::Internal => (500, "internal error", None),
        };
        ServerFnError::ServerError {
            message: message.to_string(),
            code,
            details,
        }
    }
}

fn require_org_wide(scope: &StaffScope) -> Result<()> {
    scope
        .can_view_all_sites()
        .then_some(())
        .ok_or(ExportError::Forbidden)
}

fn require_admin(scope: &StaffScope) -> Result<()> {
    scope
        .can_manage_settings()
        .then_some(())
        .ok_or(ExportError::Forbidden)
}

/// Who asks for an export: a staff member, or an API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Person(Uuid),
    ApiKey(Uuid),
}

impl From<TimeBasisDto> for TimeBasis {
    fn from(b: TimeBasisDto) -> Self {
        match b {
            TimeBasisDto::Registered => TimeBasis::Registered,
            TimeBasisDto::Contract => TimeBasis::Contract,
        }
    }
}

fn basis_str(basis: TimeBasis) -> &'static str {
    match basis {
        TimeBasis::Registered => "registered",
        TimeBasis::Contract => "contract",
    }
}

fn basis_dto(stored: &str) -> TimeBasisDto {
    if stored == "registered" {
        TimeBasisDto::Registered
    } else {
        TimeBasisDto::Contract
    }
}

// --- profiles ---

/// A profile ready to use. `key` is the shipped id or the uuid of a custom profile.
#[derive(Debug, Clone)]
pub struct ResolvedProfile {
    pub key: String,
    pub name: String,
    pub toml: String,
    pub profile: Profile,
    pub shipped: bool,
    pub active: bool,
}

impl ResolvedProfile {
    /// `csv` or `xlsx`.
    pub fn format_name(&self) -> &'static str {
        match self.profile.format {
            export::Format::Csv => "csv",
            export::Format::Xlsx => "xlsx",
        }
    }

    pub fn dto(&self) -> ExportProfileDto {
        ExportProfileDto {
            key: self.key.clone(),
            name: self.name.clone(),
            description: self.profile.description.clone(),
            format: self.format_name().to_string(),
            shipped: self.shipped,
            active: self.active,
            toml: self.toml.clone(),
        }
    }
}

/// Every validation problem; a parse error is one problem.
fn parse_profile(toml: &str) -> Result<Profile> {
    Profile::from_toml(toml).map_err(render_error)
}

fn render_error(e: export::ExportError) -> ExportError {
    use export::ExportError as E;
    match &e {
        E::ProfileInvalid(problems) => ExportError::ProfileInvalid(problems.clone()),
        E::ProfileParse(detail) => ExportError::ProfileInvalid(vec![ProfileProblem::Parse {
            detail: detail.clone(),
        }]),
        E::MissingCode { kind } => {
            ExportError::ProfileInvalid(vec![ProfileProblem::MissingCode { kind: kind.clone() }])
        }
        E::Unencodable { encoding } => {
            ExportError::ProfileInvalid(vec![ProfileProblem::Unencodable {
                encoding: (*encoding).to_owned(),
            }])
        }
        E::Format(detail) => ExportError::ProfileInvalid(vec![ProfileProblem::Format {
            detail: detail.clone(),
        }]),
        // The rows were checked for payroll numbers before rendering; `render_failure` turns
        // unencodable values into problems.
        E::MissingPersonKey { .. } | E::UnencodablePersons { .. } | E::Csv(_) | E::Xlsx(_) => {
            tracing::error!("export rendering failed: {}", kind_of(&e));
            ExportError::Internal
        }
    }
}

/// The error without its message: `MissingPersonKey` lists names, `UnencodablePersons` keys.
fn kind_of(e: &export::ExportError) -> &'static str {
    use export::ExportError as E;
    match e {
        E::MissingPersonKey { .. } => "missing person key",
        E::UnencodablePersons { .. } => "unencodable persons",
        E::Csv(_) => "csv",
        E::Xlsx(_) => "xlsx",
        _ => "other",
    }
}

fn shipped(id: &str, toml: &str) -> Result<ResolvedProfile> {
    let profile = parse_profile(toml)?;
    Ok(ResolvedProfile {
        key: id.to_string(),
        name: profile.name.clone(),
        toml: toml.to_string(),
        profile,
        shipped: true,
        active: true,
    })
}

pub fn custom(stored: StoredProfile) -> Result<ResolvedProfile> {
    let profile = parse_profile(&stored.toml)?;
    Ok(ResolvedProfile {
        key: stored.id.to_string(),
        name: stored.name,
        toml: stored.toml,
        profile,
        shipped: false,
        active: stored.active,
    })
}

/// A shipped profile by id or a custom one by uuid. Inactive custom profiles are `NotFound`
/// unless `allow_inactive`.
pub async fn resolve_profile(
    pool: &PgPool,
    key: &str,
    allow_inactive: bool,
) -> Result<ResolvedProfile> {
    if let Some((id, toml)) = export::SHIPPED_PROFILES.iter().find(|(id, _)| *id == key) {
        return shipped(id, toml);
    }
    let id = Uuid::parse_str(key).map_err(|_| ExportError::NotFound)?;
    let stored = export_profile::get(pool, id)
        .await?
        .filter(|p| p.active || allow_inactive)
        .ok_or(ExportError::NotFound)?;
    custom(stored)
}

/// Shipped profiles, then custom ones (inactive ones only with `include_inactive`). A stored
/// profile that no longer parses is logged and skipped.
pub async fn resolved_profiles(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<ResolvedProfile>> {
    let mut out = Vec::new();
    for (id, toml) in export::SHIPPED_PROFILES {
        out.push(shipped(id, toml)?);
    }
    for stored in export_profile::list(pool).await? {
        if !stored.active && !include_inactive {
            continue;
        }
        let id = stored.id;
        match custom(stored) {
            Ok(profile) => out.push(profile),
            Err(_) => tracing::error!(profile = %id, "stored export profile no longer parses"),
        }
    }
    Ok(out)
}

pub async fn list_profiles(pool: &PgPool, scope: &StaffScope) -> Result<Vec<ExportProfileDto>> {
    require_org_wide(scope)?;
    let profiles = resolved_profiles(pool, scope.can_manage_settings()).await?;
    Ok(profiles.iter().map(ResolvedProfile::dto).collect())
}

/// The steering groups an export can be made for (HR and admins), by code.
pub async fn list_steering_groups(
    pool: &PgPool,
    scope: &StaffScope,
) -> Result<Vec<ExportSteeringGroupDto>> {
    require_org_wide(scope)?;
    Ok(steering_group::list(pool, false)
        .await?
        .into_iter()
        .map(steering_groups::option)
        .collect())
}

/// The trimmed name of a profile after the checks both the staff app and the API apply: name and
/// TOML within their limits and the TOML a valid profile (`ProfileInvalid` lists the problems).
pub fn check_profile_input<'a>(name: &'a str, toml: &str) -> Result<&'a str> {
    let name = name.trim();
    let name_chars = name.chars().count();
    if name_chars == 0 || name_chars > PROFILE_NAME_MAX_CHARS || name.chars().any(char::is_control)
    {
        return Err(ExportError::Invalid("name"));
    }
    if toml.trim().is_empty() || toml.len() > PROFILE_TOML_MAX_BYTES || toml.contains('\0') {
        return Err(ExportError::Invalid("toml"));
    }
    parse_profile(toml)?;
    Ok(name)
}

/// Creates (`id` `None`) or replaces a custom profile and audits it, inside the caller's
/// transaction. `actor` is the staff member, `None` for an API key. The input must have passed
/// [`check_profile_input`].
pub async fn write_profile(
    tx: &mut sqlx::PgConnection,
    actor: Option<Uuid>,
    id: Option<Uuid>,
    name: &str,
    toml: &str,
) -> Result<StoredProfile> {
    let (stored, action) = match id {
        None => (
            export_profile::create(&mut *tx, name, toml, actor).await?,
            "export_profile.created",
        ),
        Some(id) => {
            if !export_profile::update(&mut *tx, id, name, toml).await? {
                return Err(ExportError::NotFound);
            }
            let stored = export_profile::get(&mut *tx, id)
                .await?
                .ok_or(ExportError::NotFound)?;
            (stored, "export_profile.updated")
        }
    };
    audit::record(
        &mut *tx,
        actor,
        action,
        "export_profile",
        Some(stored.id),
        &["name", "toml"],
    )
    .await?;
    Ok(stored)
}

pub async fn save_profile(
    pool: &PgPool,
    scope: &StaffScope,
    id: Option<Uuid>,
    name: &str,
    toml: &str,
) -> Result<ExportProfileDto> {
    require_admin(scope)?;
    let name = check_profile_input(name, toml)?;
    let mut tx = pool.begin().await?;
    let stored = write_profile(&mut tx, Some(scope.person_id), id, name, toml).await?;
    tx.commit().await?;
    Ok(custom(stored)?.dto())
}

pub async fn deactivate_profile(pool: &PgPool, scope: &StaffScope, id: Uuid) -> Result<()> {
    require_admin(scope)?;
    let mut tx = pool.begin().await?;
    if !export_profile::set_active(&mut *tx, id, false).await? {
        return Err(ExportError::NotFound);
    }
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "export_profile.deactivated",
        "export_profile",
        Some(id),
        &["active"],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The profile with the requested time basis (default: its own), and that basis.
fn with_basis(base: &Profile, requested: Option<TimeBasis>) -> (Profile, TimeBasis) {
    let basis = requested.unwrap_or(base.time_basis);
    let mut profile = base.clone();
    profile.time_basis = basis;
    (profile, basis)
}

// --- sites ---

/// The sites an export covers, sorted and without duplicates. `requested` empty: every active
/// site with employees (within `restriction`, the sites an API key may see). A requested site
/// outside the restriction is `Forbidden`; existence is checked later.
pub async fn resolve_sites(
    pool: &PgPool,
    requested: &[Uuid],
    restriction: Option<&[Uuid]>,
) -> Result<Vec<Uuid>> {
    let allowed = |id: &Uuid| restriction.is_none_or(|r| r.contains(id));
    let mut sites: Vec<Uuid> = if requested.is_empty() {
        let found: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT r.site_id FROM role_assignment r JOIN site s ON s.id = r.site_id \
             WHERE r.role = 'employee' AND s.active",
        )
        .fetch_all(pool)
        .await?;
        found.into_iter().filter(allowed).collect()
    } else {
        if !requested.iter().all(allowed) {
            return Err(ExportError::Forbidden);
        }
        requested.to_vec()
    };
    sites.sort();
    sites.dedup();
    if sites.is_empty() {
        return Err(ExportError::Invalid("sites"));
    }
    Ok(sites)
}

/// The stretches of `[from, to]` not covered by any of `covered` (inclusive ranges), in order.
pub fn uncovered(
    from: NaiveDate,
    to: NaiveDate,
    covered: &[(NaiveDate, NaiveDate)],
) -> Vec<(NaiveDate, NaiveDate)> {
    let mut sorted = covered.to_vec();
    sorted.sort();
    let mut gaps = Vec::new();
    // First day that is not known to be covered yet.
    let mut next = from;
    for (start, end) in sorted {
        if next > to {
            break;
        }
        if start > next {
            let gap_end = start.pred_opt().map_or(to, |d| d.min(to));
            gaps.push((next, gap_end));
        }
        if end >= next {
            next = end.succ_opt().unwrap_or(NaiveDate::MAX);
        }
    }
    if next <= to {
        gaps.push((next, to));
    }
    gaps
}

// --- neutral rows ---

/// A person with a payroll number, to turn the keys of an encoding problem back into people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyedPerson {
    pub id: Uuid,
    pub name: String,
    pub key: String,
}

/// Neutral rows of the sites' people plus what blocks the export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub rows: Vec<ExportRow>,
    pub problems: ExportProblemsDto,
    pub people: Vec<KeyedPerson>,
    /// The selected sites and the sites outside them whose validation the rows needed, sorted.
    pub validated_sites: Vec<Uuid>,
    /// Days (of the selection, per site) that belong to no steering group, where the organisation
    /// uses steering groups. They block only when the profile has a steering group column.
    pub unassigned_days: u32,
}

/// Refuses a selection that would look at too many person-days before any row exists.
fn check_scan(people: usize, days: i64) -> Result<()> {
    let people = i64::try_from(people).unwrap_or(i64::MAX);
    if people.saturating_mul(days) > MAX_SCANNED_PERSON_DAYS {
        return Err(ExportError::TooLarge);
    }
    Ok(())
}

fn check_rows(rows: usize) -> Result<()> {
    if rows > MAX_EXPORT_ROWS {
        return Err(ExportError::TooLarge);
    }
    Ok(())
}

fn local_time(tz: Tz, ms: i64) -> Option<NaiveTime> {
    DateTime::from_timestamp_millis(ms)?
        .with_timezone(&tz)
        .time()
        .with_nanosecond(0)
}

fn local_day(tz: Tz, t: DateTime<Utc>) -> NaiveDate {
    t.with_timezone(&tz).date_naive()
}

/// Consecutive days as inclusive ranges, in order.
fn day_ranges(days: &BTreeSet<NaiveDate>) -> Vec<(NaiveDate, NaiveDate)> {
    let mut out: Vec<(NaiveDate, NaiveDate)> = Vec::new();
    for &day in days {
        match out.last_mut() {
            Some((_, end)) if end.succ_opt() == Some(day) => *end = day,
            _ => out.push((day, day)),
        }
    }
    out
}

/// What an export covers: the people of some sites (every day is exported under the site where
/// it was worked), or the days of some steering groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    Sites(&'a [Uuid]),
    SteeringGroups(&'a [Uuid]),
}

/// The days of `days` that no validation of `covered` spans, as inclusive ranges.
fn open_ranges(
    days: &BTreeSet<NaiveDate>,
    covered: &[(NaiveDate, NaiveDate)],
) -> Vec<(NaiveDate, NaiveDate)> {
    let open: BTreeSet<NaiveDate> = days
        .iter()
        .copied()
        .filter(|d| !covered.iter().any(|(start, end)| start <= d && d <= end))
        .collect();
    day_ranges(&open)
}

/// One row per person per day, from the effective events after corrections, with the contract
/// minutes of the day. For [`Target::Sites`] these are the employees of the sites; for
/// [`Target::SteeringGroups`] everybody with a day in the period, and then only the days that
/// belong to one of the groups. `target` must be resolved and authorised by the caller and `to`
/// must lie before today (see [`past_only`]).
///
/// Per site, each day is exported under the site where it was worked (the site of its first
/// event; a day without events, a contract day, falls under the first of the person's sites in
/// the selection). Every selected site must be validated for the whole period. Per steering
/// group, a day is exported under the site that decides it (its first effective event; a day
/// without events: the person's first employee site, and a person without employee site has no
/// such day). Either way a site outside the selection where somebody worked on an exported day
/// must be validated for that day: per steering group that is every site with an event.
///
/// What is not validated, people without a payroll number, and days that miss a steering group
/// where one is needed are reported in `problems`; the rows are complete either way (a missing
/// payroll number is an empty `person_key`). A day misses a group when no link is in force at
/// all, from the day the organisation started to use groups (see
/// `DayFacts::steering_missing`); a person put in no group on purpose does not miss one. It
/// blocks per steering group (for everybody with a day in the period, as a day without a group
/// might belong to the chosen one), and per site when `group_field`: the profile has a steering
/// group column.
pub async fn export_rows(
    env: &StaffEnv<'_>,
    target: Target<'_>,
    from: NaiveDate,
    to: NaiveDate,
    basis: TimeBasis,
    group_field: bool,
    now: DateTime<Utc>,
) -> Result<Prepared> {
    check_period(from, to, MAX_PERIOD_DAYS)?;
    let tz = settings::get_settings(env.pool).await?.timezone;
    if to >= local_day(tz, now) {
        return Err(ExportError::Invalid("future"));
    }
    let all_sites: HashMap<Uuid, Site> = site::list_sites(env.pool, env.keys, false)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let labels = steering_group::labels(env.pool).await?;

    let mut seen = HashSet::new();
    let mut people = Vec::new();
    let mut fallback_site: HashMap<Uuid, Uuid> = HashMap::new();
    let (site_ids, group_ids): (&[Uuid], &[Uuid]) = match target {
        Target::Sites(site_ids) => {
            for id in site_ids {
                let site = all_sites.get(id).ok_or(ExportError::NotFound)?;
                for p in person::list_people_for_sites(env.pool, env.keys, &[site.id]).await? {
                    if seen.insert(p.id) {
                        fallback_site.insert(p.id, site.id);
                        people.push(p);
                    }
                }
            }
            (site_ids, &[][..])
        }
        Target::SteeringGroups(group_ids) => {
            if group_ids.is_empty() || !group_ids.iter().all(|g| labels.contains_key(g)) {
                return Err(ExportError::NotFound);
            }
            // Whoever has a day in the period may have one that belongs to the group.
            people = person::list_all_people(env.pool, env.keys).await?;
            (&[][..], group_ids)
        }
    };
    check_scan(people.len(), (to - from).num_days() + 1)?;
    let ids: Vec<Uuid> = people.iter().map(|p| p.id).collect();
    let mut facts: HashMap<Uuid, PersonDays> =
        day_facts(env, tz, &ids, from, to, now, &DayFilters::all())
            .await?
            .into_iter()
            .map(|p| (p.person_id, p))
            .collect();
    let payroll = person::payroll_numbers(env.pool, env.keys, &ids).await?;
    let contract_types = contract_type::codes_for(env.pool, &ids).await?;

    let (from_utc, _) = day_bounds(tz, from)?;
    let (_, to_utc) = day_bounds(tz, to)?;
    let mut worked_at: HashMap<(Uuid, NaiveDate), Vec<Uuid>> = HashMap::new();
    for e in time_event::events_between(env.pool, &ids, from_utc, to_utc).await? {
        if let Some(site) = e.site_id {
            let sites = worked_at
                .entry((e.person_id, local_day(tz, e.server_ts)))
                .or_default();
            if !sites.contains(&site) {
                sites.push(site);
            }
        }
    }

    let groups = site_group::groups_by_site(env.pool).await?;
    let source_mode = match basis {
        TimeBasis::Registered => SourceMode::Registered,
        TimeBasis::Contract => SourceMode::Contract,
    };
    let per_group = !group_ids.is_empty();
    let mut problems = ExportProblemsDto::default();
    let mut keyed = Vec::new();
    let mut rows = Vec::new();
    let mut unassigned_days = 0u32;
    // Sites that are not selected, or that no site selection exists for (per steering group),
    // where somebody worked on an exported day: their validation is needed for those days.
    let mut outside: BTreeMap<Uuid, BTreeSet<NaiveDate>> = BTreeMap::new();
    for p in people {
        let Some(PersonDays {
            days, own_sites, ..
        }) = facts.remove(&p.id)
        else {
            continue;
        };
        let fallback = fallback_site
            .get(&p.id)
            .copied()
            .or_else(|| own_sites.first().copied());
        let first_row = rows.len();
        let mut lacks_group = false;
        for facts_day in days {
            let (date, day_site, group_id) = (
                facts_day.date,
                facts_day.day_site,
                facts_day.steering_group_id,
            );
            // A day without any site cannot be validated: a contract day of a person without
            // employee site is left out of an export per steering group.
            if per_group && day_site.is_none() && fallback.is_none() {
                continue;
            }
            unassigned_days += u32::from(facts_day.steering_applies && group_id.is_none());
            lacks_group |= facts_day.steering_missing && (per_group || group_field);
            if per_group && !group_id.is_some_and(|g| group_ids.contains(&g)) {
                continue;
            }
            let day = day_dto(facts_day, &labels);
            let worked = worked_at.get(&(p.id, date)).map_or(&[][..], Vec::as_slice);
            for site in worked.iter().filter(|s| !site_ids.contains(s)) {
                outside.entry(*site).or_default().insert(date);
            }
            let site_id = if per_group {
                let site = day_site.or(fallback);
                if let Some(site) = site.filter(|_| worked.is_empty()) {
                    outside.entry(site).or_default().insert(date);
                }
                site
            } else {
                worked.first().copied().or(fallback)
            };
            let site = site_id.and_then(|id| all_sites.get(&id));
            let group = site.and_then(|s| groups.get(&s.id));
            let key = payroll.get(&p.id);
            rows.push(ExportRow {
                person_key: key.cloned().unwrap_or_default(),
                person_name: p.display_name.clone(),
                // Also the code of a deactivated type: the person keeps it.
                contract_type: contract_types.get(&p.id).cloned().unwrap_or_default(),
                site_code: site.and_then(|s| s.cost_centre.clone()),
                group_name: group.map(|g| g.name.clone()),
                group_cost_centre: group.and_then(|g| g.cost_centre.clone()),
                steering_group_code: day.steering_group_code,
                steering_group_name: day.steering_group_name,
                date,
                start: day.start.and_then(|ms| local_time(tz, ms)),
                stop: day.stop.and_then(|ms| local_time(tz, ms)),
                break_minutes: day.break_minutes,
                worked_minutes: day.worked_minutes,
                contract_minutes: day.contract_minutes,
                kind: ExportKind::Worked,
                source_mode,
            });
        }
        // Whoever has rows needs a payroll number.
        if rows.len() > first_row {
            match payroll.get(&p.id) {
                Some(key) => keyed.push(KeyedPerson {
                    id: p.id,
                    name: p.display_name.clone(),
                    key: key.clone(),
                }),
                None => problems.missing_payroll.push(MissingPayrollDto {
                    person_id: p.id,
                    name: p.display_name.clone(),
                }),
            }
        }
        if lacks_group {
            problems
                .missing_steering_group
                .push(MissingSteeringGroupDto {
                    person_id: p.id,
                    name: p.display_name.clone(),
                });
        }
    }
    check_rows(rows.len())?;

    let checked: Vec<Uuid> = site_ids
        .iter()
        .copied()
        .chain(outside.keys().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let validations = validation::active_between(env.pool, &checked, from, to).await?;
    let covered_of = |site: Uuid| -> Vec<(NaiveDate, NaiveDate)> {
        validations
            .iter()
            .filter(|v| v.site_id == site)
            .map(|v| (v.period_start, v.period_end))
            .collect()
    };
    let site_name = |id: &Uuid| {
        all_sites
            .get(id)
            .map(|s| s.name.clone())
            .ok_or(ExportError::NotFound)
    };
    for id in site_ids {
        let name = site_name(id)?;
        for (gap_from, gap_to) in uncovered(from, to, &covered_of(*id)) {
            problems.unvalidated.push(UnvalidatedPeriodDto {
                site_id: *id,
                site_name: name.clone(),
                from: gap_from,
                to: gap_to,
            });
        }
    }
    for (site_id, days) in &outside {
        let name = site_name(site_id)?;
        for (gap_from, gap_to) in open_ranges(days, &covered_of(*site_id)) {
            problems.unvalidated.push(UnvalidatedPeriodDto {
                site_id: *site_id,
                site_name: name.clone(),
                from: gap_from,
                to: gap_to,
            });
        }
    }
    Ok(Prepared {
        rows,
        problems,
        people: keyed,
        validated_sites: checked,
        unassigned_days,
    })
}

/// A selection cut off at yesterday: days from today on (organisation time zone) are not
/// validated, may still change and are never exported. `sel.to < sel.from` means nothing is
/// left to export.
#[derive(Debug, Clone, Copy)]
pub struct PastOnly<'a> {
    pub sel: Selection<'a>,
    /// First day that was left out, `None` when the whole period lies in the past.
    pub excluded_from: Option<NaiveDate>,
}

impl PastOnly<'_> {
    pub fn is_empty(&self) -> bool {
        self.sel.to < self.sel.from
    }
}

pub async fn past_only<'a>(
    env: &StaffEnv<'_>,
    sel: &Selection<'a>,
    now: DateTime<Utc>,
) -> Result<PastOnly<'a>> {
    check_period(sel.from, sel.to, MAX_PERIOD_DAYS)?;
    let tz = settings::get_settings(env.pool).await?.timezone;
    let today = local_day(tz, now);
    if sel.to < today {
        return Ok(PastOnly {
            sel: *sel,
            excluded_from: None,
        });
    }
    let yesterday = today.pred_opt().ok_or(ExportError::Internal)?;
    Ok(PastOnly {
        sel: Selection {
            to: yesterday,
            ..*sel
        },
        excluded_from: Some(sel.from.max(today)),
    })
}

/// A rendering failure as an export error: values the file encoding cannot hold become problems
/// that name the persons, everything else as [`render_error`].
fn render_failure(e: export::ExportError, prepared: &Prepared) -> ExportError {
    let export::ExportError::UnencodablePersons { person_keys, .. } = &e else {
        return render_error(e);
    };
    let mut unencodable: Vec<UnencodablePersonDto> = prepared
        .people
        .iter()
        .filter(|p| person_keys.contains(&p.key))
        .map(|p| UnencodablePersonDto {
            person_id: p.id,
            name: p.name.clone(),
        })
        .collect();
    unencodable.sort_by(|a, b| (&a.name, a.person_id).cmp(&(&b.name, b.person_id)));
    ExportError::Blocked(ExportProblemsDto {
        unencodable,
        ..ExportProblemsDto::default()
    })
}

/// The period of a file. Its stamp is the end of the period so that regenerating gives the same
/// bytes; the real time of an export is the batch's `created_at`.
async fn export_period(env: &StaffEnv<'_>, from: NaiveDate, to: NaiveDate) -> Result<ExportPeriod> {
    let organisation = settings::get_settings(env.pool).await?.display_name;
    Ok(ExportPeriod {
        from,
        to,
        generated_at: to.and_time(NaiveTime::MIN).and_utc(),
        organisation,
    })
}

/// What to export. `site_ids` are resolved sites (see [`resolve_sites`]) when passed to
/// [`render_output`] and [`produce`], the requested ones for [`preview`] and [`file`].
#[derive(Debug, Clone, Copy)]
pub struct Selection<'a> {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub site_ids: &'a [Uuid],
    /// Export the days of these steering groups instead of the people of sites: not together with
    /// `site_ids`. Empty: per site.
    pub steering_group_ids: &'a [Uuid],
    /// `None`: the profile's own time basis.
    pub basis: Option<TimeBasisDto>,
}

impl Selection<'_> {
    /// What the selection covers, once resolved (see [`resolve_selection`]).
    pub fn target(&self) -> Target<'_> {
        if self.steering_group_ids.is_empty() {
            Target::Sites(self.site_ids)
        } else {
            Target::SteeringGroups(self.steering_group_ids)
        }
    }
}

/// Resolves a requested selection: the sites as [`resolve_sites`], or the steering groups
/// (sorted, without duplicates; their existence is checked when the rows are made). Sites and
/// steering groups together are invalid; a restricted API key (`restriction`) may not export per
/// steering group, as a group reaches over every site.
pub async fn resolve_selection(
    pool: &PgPool,
    sites: &[Uuid],
    steering_groups: &[Uuid],
    restriction: Option<&[Uuid]>,
) -> Result<(Vec<Uuid>, Vec<Uuid>)> {
    if steering_groups.is_empty() {
        return Ok((resolve_sites(pool, sites, restriction).await?, Vec::new()));
    }
    if !sites.is_empty() {
        return Err(ExportError::Invalid("steering_groups"));
    }
    if restriction.is_some() {
        return Err(ExportError::Forbidden);
    }
    let mut groups = steering_groups.to_vec();
    groups.sort();
    groups.dedup();
    Ok((Vec::new(), groups))
}

/// Renders the file, or `Blocked` with the problems. Deterministic for the same inputs. `sel`
/// must end before today (see [`past_only`]).
pub async fn render_output(
    env: &StaffEnv<'_>,
    profile: &ResolvedProfile,
    sel: &Selection<'_>,
    now: DateTime<Utc>,
) -> Result<(ExportOutput, TimeBasis, Vec<Uuid>)> {
    let (run, basis) = with_basis(&profile.profile, sel.basis.map(TimeBasis::from));
    let group_field = run.columns.iter().any(|c| c.field.is_steering_group());
    let prepared =
        export_rows(env, sel.target(), sel.from, sel.to, basis, group_field, now).await?;
    if !prepared.problems.is_empty() {
        return Err(ExportError::Blocked(prepared.problems));
    }
    let period = export_period(env, sel.from, sel.to).await?;
    let output =
        export::render(&run, &prepared.rows, &period).map_err(|e| render_failure(e, &prepared))?;
    Ok((output, basis, prepared.validated_sites))
}

pub struct Produced {
    pub output: ExportOutput,
    pub filename: String,
    pub batch: Batch,
}

/// `export-<name>-<from>-<to>.<ext>` with the profile name reduced to ASCII.
fn filename(profile: &ResolvedProfile, from: NaiveDate, to: NaiveDate, ext: &str) -> String {
    let slug: String = profile
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() { "export" } else { &slug };
    format!("export-{slug}-{from}-{to}.{ext}")
}

/// Renders the file and records the batch and its audit row in one transaction. The period of
/// the file and the batch ends at yesterday at the latest.
pub async fn produce(
    env: &StaffEnv<'_>,
    actor: Actor,
    profile: &ResolvedProfile,
    sel: &Selection<'_>,
    now: DateTime<Utc>,
) -> Result<Produced> {
    let past = past_only(env, sel, now).await?;
    if past.is_empty() {
        return Err(ExportError::Invalid("future"));
    }
    let sel = &past.sel;
    // The site locks of a reopen come first, and all of them: the sites outside the selection
    // where someone worked are only known after the events are read, and their validations count
    // too. A reopen that commits before this is seen by the render below; one that comes later
    // waits and then sees the batch (and refuses, or supersedes it). One global order, so two
    // exports never wait for each other. Validation, reopen and corrections of any site wait
    // while this export renders.
    let mut tx = env.pool.begin().await?;
    validation::lock_all_sites(&mut tx).await?;
    let (output, basis, validated_sites) = render_output(env, profile, sel, now).await?;
    if !sel.steering_group_ids.is_empty() && output.row_count == 0 {
        return Err(ExportError::Empty);
    }
    let (created_by, api_key_id) = match actor {
        Actor::Person(id) => (Some(id), None),
        Actor::ApiKey(id) => (None, Some(id)),
    };
    let profile_sha256 = export::sha256_hex(profile.toml.as_bytes());
    let batch = export_batch::insert(
        &mut *tx,
        &NewBatch {
            profile: &profile.key,
            profile_sha256: &profile_sha256,
            period_from: sel.from,
            period_to: sel.to,
            site_ids: sel.site_ids,
            steering_group_ids: (!sel.steering_group_ids.is_empty())
                .then_some(sel.steering_group_ids),
            validated_site_ids: &validated_sites,
            time_basis: basis_str(basis),
            row_count: i32::try_from(output.row_count).map_err(|_| ExportError::Internal)?,
            sha256: &output.sha256,
            created_by,
            api_key_id,
        },
    )
    .await?;
    let mut fields = vec![format!("profile:{}", profile.key)];
    if let Some(key) = api_key_id {
        fields.push(format!("api_key:{key}"));
    }
    let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
    audit::record(
        &mut *tx,
        created_by,
        "export.created",
        "export_batch",
        Some(batch.id),
        &fields,
    )
    .await?;
    tx.commit().await?;
    Ok(Produced {
        filename: filename(profile, sel.from, sel.to, output.extension),
        output,
        batch,
    })
}

// --- server function logic ---

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

pub async fn preview(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    profile_key: &str,
    sel: &Selection<'_>,
    now: DateTime<Utc>,
) -> Result<ExportPreviewDto> {
    require_org_wide(scope)?;
    let profile = resolve_profile(env.pool, profile_key, false).await?;
    let (sites, groups) =
        resolve_selection(env.pool, sel.site_ids, sel.steering_group_ids, None).await?;
    let resolved = Selection {
        site_ids: &sites,
        steering_group_ids: &groups,
        ..*sel
    };
    let target = resolved.target();
    let (run, basis) = with_basis(&profile.profile, sel.basis.map(TimeBasis::from));
    let columns = || run.columns.iter().map(|c| c.header.clone()).collect();
    let past = past_only(env, sel, now).await?;
    if past.is_empty() {
        return Ok(ExportPreviewDto {
            columns: columns(),
            first_rows: Vec::new(),
            row_count: 0,
            problems: ExportProblemsDto::default(),
            excluded_from: past.excluded_from,
            unassigned_count: 0,
        });
    }
    let (from, to) = (past.sel.from, past.sel.to);
    let group_field = run.columns.iter().any(|c| c.field.is_steering_group());
    let prepared = export_rows(env, target, from, to, basis, group_field, now).await?;
    let blocked = |problems| ExportPreviewDto {
        columns: columns(),
        first_rows: Vec::new(),
        row_count: count(prepared.rows.len()),
        problems,
        excluded_from: past.excluded_from,
        unassigned_count: prepared.unassigned_days,
    };
    if !prepared.problems.is_empty() {
        return Ok(blocked(prepared.problems.clone()));
    }
    let period = export_period(env, from, to).await?;
    match export::preview(&run, &prepared.rows, &period, PREVIEW_ROWS) {
        Ok(shown) => Ok(ExportPreviewDto {
            columns: shown.headers,
            first_rows: shown.rows,
            row_count: count(shown.row_count),
            problems: ExportProblemsDto::default(),
            excluded_from: past.excluded_from,
            unassigned_count: prepared.unassigned_days,
        }),
        Err(e) => match render_failure(e, &prepared) {
            ExportError::Blocked(problems) => Ok(blocked(problems)),
            other => Err(other),
        },
    }
}

pub async fn file(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    profile_key: &str,
    sel: &Selection<'_>,
    now: DateTime<Utc>,
) -> Result<ExportFileDto> {
    require_org_wide(scope)?;
    let profile = resolve_profile(env.pool, profile_key, false).await?;
    let (sites, groups) =
        resolve_selection(env.pool, sel.site_ids, sel.steering_group_ids, None).await?;
    let resolved = Selection {
        site_ids: &sites,
        steering_group_ids: &groups,
        ..*sel
    };
    let produced = produce(
        env,
        Actor::Person(scope.person_id),
        &profile,
        &resolved,
        now,
    )
    .await?;
    Ok(ExportFileDto {
        filename: produced.filename,
        content_type: produced.output.content_type.to_string(),
        bytes_base64: STANDARD.encode(&produced.output.bytes),
        sha256: produced.output.sha256,
        batch_id: produced.batch.id,
    })
}

pub async fn history(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    limit: u32,
) -> Result<Vec<ExportBatchDto>> {
    require_org_wide(scope)?;
    let batches = export_batch::recent(env.pool, i64::from(limit.clamp(1, HISTORY_MAX))).await?;
    let mut profile_names: HashMap<String, String> = HashMap::new();
    for (id, toml) in export::SHIPPED_PROFILES {
        let profile = shipped(id, toml)?;
        profile_names.insert(profile.key, profile.name);
    }
    for stored in export_profile::list(env.pool).await? {
        profile_names.insert(stored.id.to_string(), stored.name);
    }
    let labels = steering_group::labels(env.pool).await?;
    let batch_ids: Vec<Uuid> = batches.iter().map(|b| b.id).collect();
    // Reasons are decrypted here, for HR and admins only (see `require_org_wide` above).
    let mut marks: HashMap<Uuid, export_batch::Supersession> =
        export_batch::supersessions(env.pool, env.keys, &batch_ids)
            .await?
            .into_iter()
            .map(|s| (s.batch_id, s))
            .collect();
    let mut people: HashMap<Uuid, Option<String>> = HashMap::new();
    let mut out = Vec::with_capacity(batches.len());
    for b in batches {
        let created_by_name = match b.created_by {
            None => None,
            Some(id) => person_name(env, &mut people, id).await?,
        };
        let superseded = match marks.remove(&b.id) {
            None => None,
            Some(s) => Some(SupersededDto {
                at_ms: s.superseded_at.timestamp_millis(),
                by_name: person_name(env, &mut people, s.superseded_by).await?,
                reason: s.reason,
            }),
        };
        out.push(ExportBatchDto {
            id: b.id,
            profile_name: profile_names.get(&b.profile).cloned(),
            profile_key: b.profile,
            period_from: b.period_from,
            period_to: b.period_to,
            site_ids: b.site_ids,
            steering_group_codes: {
                let mut codes: Vec<String> = b
                    .steering_group_ids
                    .iter()
                    .flatten()
                    .filter_map(|id| labels.get(id).map(|(code, _)| code.clone()))
                    .collect();
                codes.sort();
                codes
            },
            steering_group_ids: b.steering_group_ids.unwrap_or_default(),
            time_basis: basis_dto(&b.time_basis),
            row_count: u32::try_from(b.row_count).unwrap_or(0),
            sha256: b.sha256,
            created_by_name,
            via_api: b.api_key_id.is_some(),
            created_at_ms: b.created_at.timestamp_millis(),
            superseded,
        });
    }
    Ok(out)
}

/// The display name of a person, looked up once per history listing.
async fn person_name(
    env: &StaffEnv<'_>,
    cache: &mut HashMap<Uuid, Option<String>>,
    id: Uuid,
) -> Result<Option<String>> {
    if let Some(name) = cache.get(&id) {
        return Ok(name.clone());
    }
    let name = person::get_person(env.pool, env.keys, id)
        .await?
        .map(|p| p.display_name);
    cache.insert(id, name.clone());
    Ok(name)
}

/// Regenerates a recorded export from its inputs and compares the checksum. False when the
/// profile was edited, a period was reopened, or the data changed since.
pub async fn verify(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    batch_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool> {
    require_org_wide(scope)?;
    let batch = export_batch::get(env.pool, batch_id)
        .await?
        .ok_or(ExportError::NotFound)?;
    let profile = resolve_profile(env.pool, &batch.profile, true).await?;
    if export::sha256_hex(profile.toml.as_bytes()) != batch.profile_sha256 {
        return Ok(false);
    }
    let sel = Selection {
        from: batch.period_from,
        to: batch.period_to,
        site_ids: &batch.site_ids,
        steering_group_ids: batch.steering_group_ids.as_deref().unwrap_or_default(),
        basis: Some(basis_dto(&batch.time_basis)),
    };
    match render_output(env, &profile, &sel, now).await {
        Ok((output, _, _)) => Ok(output.sha256 == batch.sha256),
        // Blocked, or a period that is no longer exportable: not reproducible.
        Err(ExportError::Blocked(_) | ExportError::Invalid(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use domain::{EventKind, ZoneStatus};
    use store::repo::role::{self, Role};
    use store::repo::site::{SiteInput, ZonePolicy};
    use store::repo::time_event::{self, NewEvent};

    use super::*;
    use crate::server::hours;

    struct Keys(crypto::DataKeys, crypto::BlindIndexKey);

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

    fn at(day: u32, h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, day, h, m, 0).unwrap()
    }

    fn now() -> DateTime<Utc> {
        at(10, 12, 0)
    }

    struct Seed {
        site_a: Uuid,
        site_b: Uuid,
        eva: Uuid,
        bob: Uuid,
        admin: StaffScope,
        hr: StaffScope,
        mgr_a: StaffScope,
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

    async fn mk_person(pool: &PgPool, k: &Keys, name: &str, r: Role, site: Option<Uuid>) -> Uuid {
        let id = person::create_person(pool, &k.0, &k.1, name, None)
            .await
            .unwrap()
            .id;
        // The tests work on fixed dates in the past: people were created long before those.
        backdate_person(pool, id).await;
        role::assign(pool, id, r, site, None).await.unwrap();
        id
    }

    async fn backdate_person(pool: &PgPool, id: Uuid) {
        sqlx::query("UPDATE person SET created_at = '2026-01-01 00:00:00+00' WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn scope(pool: &PgPool, id: Uuid) -> StaffScope {
        role::scope_from_roles(id, &role::roles_of(pool, id).await.unwrap()).unwrap()
    }

    async fn clock(
        pool: &PgPool,
        k: &Keys,
        who: Uuid,
        site: Uuid,
        kind: EventKind,
        t: DateTime<Utc>,
    ) {
        time_event::append(
            pool,
            &k.0,
            NewEvent {
                person_id: who,
                kind,
                server_ts: t,
                client_ts: None,
                site_id: Some(site),
                location: None,
                zone_status: ZoneStatus::InZone,
                source: "personal",
            },
        )
        .await
        .unwrap();
    }

    /// Eva (site A, cost centre `A-100`, payroll `P001`, contract Mon-Fri) worked Monday 2 March
    /// 08:00-16:30 local; Bob (site B, payroll `P002`, no contract) Tuesday 08:00-15:00.
    async fn seed(pool: &PgPool, k: &Keys) -> Seed {
        let e = env(pool, k);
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
        let eva = mk_person(pool, k, "Eva Employee", Role::Employee, Some(site_a)).await;
        let bob = mk_person(pool, k, "Bob Employee", Role::Employee, Some(site_b)).await;
        let (admin, hr, mgr_a) = (
            scope(pool, admin).await,
            scope(pool, hr).await,
            scope(pool, mgr_a).await,
        );
        hours::set_site_cost_centre(&e, &admin, site_a, Some("A-100"))
            .await
            .unwrap();
        hours::set_payroll_number(&e, &hr, eva, Some("P001"))
            .await
            .unwrap();
        hours::set_payroll_number(&e, &hr, bob, Some("P002"))
            .await
            .unwrap();
        hours::set_contract(&e, &hr, eva, [456, 456, 228, 456, 456, 0, 0], [None; 7])
            .await
            .unwrap();
        clock(pool, k, eva, site_a, EventKind::Start, at(2, 7, 0)).await;
        clock(pool, k, eva, site_a, EventKind::Stop, at(2, 15, 30)).await;
        clock(pool, k, bob, site_b, EventKind::Start, at(3, 7, 0)).await;
        clock(pool, k, bob, site_b, EventKind::Stop, at(3, 14, 0)).await;
        Seed {
            site_a,
            site_b,
            eva,
            bob,
            admin,
            hr,
            mgr_a,
        }
    }

    async fn validate_both(pool: &PgPool, k: &Keys, s: &Seed) {
        let e = env(pool, k);
        for site in [s.site_a, s.site_b] {
            hours::validate_period(&e, &s.hr, site, d(1), d(7), now())
                .await
                .unwrap();
        }
    }

    fn sel(sites: &[Uuid]) -> Selection<'_> {
        Selection {
            from: d(1),
            to: d(7),
            site_ids: sites,
            steering_group_ids: &[],
            basis: None,
        }
    }

    fn decode(file: &ExportFileDto) -> String {
        String::from_utf8(STANDARD.decode(&file.bytes_base64).unwrap()).unwrap()
    }

    async fn batch_count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM export_batch")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[test]
    fn uncovered_lists_the_gaps() {
        let (from, to) = (d(1), d(10));
        assert_eq!(uncovered(from, to, &[]), vec![(d(1), d(10))]);
        assert!(uncovered(from, to, &[(d(1), d(10))]).is_empty());
        assert!(uncovered(from, to, &[(d(1), d(4)), (d(5), d(12))]).is_empty());
        assert_eq!(
            uncovered(from, to, &[(d(3), d(4)), (d(7), d(8))]),
            vec![(d(1), d(2)), (d(5), d(6)), (d(9), d(10))]
        );
        assert_eq!(uncovered(from, to, &[(d(1), d(4))]), vec![(d(5), d(10))]);
        // Overlapping and out-of-order ranges, reaching beyond the period.
        assert_eq!(
            uncovered(from, to, &[(d(6), d(20)), (d(1), d(3)), (d(2), d(5))]),
            Vec::new()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unvalidated_periods_are_refused_without_a_partial_export(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let sites = [s.site_a, s.site_b];

        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.first_rows.is_empty());
        // Sites come sorted by id.
        let mut expected = vec![(s.site_a, d(1), d(7)), (s.site_b, d(1), d(7))];
        expected.sort();
        let listed: Vec<(Uuid, NaiveDate, NaiveDate)> = p
            .problems
            .unvalidated
            .iter()
            .map(|u| (u.site_id, u.from, u.to))
            .collect();
        assert_eq!(listed, expected);
        let name_of = |id: Uuid| {
            p.problems
                .unvalidated
                .iter()
                .find(|u| u.site_id == id)
                .map(|u| u.site_name.as_str())
        };
        assert_eq!(name_of(s.site_a), Some("School A"));

        let err = file(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap_err();
        assert!(matches!(err, ExportError::Blocked(ref pr) if pr.unvalidated.len() == 2));

        // One site validated, the other not: still nothing is produced.
        hours::validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let err = file(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap_err();
        let ExportError::Blocked(problems) = err else {
            panic!("expected Blocked");
        };
        assert_eq!(problems.unvalidated.len(), 1);
        assert_eq!(problems.unvalidated[0].site_id, s.site_b);
        // A partly validated period lists the missing stretch only.
        hours::reopen_period(&e, &s.hr, s.site_a, d(1), d(7))
            .await
            .unwrap();
        hours::validate_period(&e, &s.hr, s.site_a, d(1), d(4), now())
            .await
            .unwrap();
        let p = preview(&e, &s.hr, "generic-csv", &sel(&[s.site_a]), now())
            .await
            .unwrap();
        assert_eq!(
            p.problems
                .unvalidated
                .iter()
                .map(|u| (u.from, u.to))
                .collect::<Vec<_>>(),
            vec![(d(5), d(7))]
        );
        assert_eq!(batch_count(&pool).await, 0, "nothing was recorded");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn missing_payroll_numbers_are_reported_with_names(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        hours::set_payroll_number(&e, &s.hr, s.bob, None)
            .await
            .unwrap();
        let sites = [s.site_a, s.site_b];
        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.problems.unvalidated.is_empty());
        assert_eq!(
            p.problems.missing_payroll,
            vec![MissingPayrollDto {
                person_id: s.bob,
                name: "Bob Employee".to_string()
            }]
        );
        assert!(p.first_rows.is_empty() && p.row_count > 0);
        let err = file(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap_err();
        assert!(matches!(err, ExportError::Blocked(ref pr) if pr.missing_payroll.len() == 1));
        assert_eq!(batch_count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_off_has_no_scheduled_minutes_in_the_export(pool: PgPool) {
        use crate::server::days_off;

        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let sites = [s.site_a, s.site_b];
        let eva = |p: &Prepared| -> Vec<(NaiveDate, u32, u32)> {
            p.rows
                .iter()
                .filter(|r| r.person_key == "P001")
                .map(|r| (r.date, r.worked_minutes, r.contract_minutes))
                .collect()
        };
        async fn rows(e: &StaffEnv<'_>, sites: &[Uuid]) -> Prepared {
            export_rows(
                e,
                Target::Sites(sites),
                d(1),
                d(7),
                TimeBasis::Contract,
                false,
                now(),
            )
            .await
            .unwrap()
        }
        // Five contract days: the clocked Monday and Tuesday to Friday.
        let all = eva(&rows(&e, &sites).await);
        assert_eq!(all.len(), 5);
        assert_eq!(all[0], (d(2), 480, 456));

        // A day off of her school on Tuesday and Wednesday: those contract days are no rows.
        days_off::create(&e, &s.admin, Some(s.site_a), d(3), d(4), "Studiedag")
            .await
            .unwrap();
        let dates: Vec<NaiveDate> = eva(&rows(&e, &sites).await).iter().map(|r| r.0).collect();
        assert_eq!(dates, [d(2), d(5), d(6)]);

        // A day off of the organisation on the Monday she worked: her hours stay exact, the
        // scheduled minutes are 0.
        days_off::create(&e, &s.admin, None, d(2), d(2), "Feestdag")
            .await
            .unwrap();
        assert_eq!(eva(&rows(&e, &sites).await)[0], (d(2), 480, 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_difference_margin_never_changes_the_exported_minutes(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let sites = [s.site_a, s.site_b];
        let minutes = |p: &Prepared| -> Vec<(String, u32, u32)> {
            p.rows
                .iter()
                .map(|r| (r.person_key.clone(), r.worked_minutes, r.contract_minutes))
                .collect()
        };
        let exact = export_rows(
            &e,
            Target::Sites(&sites),
            d(1),
            d(7),
            TimeBasis::Registered,
            false,
            now(),
        )
        .await
        .unwrap();
        // Eva worked 480 against 456: within a margin of 60 her difference counts as 0.
        settings::update_signals(
            &pool,
            &domain::SignalSettings {
                difference_margin_minutes: 60,
                ..domain::SignalSettings::default()
            },
        )
        .await
        .unwrap();
        let margined = export_rows(
            &e,
            Target::Sites(&sites),
            d(1),
            d(7),
            TimeBasis::Registered,
            false,
            now(),
        )
        .await
        .unwrap();
        assert!(minutes(&exact).contains(&("P001".to_string(), 480, 456)));
        assert_eq!(minutes(&exact), minutes(&margined));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rows_carry_the_contract_type_code(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let ct =
            hours::create_contract_type(&e, &s.admin, "contractueel", "Contractueel", true, true)
                .await
                .unwrap();
        hours::set_person_contract_type(&e, &s.hr, s.eva, Some(ct.id))
            .await
            .unwrap();
        // Deactivated in the meantime: Eva keeps it, so her rows keep the code.
        hours::set_contract_type_active(&e, &s.admin, ct.id, false)
            .await
            .unwrap();
        let sites = [s.site_a, s.site_b];
        let p = export_rows(
            &e,
            Target::Sites(&sites),
            d(1),
            d(7),
            TimeBasis::Registered,
            false,
            now(),
        )
        .await
        .unwrap();
        assert!(p.problems.is_empty());
        let of = |key: &str| -> Vec<&str> {
            p.rows
                .iter()
                .filter(|r| r.person_key == key)
                .map(|r| r.contract_type.as_str())
                .collect()
        };
        assert_eq!(of("P001"), ["contractueel"; 5]);
        assert_eq!(of("P002"), [""]);
        // A column of a custom profile hands the code to the payroll software; the shipped
        // profiles are unchanged.
        let toml = "profile_version = 1\nname = \"Types\"\nformat = \"csv\"\n\
                     [[columns]]\nheader = \"k\"\nfield = \"person_key\"\n\
                     [[columns]]\nheader = \"t\"\nfield = \"contract_type\"\n";
        let stored = save_profile(&pool, &s.admin, None, "Types", toml)
            .await
            .unwrap();
        let out = file(&e, &s.hr, &stored.key, &sel(&sites), now())
            .await
            .unwrap();
        let text = decode(&out);
        assert!(
            text.contains("P001;contractueel\r\n") && text.contains("P002;\r\n"),
            "{text}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn export_is_deterministic_recorded_and_verifiable(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let sites = [s.site_a, s.site_b];

        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty());
        assert_eq!(p.columns[0], "person_key");
        assert!(p.first_rows.len() <= PREVIEW_ROWS);
        assert_eq!(
            usize::try_from(p.row_count).unwrap(),
            6,
            "5 contract days of Eva + Bob"
        );

        let first = file(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        let again = file(
            &e,
            &s.admin,
            "generic-csv",
            &sel(&[s.site_b, s.site_a]),
            now(),
        )
        .await
        .unwrap();
        assert_eq!(first.sha256, again.sha256);
        assert_ne!(first.batch_id, again.batch_id);
        assert_eq!(first.content_type, "text/csv; charset=utf-8");
        assert_eq!(
            first.filename,
            "export-generic-csv-2026-03-01-2026-03-07.csv"
        );
        let text = decode(&first);
        assert!(
            text.contains(
                "P001;Eva Employee;A-100;2026-03-02;08:00;16:30;30;8,00;7,60;WORK;registered"
            ),
            "{text}"
        );
        assert!(
            text.contains("P002;Bob Employee;;2026-03-03;08:00;15:00;30;6,50;0,00;WORK;registered")
        );
        assert_eq!(
            first.sha256,
            export::sha256_hex(&STANDARD.decode(&first.bytes_base64).unwrap())
        );

        // Batches record the inputs and the checksum, never the file or names.
        assert_eq!(batch_count(&pool).await, 2);
        let batch = export_batch::get(&pool, first.batch_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                batch.profile.as_str(),
                batch.time_basis.as_str(),
                batch.row_count
            ),
            ("generic-csv", "registered", 6)
        );
        assert_eq!(batch.sha256, first.sha256);
        assert_eq!(batch.created_by, Some(s.hr.person_id));
        assert_eq!(
            batch.site_ids,
            vec![s.site_a.min(s.site_b), s.site_a.max(s.site_b)]
        );
        let audit: Vec<(String, Vec<String>)> = sqlx::query_as(
            "SELECT action, changed_fields FROM audit_log WHERE action = 'export.created'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[0].1, vec!["profile:generic-csv".to_string()]);
        let dump: String =
            sqlx::query_scalar("SELECT string_agg(row_to_json(b)::text, ' ') FROM export_batch b")
                .fetch_one(&pool)
                .await
                .unwrap();
        for secret in ["Eva", "Bob", "P001", "P002"] {
            assert!(!dump.contains(secret) && !format!("{audit:?}").contains(secret));
        }

        assert!(verify(&e, &s.hr, first.batch_id, now()).await.unwrap());
        // A plain reopen is refused now the period was exported; an admin reopen with a reason
        // makes the export unreproducible.
        assert!(matches!(
            hours::reopen_period(&e, &s.hr, s.site_a, d(1), d(7)).await,
            Err(hours::HoursError::Exported { .. })
        ));
        hours::reopen_exported_period(&e, &s.admin, s.site_a, d(1), d(7), "Correctie na de export")
            .await
            .unwrap();
        assert!(!verify(&e, &s.hr, first.batch_id, now()).await.unwrap());

        let history = history(&e, &s.hr, 10).await.unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].profile_name.as_deref(), Some("Generic CSV"));
        assert!(history.iter().all(|b| !b.via_api));
        assert!(history.iter().all(|b| b.superseded.is_some()));
        assert!(
            history
                .iter()
                .any(|b| b.created_by_name.as_deref() == Some("Hanna Hr"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn time_basis_override_is_applied_and_recorded(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let sites = [s.site_a, s.site_b];
        let contract = Selection {
            basis: Some(TimeBasisDto::Contract),
            ..sel(&sites)
        };
        let out = file(&e, &s.hr, "generic-csv", &contract, now())
            .await
            .unwrap();
        let text = decode(&out);
        // Contract hours of Eva on Monday (456 min).
        assert!(
            text.lines().any(|l| l.starts_with("P001;")
                && l.contains(";2026-03-02;")
                && l.contains(";7,60;WORK")),
            "{text}"
        );
        let batch = export_batch::get(&pool, out.batch_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch.time_basis, "contract");
        assert_eq!(
            history(&e, &s.hr, 1).await.unwrap()[0].time_basis,
            TimeBasisDto::Contract
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn export_batch_is_append_only(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        file(&e, &s.hr, "generic-csv", &sel(&[s.site_a]), now())
            .await
            .unwrap();
        for sql in [
            "UPDATE export_batch SET row_count = 0",
            "DELETE FROM export_batch",
            "TRUNCATE export_batch",
        ] {
            assert!(sqlx::query(sql).execute(&pool).await.is_err(), "{sql}");
        }
        assert_eq!(batch_count(&pool).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_hr_and_admins_export(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let sites = [s.site_a];
        assert_eq!(
            preview(&e, &s.mgr_a, "generic-csv", &sel(&sites), now())
                .await
                .unwrap_err(),
            ExportError::Forbidden
        );
        assert_eq!(
            file(&e, &s.mgr_a, "generic-csv", &sel(&sites), now())
                .await
                .unwrap_err(),
            ExportError::Forbidden
        );
        assert_eq!(
            history(&e, &s.mgr_a, 5).await.unwrap_err(),
            ExportError::Forbidden
        );
        assert_eq!(
            list_profiles(&pool, &s.mgr_a).await.unwrap_err(),
            ExportError::Forbidden
        );
        assert!(
            preview(&e, &s.admin, "generic-csv", &sel(&sites), now())
                .await
                .is_ok()
        );
        assert!(
            preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
                .await
                .is_ok()
        );
        assert_eq!(
            preview(&e, &s.hr, "no-such-profile", &sel(&sites), now())
                .await
                .unwrap_err(),
            ExportError::NotFound
        );
        assert_eq!(
            preview(&e, &s.hr, "generic-csv", &sel(&[Uuid::new_v4()]), now())
                .await
                .unwrap_err(),
            ExportError::NotFound
        );
        let long = Selection {
            to: d(1) + chrono::Duration::days(400),
            ..sel(&sites)
        };
        assert_eq!(
            preview(&e, &s.hr, "generic-csv", &long, now())
                .await
                .unwrap_err(),
            ExportError::Invalid("range")
        );
        // Without a site selection: every site with employees (here: both).
        let all = preview(&e, &s.hr, "generic-csv", &sel(&[]), now())
            .await
            .unwrap();
        assert!(all.problems.is_empty() && all.row_count > 0);
    }

    #[test]
    fn profile_problems_reach_the_client_in_its_own_type() {
        use crate::api::export::ProfileProblemDto;
        let s = |v: &str| v.to_string();
        let problems = vec![
            ProfileProblem::UnsupportedVersion {
                found: 2,
                expected: 1,
            },
            ProfileProblem::EmptyName,
            ProfileProblem::NoColumns,
            ProfileProblem::BadSeparator { found: s("ab") },
            ProfileProblem::BadDecimalSeparator { found: s(";") },
            ProfileProblem::SeparatorsEqual,
            ProfileProblem::EncodingOnlyCsv,
            ProfileProblem::BomOnlyUtf8,
            ProfileProblem::BadSheetName { found: s("a/b") },
            ProfileProblem::FieldNotPerPeriod {
                column: 2,
                header: s("Dag"),
                field: s("date"),
            },
            ProfileProblem::BadDatePattern {
                field: s("date"),
                pattern: s("%Q"),
            },
            ProfileProblem::BadTimePattern {
                field: s("start"),
                pattern: s("%Q"),
            },
            ProfileProblem::BadDurationFormat {
                field: s("worked"),
                format: s("hours"),
            },
            ProfileProblem::FormatNotAllowed {
                field: s("person_key"),
                format: s("%Y"),
            },
            ProfileProblem::CodeColumnNeedsWorked,
            ProfileProblem::EmptyCodeMapping,
            ProfileProblem::Parse {
                detail: s("line 1"),
            },
            ProfileProblem::MissingCode { kind: s("sick") },
            ProfileProblem::Unencodable {
                encoding: s("windows-1252"),
            },
            ProfileProblem::Format { detail: s("x") },
        ];
        // No wildcard: a new variant fails to compile here until it is added to the list above
        // and to `ProfileProblemDto`.
        for problem in &problems {
            match problem {
                ProfileProblem::UnsupportedVersion { .. }
                | ProfileProblem::EmptyName
                | ProfileProblem::NoColumns
                | ProfileProblem::BadSeparator { .. }
                | ProfileProblem::BadDecimalSeparator { .. }
                | ProfileProblem::SeparatorsEqual
                | ProfileProblem::EncodingOnlyCsv
                | ProfileProblem::BomOnlyUtf8
                | ProfileProblem::BadSheetName { .. }
                | ProfileProblem::FieldNotPerPeriod { .. }
                | ProfileProblem::BadDatePattern { .. }
                | ProfileProblem::BadTimePattern { .. }
                | ProfileProblem::BadDurationFormat { .. }
                | ProfileProblem::FormatNotAllowed { .. }
                | ProfileProblem::CodeColumnNeedsWorked
                | ProfileProblem::EmptyCodeMapping
                | ProfileProblem::Parse { .. }
                | ProfileProblem::MissingCode { .. }
                | ProfileProblem::Unencodable { .. }
                | ProfileProblem::Format { .. } => {}
            }
        }
        let sent = serde_json::to_value(&problems).unwrap();
        let received: Vec<ProfileProblemDto> = serde_json::from_value(sent.clone()).unwrap();
        assert_eq!(received.len(), problems.len());
        assert_eq!(serde_json::to_value(&received).unwrap(), sent);
    }

    const COPY: &str = include_str!("../../../../config/export-profiles/generic-csv.toml");

    #[sqlx::test(migrations = "../../migrations")]
    async fn custom_profiles_are_validated_and_admin_only(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;

        // HR cannot create, edit or deactivate.
        assert_eq!(
            save_profile(&pool, &s.hr, None, "Mijn profiel", COPY)
                .await
                .unwrap_err(),
            ExportError::Forbidden
        );
        // Invalid TOML or values are refused with the messages, nothing is stored.
        let bad = COPY.replace("separator = \";\"", "separator = \"ab\"");
        let err = save_profile(&pool, &s.admin, None, "Mijn profiel", &bad)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            ExportError::ProfileInvalid(ref m)
                if m == &[ProfileProblem::BadSeparator { found: "ab".into() }]
        ));
        let err = save_profile(&pool, &s.admin, None, "Mijn profiel", "not toml = = =")
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            ExportError::ProfileInvalid(ref m) if matches!(m.as_slice(), [ProfileProblem::Parse { .. }])
        ));
        assert_eq!(
            save_profile(&pool, &s.admin, None, "  ", COPY)
                .await
                .unwrap_err(),
            ExportError::Invalid("name")
        );
        assert_eq!(
            save_profile(&pool, &s.admin, None, "x", "")
                .await
                .unwrap_err(),
            ExportError::Invalid("toml")
        );
        assert!(export_profile::list(&pool).await.unwrap().is_empty());

        // A copy of a shipped profile, edited: usable by HR for an export.
        let saved = save_profile(
            &pool,
            &s.admin,
            None,
            "Mijn profiel",
            &COPY
                .replace("separator = \";\"", "separator = \",\"")
                .replace("decimal_separator = \",\"", "decimal_separator = \".\""),
        )
        .await
        .unwrap();
        assert!(!saved.shipped && saved.active && saved.format == "csv");
        let listed = list_profiles(&pool, &s.hr).await.unwrap();
        assert_eq!(listed.len(), export::SHIPPED_PROFILES.len() + 1);
        assert_eq!(
            listed.iter().filter(|p| p.shipped).count(),
            export::SHIPPED_PROFILES.len()
        );
        let out = file(&e, &s.hr, &saved.key, &sel(&[s.site_a]), now())
            .await
            .unwrap();
        assert!(decode(&out).contains(
            "P001,Eva Employee,A-100,2026-03-02,08:00,16:30,30,8.00,7.60,WORK,registered"
        ));
        let id = Uuid::parse_str(&saved.key).unwrap();

        // Editing keeps the key; old batches no longer verify because the profile changed.
        let edited = save_profile(&pool, &s.admin, Some(id), "Mijn profiel v2", COPY)
            .await
            .unwrap();
        assert_eq!(
            (edited.key.as_str(), edited.name.as_str()),
            (saved.key.as_str(), "Mijn profiel v2")
        );
        assert!(!verify(&e, &s.hr, out.batch_id, now()).await.unwrap());
        assert_eq!(
            save_profile(&pool, &s.admin, Some(Uuid::new_v4()), "x", COPY)
                .await
                .unwrap_err(),
            ExportError::NotFound
        );

        // Deactivated: gone for exports and for HR's list, still listed for admins.
        assert_eq!(
            deactivate_profile(&pool, &s.hr, id).await.unwrap_err(),
            ExportError::Forbidden
        );
        deactivate_profile(&pool, &s.admin, id).await.unwrap();
        assert_eq!(
            file(&e, &s.hr, &saved.key, &sel(&[s.site_a]), now())
                .await
                .unwrap_err(),
            ExportError::NotFound
        );
        assert_eq!(
            list_profiles(&pool, &s.hr).await.unwrap().len(),
            export::SHIPPED_PROFILES.len()
        );
        let admin_list = list_profiles(&pool, &s.admin).await.unwrap();
        assert!(admin_list.iter().any(|p| p.key == saved.key && !p.active));
        assert_eq!(
            deactivate_profile(&pool, &s.admin, Uuid::new_v4())
                .await
                .unwrap_err(),
            ExportError::NotFound
        );
        let actions: Vec<String> = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE action LIKE 'export_profile.%' ORDER BY at, id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            actions,
            [
                "export_profile.created",
                "export_profile.updated",
                "export_profile.deactivated"
            ]
        );
    }

    #[test]
    fn export_size_and_concurrency_are_limited() {
        assert!(check_rows(MAX_EXPORT_ROWS).is_ok());
        assert_eq!(check_rows(MAX_EXPORT_ROWS + 1), Err(ExportError::TooLarge));
        // 1 000 people for a full year is looked at; 1 100 are too many.
        assert!(check_scan(1_000, 366).is_ok());
        assert_eq!(check_scan(1_100, 366), Err(ExportError::TooLarge));
        assert!(check_scan(0, 366).is_ok());

        let slots = ExportSlots::new(2);
        let first = slots.try_acquire().unwrap();
        let _second = slots.try_acquire().unwrap();
        assert_eq!(slots.try_acquire().unwrap_err(), ExportError::Busy);
        drop(first);
        assert!(slots.try_acquire().is_ok());
        assert_eq!(MAX_CONCURRENT_EXPORTS, 2);
    }

    #[test]
    fn busy_and_too_large_are_429_and_413() {
        let code = |e: ExportError| match ServerFnError::from(e) {
            ServerFnError::ServerError { code, .. } => code,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(code(ExportError::Busy), 429);
        assert_eq!(code(ExportError::TooLarge), 413);
    }

    #[test]
    fn day_ranges_merge_consecutive_days() {
        let days: BTreeSet<NaiveDate> = [d(2), d(3), d(5), d(9), d(10), d(11)].into();
        assert_eq!(
            day_ranges(&days),
            vec![(d(2), d(3)), (d(5), d(5)), (d(9), d(11))]
        );
        assert!(day_ranges(&BTreeSet::new()).is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn days_from_today_are_left_out_and_never_a_problem(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Eva also works today (10 March), Bob has no hours today.
        clock(&pool, &k, s.eva, s.site_a, EventKind::Start, at(10, 7, 0)).await;
        for site in [s.site_a, s.site_b] {
            hours::validate_period(&e, &s.hr, site, d(1), d(9), now())
                .await
                .unwrap();
        }
        let sites = [s.site_a, s.site_b];
        let week = Selection {
            from: d(1),
            to: d(14),
            site_ids: &sites,
            steering_group_ids: &[],
            basis: None,
        };
        let p = preview(&e, &s.hr, "generic-csv", &week, now())
            .await
            .unwrap();
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        assert_eq!(p.excluded_from, Some(d(10)));
        // Eva: 2, 3, 4, 5, 6 and 9 March (contract days and the clocked day); Bob: 3 March.
        assert_eq!(p.row_count, 7);
        assert!(p.first_rows.iter().all(|r| r[3].as_str() < "2026-03-10"));

        let out = file(&e, &s.hr, "generic-csv", &week, now()).await.unwrap();
        assert!(!decode(&out).contains("2026-03-10"));
        let batch = export_batch::get(&pool, out.batch_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((batch.period_from, batch.period_to), (d(1), d(9)));
        // Later, with more days in the past, the recorded export still reproduces.
        assert!(
            verify(&e, &s.hr, out.batch_id, at(20, 12, 0))
                .await
                .unwrap()
        );

        // A period wholly in the past has nothing excluded.
        let past = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert_eq!(past.excluded_from, None);

        // Today alone: nothing to export, no problems, no file.
        let today = Selection {
            from: d(10),
            to: d(10),
            ..week
        };
        let p = preview(&e, &s.hr, "generic-csv", &today, now())
            .await
            .unwrap();
        assert_eq!((p.row_count, p.excluded_from), (0, Some(d(10))));
        assert!(p.problems.is_empty() && p.first_rows.is_empty());
        assert_eq!(
            file(&e, &s.hr, "generic-csv", &today, now())
                .await
                .unwrap_err(),
            ExportError::Invalid("future")
        );
        let future = Selection {
            from: d(12),
            to: d(14),
            ..week
        };
        let p = preview(&e, &s.hr, "generic-csv", &future, now())
            .await
            .unwrap();
        assert_eq!((p.row_count, p.excluded_from), (0, Some(d(12))));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_is_exported_under_the_site_where_it_was_worked(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Eva (employee of A, cost centre A-100) works Thursday 5 March at school B.
        clock(&pool, &k, s.eva, s.site_b, EventKind::Start, at(5, 7, 0)).await;
        clock(&pool, &k, s.eva, s.site_b, EventKind::Stop, at(5, 15, 30)).await;
        hours::set_site_cost_centre(&e, &s.admin, s.site_b, Some("B-200"))
            .await
            .unwrap();
        hours::validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();

        // Only A is selected, but the day at B needs B's validation.
        let a_only = [s.site_a];
        let p = preview(&e, &s.hr, "generic-csv", &sel(&a_only), now())
            .await
            .unwrap();
        let listed: Vec<_> = p
            .problems
            .unvalidated
            .iter()
            .map(|u| (u.site_id, u.from, u.to))
            .collect();
        assert_eq!(listed, vec![(s.site_b, d(5), d(5))]);
        assert_eq!(
            file(&e, &s.hr, "generic-csv", &sel(&a_only), now())
                .await
                .unwrap_err(),
            ExportError::Blocked(p.problems.clone())
        );

        hours::validate_period(&e, &s.hr, s.site_b, d(1), d(7), now())
            .await
            .unwrap();
        let out = file(&e, &s.hr, "generic-csv", &sel(&a_only), now())
            .await
            .unwrap();
        let text = decode(&out);
        assert!(
            text.contains("P001;Eva Employee;A-100;2026-03-02;"),
            "{text}"
        );
        assert!(
            text.contains("P001;Eva Employee;B-200;2026-03-05;08:00;16:30;"),
            "{text}"
        );
        // Selecting both gives the same attribution.
        let both = [s.site_a, s.site_b];
        let again = file(&e, &s.hr, "generic-csv", &sel(&both), now())
            .await
            .unwrap();
        assert!(decode(&again).contains("P001;Eva Employee;B-200;2026-03-05;"));
        assert!(!decode(&again).contains("P001;Eva Employee;A-100;2026-03-05;"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unencodable_values_block_with_the_persons_named(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let legacy = save_profile(
            &pool,
            &s.admin,
            None,
            "Oud formaat",
            &COPY.replace("encoding = \"utf-8\"", "encoding = \"windows-1252\""),
        )
        .await
        .unwrap();
        let sites = [s.site_a, s.site_b];
        // Accents are fine in windows-1252.
        assert!(
            file(&e, &s.hr, &legacy.key, &sel(&sites), now())
                .await
                .is_ok()
        );

        let zed = mk_person(&pool, &k, "日本 Zed", Role::Employee, Some(s.site_a)).await;
        hours::set_payroll_number(&e, &s.hr, zed, Some("P003"))
            .await
            .unwrap();
        clock(&pool, &k, zed, s.site_a, EventKind::Start, at(4, 7, 0)).await;
        clock(&pool, &k, zed, s.site_a, EventKind::Stop, at(4, 15, 0)).await;
        let before = batch_count(&pool).await;

        let p = preview(&e, &s.hr, &legacy.key, &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.first_rows.is_empty());
        assert_eq!(
            p.problems.unencodable,
            vec![UnencodablePersonDto {
                person_id: zed,
                name: "日本 Zed".to_string()
            }]
        );
        assert!(p.problems.unvalidated.is_empty() && p.problems.missing_payroll.is_empty());
        let err = file(&e, &s.hr, &legacy.key, &sel(&sites), now())
            .await
            .unwrap_err();
        assert!(matches!(err, ExportError::Blocked(ref pr) if pr.unencodable.len() == 1));
        assert_eq!(batch_count(&pool).await, before, "nothing was recorded");

        // The UTF-8 profile takes the same data.
        assert!(
            file(&e, &s.hr, "generic-csv", &sel(&sites), now())
                .await
                .is_ok()
        );
    }
    #[sqlx::test(migrations = "../../migrations")]
    async fn an_export_waits_for_the_lock_of_any_site(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let a_only = [s.site_a];
        // Another request holds the lock of site B, which the export does not even select: the
        // export still waits, because a site outside the selection may turn out to be needed.
        let mut other = pool.begin().await.unwrap();
        validation::lock_site(&mut other, s.site_b).await.unwrap();
        let selection = sel(&a_only);
        let exporting = file(&e, &s.hr, "generic-csv", &selection, now());
        let releasing = async {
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
                    assert_eq!(
                        batch_count(&pool).await,
                        0,
                        "no batch while the lock is held"
                    );
                    other.commit().await.unwrap();
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("the export never waited for the site lock");
        };
        let (out, ()) = tokio::join!(exporting, releasing);
        out.unwrap();
        assert_eq!(batch_count(&pool).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_site_outside_the_selection_is_locked_by_the_export_too(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        // Eva (employee of A) works Thursday 5 March at school B, which the export of A does not
        // select; the day needs B's validation.
        clock(&pool, &k, s.eva, s.site_b, EventKind::Start, at(5, 7, 0)).await;
        clock(&pool, &k, s.eva, s.site_b, EventKind::Stop, at(5, 15, 30)).await;
        hours::set_site_cost_centre(&e, &s.admin, s.site_b, Some("B-200"))
            .await
            .unwrap();
        validate_both(&pool, &k, &s).await;
        let a_only = [s.site_a];
        let out = file(&e, &s.hr, "generic-csv", &sel(&a_only), now())
            .await
            .unwrap();
        let batch = export_batch::get(&pool, out.batch_id)
            .await
            .unwrap()
            .unwrap();
        let mut both = vec![s.site_a, s.site_b];
        both.sort();
        assert_eq!(batch.site_ids, a_only);
        assert_eq!(batch.validated_site_ids, Some(both));

        // HR cannot reopen the outside school for that day; an admin can and supersedes the batch.
        let r = hours::reopen_period(&e, &s.hr, s.site_b, d(5), d(5)).await;
        assert!(matches!(r, Err(HoursError::Exported { .. })));
        hours::reopen_exported_period(&e, &s.admin, s.site_b, d(5), d(5), "reden van de test")
            .await
            .unwrap();
        let marks = export_batch::supersessions(&pool, &k.0, &[batch.id])
            .await
            .unwrap();
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].reason.as_deref(), Some("reden van de test"));
    }

    // --- steering groups ---

    fn sel_groups(groups: &[Uuid]) -> Selection<'_> {
        Selection {
            from: d(1),
            to: d(7),
            site_ids: &[],
            steering_group_ids: groups,
            basis: None,
        }
    }

    async fn link(pool: &PgPool, who: Uuid, site: Option<Uuid>, group: Uuid, from: u32) {
        let mut conn = pool.acquire().await.unwrap();
        steering_group::set_link(&mut conn, who, site, Some(group), d(from), None)
            .await
            .unwrap();
    }

    /// Groups 1111 and 2222; Eva belongs to the first, Bob to the second, from the start.
    async fn two_groups(pool: &PgPool, s: &Seed) -> (Uuid, Uuid) {
        let one = steering_group::create(pool, "1111", "Sturing Een")
            .await
            .unwrap()
            .id;
        let two = steering_group::create(pool, "2222", "Sturing Twee")
            .await
            .unwrap()
            .id;
        link(pool, s.eva, None, one, 1).await;
        link(pool, s.bob, None, two, 1).await;
        (one, two)
    }

    const PLAIN: &str = "profile_version = 1\nname = \"Zonder groep\"\nformat = \"csv\"\n\
                         [[columns]]\nheader = \"k\"\nfield = \"person_key\"\n";

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_group_export_holds_only_the_days_of_the_group(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, _) = two_groups(&pool, &s).await;
        validate_both(&pool, &k, &s).await;

        let groups = [one];
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty());
        assert_eq!(p.row_count, 5, "Eva's five contract days, nobody else");
        let out = file(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        let text = decode(&out);
        assert!(
            text.contains("P001;Eva Employee;A-100;2026-03-02"),
            "{text}"
        );
        assert!(!text.contains("P002"), "{text}");
        assert!(
            text.lines()
                .skip(1)
                .all(|line| line.ends_with(";1111;Sturing Een")),
            "{text}"
        );

        // The batch names the groups, not the sites; it relied on the validation of A.
        let batch = export_batch::get(&pool, out.batch_id)
            .await
            .unwrap()
            .unwrap();
        assert!(batch.site_ids.is_empty());
        assert_eq!(batch.steering_group_ids, Some(vec![one]));
        assert_eq!(batch.validated_site_ids, Some(vec![s.site_a]));
        let shown = history(&e, &s.hr, 10).await.unwrap();
        assert_eq!(shown[0].steering_group_ids, vec![one]);
        assert_eq!(shown[0].steering_group_codes, vec!["1111".to_string()]);

        // Per site the same profile has the column too: Bob is in the other group.
        let sites = [s.site_a, s.site_b];
        let all = decode(
            &file(&e, &s.hr, "generic-csv", &sel(&sites), now())
                .await
                .unwrap(),
        );
        assert!(all.contains("Bob Employee;;2026-03-03"), "{all}");
        assert!(all.contains("registered;;;2222;Sturing Twee"), "{all}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_day_validated_at_the_home_site_but_not_the_work_site_blocks_and_names_the_work_site(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, two) = two_groups(&pool, &s).await;
        // Eva also works at B, whose people are in group 2222 (she herself is in 1111 at A).
        link(&pool, s.eva, Some(s.site_b), two, 1).await;
        clock(&pool, &k, s.eva, s.site_b, EventKind::Start, at(3, 7, 0)).await;
        clock(&pool, &k, s.eva, s.site_b, EventKind::Stop, at(3, 11, 0)).await;
        hours::validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();

        // Group 2222: Eva's Tuesday at B and Bob's Tuesday at B; B is not validated.
        let groups = [two];
        let err = file(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap_err();
        let ExportError::Blocked(problems) = err else {
            panic!("expected Blocked");
        };
        assert_eq!(problems.unvalidated.len(), 1);
        assert_eq!(problems.unvalidated[0].site_id, s.site_b);
        assert_eq!(problems.unvalidated[0].site_name, "School B");
        assert_eq!(
            (problems.unvalidated[0].from, problems.unvalidated[0].to),
            (d(3), d(3))
        );
        // Group 1111 needs A only, which is validated.
        let first = [one];
        file(&e, &s.hr, "generic-csv", &sel_groups(&first), now())
            .await
            .unwrap();
        // Once B is validated for the day, group 2222 is exported, with both people on Tuesday.
        hours::validate_period(&e, &s.hr, s.site_b, d(1), d(7), now())
            .await
            .unwrap();
        let out = file(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        let text = decode(&out);
        assert!(
            text.contains("P001;Eva Employee;;2026-03-03;08:00;12:00"),
            "{text}"
        );
        assert!(
            text.contains("P002;Bob Employee;;2026-03-03;08:00;15:00"),
            "{text}"
        );
        let batch = export_batch::get(&pool, out.batch_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch.validated_site_ids, Some(vec![s.site_b]));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn days_without_a_group_block_a_group_export_and_a_profile_with_a_group_column(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, _) = two_groups(&pool, &s).await;
        // Eva's group only starts on Thursday: Monday to Wednesday have none.
        link(&pool, s.eva, None, one, 5).await;
        sqlx::query("DELETE FROM person_steering_group WHERE person_id = $1 AND valid_from = $2")
            .bind(s.eva)
            .bind(d(1))
            .execute(&pool)
            .await
            .unwrap();
        validate_both(&pool, &k, &s).await;

        let groups = [one];
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert_eq!(
            p.problems.missing_steering_group,
            vec![MissingSteeringGroupDto {
                person_id: s.eva,
                name: "Eva Employee".to_string()
            }]
        );
        assert!(p.first_rows.is_empty());
        let err = file(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap_err();
        assert!(
            matches!(err, ExportError::Blocked(ref pr) if pr.missing_steering_group.len() == 1)
        );
        assert_eq!(batch_count(&pool).await, 0);

        // Per site, a profile with a group column is blocked in the same way (Eva only: Bob is
        // linked); a profile without one only counts the days.
        let sites = [s.site_a, s.site_b];
        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert_eq!(p.problems.missing_steering_group.len(), 1);
        let plain = save_profile(&pool, &s.admin, None, "Zonder groep", PLAIN)
            .await
            .unwrap();
        let p = preview(&e, &s.hr, &plain.key, &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty());
        assert_eq!(p.unassigned_count, 3, "Eva's Monday to Wednesday");
        file(&e, &s.hr, &plain.key, &sel(&sites), now())
            .await
            .unwrap();

        // A link back-dated to the start of the period clears it.
        link(&pool, s.eva, None, one, 1).await;
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty());
        assert_eq!(p.unassigned_count, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn without_steering_groups_nothing_is_missing(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let sites = [s.site_a, s.site_b];
        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty());
        assert_eq!(p.unassigned_count, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn per_period_has_a_line_per_person_and_steering_group(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, two) = two_groups(&pool, &s).await;
        // Bob joins group 1111 too; Eva's school A belongs to 2222 from Wednesday, when she
        // works there (a day without registrations falls under her default).
        link(&pool, s.bob, None, one, 1).await;
        link(&pool, s.eva, Some(s.site_a), two, 4).await;
        clock(&pool, &k, s.eva, s.site_a, EventKind::Start, at(4, 7, 0)).await;
        clock(&pool, &k, s.eva, s.site_a, EventKind::Stop, at(4, 15, 30)).await;
        validate_both(&pool, &k, &s).await;
        let toml = "profile_version = 1\nname = \"Per groep\"\nformat = \"csv\"\n\
                    granularity = \"per_period\"\n\
                    [[columns]]\nheader = \"k\"\nfield = \"person_key\"\n\
                    [[columns]]\nheader = \"g\"\nfield = \"steering_group_code\"\n\
                    [[columns]]\nheader = \"m\"\nfield = \"worked\"\nformat = \"minutes\"\n";
        let profile = save_profile(&pool, &s.admin, None, "Per groep", toml)
            .await
            .unwrap();
        let sites = [s.site_a, s.site_b];
        let out = file(&e, &s.hr, &profile.key, &sel(&sites), now())
            .await
            .unwrap();
        assert_eq!(
            decode(&out),
            "k;g;m\r\nP001;1111;480\r\nP001;2222;480\r\nP002;1111;390\r\n"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn reopening_the_work_site_supersedes_a_group_batch_and_verify_follows_the_data(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, two) = two_groups(&pool, &s).await;
        validate_both(&pool, &k, &s).await;
        let groups = [one];
        let out = file(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert!(verify(&e, &s.hr, out.batch_id, now()).await.unwrap());

        // Eva's work site is A: HR cannot reopen it, an admin can, and the batch is superseded.
        let r = hours::reopen_period(&e, &s.hr, s.site_a, d(1), d(7)).await;
        assert!(matches!(r, Err(HoursError::Exported { .. })));
        // Another site does not concern it.
        hours::reopen_period(&e, &s.hr, s.site_b, d(1), d(7))
            .await
            .unwrap();
        hours::reopen_exported_period(&e, &s.admin, s.site_a, d(1), d(7), "reden van de test")
            .await
            .unwrap();
        let marks = export_batch::supersessions(&pool, &k.0, &[out.batch_id])
            .await
            .unwrap();
        assert_eq!(marks.len(), 1);
        assert!(!verify(&e, &s.hr, out.batch_id, now()).await.unwrap());

        // Validated again, it reproduces; moved to another group, it no longer does.
        hours::validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        assert!(verify(&e, &s.hr, out.batch_id, now()).await.unwrap());
        link(&pool, s.eva, None, two, 1).await;
        assert!(!verify(&e, &s.hr, out.batch_id, now()).await.unwrap());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn sites_and_groups_cannot_be_combined_and_a_group_must_exist(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, _) = two_groups(&pool, &s).await;
        let sites = [s.site_a];
        let groups = [one];
        let both = Selection {
            site_ids: &sites,
            ..sel_groups(&groups)
        };
        assert_eq!(
            preview(&e, &s.hr, "generic-csv", &both, now())
                .await
                .unwrap_err(),
            ExportError::Invalid("steering_groups")
        );
        let unknown = [Uuid::new_v4()];
        assert_eq!(
            preview(&e, &s.hr, "generic-csv", &sel_groups(&unknown), now())
                .await
                .unwrap_err(),
            ExportError::NotFound
        );
        assert_eq!(
            preview(&e, &s.mgr_a, "generic-csv", &sel_groups(&groups), now())
                .await
                .unwrap_err(),
            ExportError::Forbidden
        );
        assert_eq!(batch_count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn groups_matter_only_from_the_first_link_and_a_group_alone_blocks_nothing(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        validate_both(&pool, &k, &s).await;
        let sites = [s.site_a, s.site_b];
        // A group nobody is linked to yet: the old history is exported as before.
        let one = steering_group::create(&pool, "1111", "Sturing Een")
            .await
            .unwrap()
            .id;
        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty());
        assert_eq!(p.unassigned_count, 0);
        // The first link starts after the period: its days are outside the system.
        link(&pool, s.eva, None, one, 20).await;
        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        assert_eq!(p.unassigned_count, 0);
        file(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        let groups = [one];
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty());
        assert_eq!(p.row_count, 0);
        // From the day of the first link on, nobody without a link may be left out.
        link(&pool, s.eva, None, one, 3).await;
        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert_eq!(
            p.problems
                .missing_steering_group
                .iter()
                .map(|m| m.person_id)
                .collect::<Vec<_>>(),
            vec![s.bob],
            "Bob's Tuesday is the first day that misses a group; Eva's days before the third do not count"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_person_put_in_no_group_on_purpose_blocks_nothing_and_is_in_no_group_export(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (_, two) = two_groups(&pool, &s).await;
        // Eva: explicitly none, from the start.
        let mut conn = pool.acquire().await.unwrap();
        steering_group::set_link(&mut conn, s.eva, None, None, d(1), None)
            .await
            .unwrap();
        drop(conn);
        validate_both(&pool, &k, &s).await;
        let sites = [s.site_a, s.site_b];
        let p = preview(&e, &s.hr, "generic-csv", &sel(&sites), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        assert_eq!(
            p.unassigned_count, 5,
            "Eva's five days are counted, not blocked"
        );
        let groups = [two];
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        assert_eq!(p.row_count, 1, "Bob's day only");
        assert_eq!(
            p.unassigned_count, 5,
            "the note counts them in group mode too"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn somebody_with_a_day_but_without_a_link_blocks_a_group_export(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let one = steering_group::create(&pool, "1111", "Sturing Een")
            .await
            .unwrap()
            .id;
        // Only Eva is linked; Bob's Tuesday might have been part of the group.
        link(&pool, s.eva, None, one, 1).await;
        validate_both(&pool, &k, &s).await;
        let groups = [one];
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert_eq!(
            p.problems.missing_steering_group,
            vec![MissingSteeringGroupDto {
                person_id: s.bob,
                name: "Bob Employee".to_string()
            }]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_export_per_group_without_rows_is_refused_and_not_recorded(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        two_groups(&pool, &s).await;
        let three = steering_group::create(&pool, "3333", "Sturing Drie")
            .await
            .unwrap()
            .id;
        validate_both(&pool, &k, &s).await;
        let groups = [three];
        // The preview just shows nothing; the file is refused.
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty());
        assert_eq!(p.row_count, 0);
        assert_eq!(
            file(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
                .await
                .unwrap_err(),
            ExportError::Empty
        );
        assert_eq!(batch_count(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_contract_day_of_somebody_without_a_school_is_not_part_of_a_group_export(
        pool: PgPool,
    ) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, _) = two_groups(&pool, &s).await;
        // Nina has a contract and a group, but no school: her days can be validated nowhere.
        let nina = person::create_person(&pool, &k.0, &k.1, "Nina Nergens", None)
            .await
            .unwrap()
            .id;
        backdate_person(&pool, nina).await;
        let mut conn = pool.acquire().await.unwrap();
        store::repo::contract::set_schedule(&mut conn, nina, &[456; 7])
            .await
            .unwrap();
        steering_group::set_link(&mut conn, nina, None, Some(one), d(1), None)
            .await
            .unwrap();
        drop(conn);
        validate_both(&pool, &k, &s).await;
        let groups = [one];
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        assert_eq!(p.row_count, 5, "Eva's five days");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn every_school_worked_at_on_an_exported_day_must_be_validated(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let e = env(&pool, &k);
        let (one, _) = two_groups(&pool, &s).await;
        // Monday: Eva starts at A (the day's site) and works an evening shift at B.
        clock(&pool, &k, s.eva, s.site_b, EventKind::Start, at(2, 17, 0)).await;
        clock(&pool, &k, s.eva, s.site_b, EventKind::Stop, at(2, 18, 0)).await;
        hours::validate_period(&e, &s.hr, s.site_a, d(1), d(7), now())
            .await
            .unwrap();
        let groups = [one];
        let p = preview(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        assert_eq!(p.problems.unvalidated.len(), 1);
        assert_eq!(p.problems.unvalidated[0].site_id, s.site_b);
        assert_eq!(
            (p.problems.unvalidated[0].from, p.problems.unvalidated[0].to),
            (d(2), d(2))
        );
        hours::validate_period(&e, &s.hr, s.site_b, d(1), d(7), now())
            .await
            .unwrap();
        let out = file(&e, &s.hr, "generic-csv", &sel_groups(&groups), now())
            .await
            .unwrap();
        let batch = export_batch::get(&pool, out.batch_id)
            .await
            .unwrap()
            .unwrap();
        let mut both = vec![s.site_a, s.site_b];
        both.sort();
        assert_eq!(batch.validated_site_ids, Some(both));
    }
}
