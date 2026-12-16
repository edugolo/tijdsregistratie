//! Server functions for hours: the per-day overview, day detail, corrections, period validation
//! and contract data. Managers reach the employees of their own sites; HR and admins all sites.
//! Timestamps are unix milliseconds, dates are local dates in the organisation time zone. The
//! logic lives in `crate::server::hours`.

use chrono::NaiveDate;
use dioxus::prelude::*;
use domain::{Compass8, EventKind, StopDeviation, ZoneStatus};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What is odd about a day. All flags refer to the effective events.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct DayFlagsDto {
    /// A recorded start or stop outside the zone (or too uncertain to tell).
    pub out_of_zone: bool,
    /// A recorded start or stop without a location.
    pub no_location: bool,
    /// A start without a stop: on a day that is over, or today once the configured time has
    /// passed since the start (a signal).
    pub missing_stop: bool,
    /// No start on a day with contract time while the local time is past the configured time (a
    /// signal).
    pub missing_start: bool,
    /// An event was replaced, added or voided by a correction.
    pub corrected: bool,
    /// The day lies in a validated period of one of the person's sites.
    pub validated: bool,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DayHoursDto {
    pub date: NaiveDate,
    /// First effective start.
    pub start: Option<i64>,
    /// Last effective stop.
    pub stop: Option<i64>,
    pub break_minutes: u32,
    /// Net worked minutes (after the break).
    pub worked_minutes: u32,
    /// Contract minutes of this weekday (0 without a contract).
    pub contract_minutes: u32,
    /// The label of the day off when this day is one for the person: the contract then counts
    /// as 0 (see `contract_minutes`).
    pub day_off: Option<String>,
    /// `worked_minutes - contract_minutes`.
    pub deviation_minutes: i32,
    pub flags: DayFlagsDto,
    /// Code and name of the steering group the day's hours belong to for payroll; `None` without
    /// one. A day belongs to the group of the site where it started, whoever asks.
    #[serde(default)]
    pub steering_group_code: Option<String>,
    #[serde(default)]
    pub steering_group_name: Option<String>,
    /// The site where the day started was recorded; `None` when nothing was recorded.
    #[serde(default)]
    pub site_name: Option<String>,
    /// That site is not one of the person's employee sites ("Andere vestiging").
    #[serde(default)]
    pub other_site: bool,
    /// The person's default site: their first employee site.
    #[serde(default)]
    pub default_site_name: Option<String>,
}

/// One person's days (only days with events or corrections, plus past days with contract
/// minutes), oldest first, with totals over those days.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct PersonHoursDto {
    pub person_id: Uuid,
    pub name: String,
    pub has_contract: bool,
    pub days: Vec<DayHoursDto>,
    pub worked_minutes: u32,
    pub contract_minutes: u32,
    pub deviation_minutes: i32,
}

/// People with at least one day, sorted by name.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct HoursDto {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub people: Vec<PersonHoursDto>,
    /// Only in the overview of a steering group: the names of the sites that decide a day that is
    /// not validated yet. Validation is per site, so those sites still have to validate.
    #[serde(default)]
    pub waiting_sites: Vec<String>,
}

/// Where a flagged registration happened, relative to a site. Never holds coordinates: only the
/// rounded distance and the compass direction.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct LocationHintDto {
    pub site_name: String,
    /// Rounded distance to the site centre in metres.
    pub metres: u32,
    /// `None` when the registration was at the centre of the site.
    pub direction: Option<Compass8>,
    pub accuracy_m: u32,
    pub radius_m: u32,
}

/// A recorded clock event.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct RawEventDto {
    pub id: Uuid,
    pub kind: EventKind,
    /// Server time.
    pub at: i64,
    pub site_id: Option<Uuid>,
    /// The name of `site_id`.
    pub site_name: Option<String>,
    /// The site is not one of the person's employee sites.
    pub other_site: bool,
    pub zone_status: ZoneStatus,
    /// The employee's own explanation of a start or stop outside the zone.
    pub note: Option<String>,
    /// For a flagged registration (outside the zone or poor accuracy) whose coordinates still
    /// exist: where it happened.
    pub location: Option<LocationHintDto>,
    /// A flagged registration whose coordinates were already purged.
    pub location_purged: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum CorrectionKindDto {
    /// Replaces the time of an event (`target_id` is the event or an earlier addition).
    Replace,
    /// Adds a missing event (no target).
    Add,
    /// Voids an event (`target_id` is the event or an earlier addition).
    Void,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct CorrectionDto {
    pub id: Uuid,
    pub change: CorrectionKindDto,
    pub target_id: Option<Uuid>,
    pub event_kind: EventKind,
    /// The corrected time (for a void: the time of the voided event).
    pub at: i64,
    /// For a replacement: the time its target had just before (as recorded, set by an earlier
    /// correction or added with). `None` for an addition or a void.
    pub previous_at: Option<i64>,
    pub reason: String,
    pub created_by: Uuid,
    pub created_by_name: String,
    pub created_at: i64,
}

/// An event after corrections. `key` is what `correct` takes as `event_id`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct EffectiveEventDto {
    pub key: Uuid,
    pub kind: EventKind,
    pub at: i64,
    pub corrected: bool,
    /// The recorded time, when a correction moved a recorded event to another time. `None` for
    /// additions and for events that kept their recorded time.
    pub original_at: Option<i64>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DayDetailDto {
    pub person_id: Uuid,
    pub name: String,
    pub date: NaiveDate,
    pub validated: bool,
    pub events: Vec<RawEventDto>,
    /// Days after which coordinates are erased (organisation setting), for the purged message.
    pub location_retention_days: u32,
    pub corrections: Vec<CorrectionDto>,
    pub effective: Vec<EffectiveEventDto>,
    /// The day ended with a stop outside the margin around the contract (early or late). The
    /// employee's reason, if any, is the note of the last recorded stop in `events`.
    pub stop_deviation: Option<StopDeviation>,
}

/// A change to one day. `event_id` is a key from `DayDetailDto::effective`.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum CorrectionChangeDto {
    Replace { event_id: Uuid, new_time: i64 },
    Add { kind: EventKind, time: i64 },
    Void { event_id: Uuid },
}

/// Per person per day in `[from, to]` (at most 62 days). `site_id` limits to one site, `person_id`
/// to one person; both are checked against the caller's scope.
#[post("/api/hours/overview")]
pub async fn hours(
    from: NaiveDate,
    to: NaiveDate,
    site_id: Option<Uuid>,
    person_id: Option<Uuid>,
) -> Result<HoursDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::hours(
        &env,
        &scope,
        from,
        to,
        site_id,
        person_id,
        chrono::Utc::now(),
    )
    .await?)
}

/// Like `hours` for the sites of a group, limited to the caller's scope.
#[post("/api/hours/overview/group")]
pub async fn hours_group(
    from: NaiveDate,
    to: NaiveDate,
    group_id: Uuid,
) -> Result<HoursDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::hours_group(&env, &scope, from, to, group_id, chrono::Utc::now()).await?)
}

/// The days of one steering group, of everyone linked to it. Admin and HR for any group, a
/// manager for the groups they are responsible for.
#[post("/api/hours/overview/steering-group")]
pub async fn hours_steering_group(
    from: NaiveDate,
    to: NaiveDate,
    group_id: Uuid,
) -> Result<HoursDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::hours_steering_group(&env, &scope, from, to, group_id, chrono::Utc::now()).await?)
}

#[post("/api/hours/day")]
pub async fn day_detail(person_id: Uuid, date: NaiveDate) -> Result<DayDetailDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::day_detail(&env, &scope, person_id, date, chrono::Utc::now()).await?)
}

/// Refused (409 `period validated`) when the day lies in a validated period; reopen it first.
/// A replacement in the minute its target already has is refused too (400 `same-time`).
/// `reason` is 3 to 500 characters. Returns the day as it is afterwards.
#[post("/api/hours/correct")]
pub async fn correct(
    person_id: Uuid,
    date: NaiveDate,
    change: CorrectionChangeDto,
    reason: String,
) -> Result<DayDetailDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::correct(
        &env,
        &scope,
        person_id,
        date,
        change,
        &reason,
        chrono::Utc::now(),
    )
    .await?)
}

/// Locks `[from, to]` (inclusive, up to today) of a site against corrections. Managers of the
/// site, HR and admins; 409 when an active validation of the site overlaps.
#[post("/api/hours/validate")]
pub async fn validate_period(
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::validate_period(&env, &scope, site_id, from, to, chrono::Utc::now()).await?)
}

/// An export that covers a period someone wants to reopen.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ExportedBatchDto {
    pub period_from: NaiveDate,
    pub period_to: NaiveDate,
    /// When the export was made, unix milliseconds.
    pub created_at_ms: i64,
}

/// HR and admins only. Reopens every active validation of the site that overlaps `[from, to]`
/// (as a whole). Returns how many were reopened; 404 when there were none. 409 `period exported`
/// when an export covers part of the period (not superseded): the details are the
/// [`ExportedBatchDto`]s, and only [`reopen_exported_period`] reopens it.
#[post("/api/hours/reopen")]
pub async fn reopen_period(
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<u32, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::reopen_period(&env, &scope, site_id, from, to).await?)
}

/// Admins only, exceptional: like [`reopen_period`] for a period that was exported, with a
/// required `reason` (3 to 500 characters). The exports that overlap are marked superseded and
/// the reason is stored encrypted. 403 for anyone else, 400 for a missing or invalid reason.
#[post("/api/hours/reopen-exported")]
pub async fn reopen_exported_period(
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
    reason: String,
) -> Result<u32, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::reopen_exported_period(&env, &scope, site_id, from, to, &reason).await?)
}

/// HR and admins, on people they may manage (not admins, HR members or themselves). Contract
/// minutes Monday first, each at most 1440, and the personal break per weekday (at most 600
/// minutes; `None` follows the break of the school).
#[post("/api/hours/contract")]
pub async fn set_contract(
    person_id: Uuid,
    minutes_per_weekday: [u32; 7],
    break_per_weekday: [Option<u32>; 7],
) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::set_contract(
        &env,
        &scope,
        person_id,
        minutes_per_weekday,
        break_per_weekday,
    )
    .await?)
}

/// HR and admins, on people they may manage (not admins, HR members or themselves). 1 to 20
/// characters, unique (409 when taken); `None` clears it.
#[post("/api/hours/payroll-number")]
pub async fn set_payroll_number(
    person_id: Uuid,
    payroll_number: Option<String>,
) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::set_payroll_number(&env, &scope, person_id, payroll_number.as_deref()).await?)
}

/// Admins only. 1 to 50 characters; `None` clears it.
#[post("/api/hours/cost-centre")]
pub async fn set_site_cost_centre(
    site_id: Uuid,
    cost_centre: Option<String>,
) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::set_site_cost_centre(&env, &scope, site_id, cost_centre.as_deref()).await?)
}

/// Contract and payroll number of one person (HR and admins).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct ContractDto {
    /// Monday first; all zero without a contract.
    pub minutes_per_weekday: [u32; 7],
    /// Personal break per weekday, Monday first; `None` follows the break of the school.
    pub break_per_weekday: [Option<u32>; 7],
    pub payroll_number: Option<String>,
    /// The person's contract type, also when that type is deactivated in the meantime.
    pub contract_type_id: Option<Uuid>,
}

/// A contract type (lastenboek 6.7): organisation configuration, not personal data.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ContractTypeDto {
    pub id: Uuid,
    /// Short plain code, unique without regard to case; the export and the API hand it out.
    pub code: String,
    pub label: String,
    /// Whether people of this type clock in and out.
    pub clocks: bool,
    /// Whether their extra hours count as overtime.
    pub accrues_overtime: bool,
    /// A deactivated type stays assigned to people but cannot be chosen any more.
    pub active: bool,
}

/// Every contract type by label, deactivated ones included. Any staff member (managers show the
/// labels too).
#[post("/api/hours/contract-types")]
pub async fn contract_types() -> Result<Vec<ContractTypeDto>, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::list_contract_types(&env).await?)
}

/// Admins only. Code: 1 to 20 letters, digits, `_` or `-`, unique without regard to case (409
/// when taken); label: 1 to 60 characters on one line.
#[post("/api/hours/contract-type")]
pub async fn create_contract_type(
    code: String,
    label: String,
    clocks: bool,
    accrues_overtime: bool,
) -> Result<ContractTypeDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::create_contract_type(&env, &scope, &code, &label, clocks, accrues_overtime).await?)
}

/// Admins only. Replaces the code, the label and the flags; 404 for an unknown type, 409 when the code is
/// taken.
#[post("/api/hours/contract-type/update")]
pub async fn update_contract_type(
    id: Uuid,
    code: String,
    label: String,
    clocks: bool,
    accrues_overtime: bool,
) -> Result<ContractTypeDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(
        logic::update_contract_type(&env, &scope, id, &code, &label, clocks, accrues_overtime)
            .await?,
    )
}

/// Admins only. People keep a deactivated type; it only cannot be chosen any more.
#[post("/api/hours/contract-type/active")]
pub async fn set_contract_type_active(
    id: Uuid,
    active: bool,
) -> Result<ContractTypeDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::set_contract_type_active(&env, &scope, id, active).await?)
}

/// HR and admins. `None` clears it. Only an active type can be chosen (409); HR does not change
/// the type of an admin or HR member.
#[post("/api/hours/contract-type/person")]
pub async fn set_person_contract_type(
    person_id: Uuid,
    contract_type_id: Option<Uuid>,
) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::set_person_contract_type(&env, &scope, person_id, contract_type_id).await?)
}

/// An active validation of a site that overlaps the asked period.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ValidationDto {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub validated_by_name: String,
    /// Unix milliseconds.
    pub validated_at: i64,
}

/// HR and admins. The contract minutes and the decrypted payroll number of a person.
#[post("/api/hours/contract/get")]
pub async fn person_contract(person_id: Uuid) -> Result<ContractDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::person_contract(&env, &scope, person_id).await?)
}

/// Active validations of a site that overlap `[from, to]` (at most 366 days), oldest first.
/// Managers of the site, HR and admins.
#[post("/api/hours/period-status")]
pub async fn period_status(
    site_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<ValidationDto>, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::period_status(&env, &scope, site_id, from, to).await?)
}
