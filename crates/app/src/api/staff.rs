//! Server functions for managers, HR and admins.
//! Staff operations: manager, HR and admin views, enrollment and site management.
//!
//! The DTOs are shaped so the staff UI components can be fed directly. Timestamps are unix
//! milliseconds (the web target has no chrono). The logic lives in `crate::server::staff`.

use dioxus::prelude::*;
use domain::{FollowUpPeriod, StopDeviation};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SiteOption {
    pub id: Uuid,
    pub name: String,
}

/// A group of sites as a filter offers it: only the active sites the caller may see.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct GroupOption {
    pub id: Uuid,
    pub name: String,
    pub site_ids: Vec<Uuid>,
}

/// A group of sites in the settings (admins): all its sites, also inactive ones.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SiteGroupDto {
    pub id: Uuid,
    pub name: String,
    pub cost_centre: Option<String>,
    pub site_ids: Vec<Uuid>,
}

/// Validated on the server again. `id` is `None` for a new group.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SiteGroupFormDto {
    pub id: Option<Uuid>,
    pub name: String,
    pub cost_centre: Option<String>,
}

/// Which Web Push notices the signed-in staff member can get, and so which text the
/// notifications card has: a manager (with or without HR) hears about early and late stops and
/// closed follow-up periods, HR only about closed periods (of all schools), somebody who is both
/// about both for all schools, an admin without either role about nothing (no card).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum NoticeAudience {
    Manager,
    Hr,
    ManagerAndHr,
    None,
}

/// A steering group to choose in a filter or a list: its code and name.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SteeringGroupOption {
    pub id: Uuid,
    pub code: String,
    pub name: String,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct StaffContext {
    pub person_id: Uuid,
    pub notices: NoticeAudience,
    pub first_name: String,
    pub is_admin: bool,
    /// Personeelsdienst: all sites like an admin, but no settings and no admin or HR changes.
    pub is_hr: bool,
    pub sites: Vec<SiteOption>,
    /// The groups of sites with at least one of the caller's sites, for the filters.
    pub groups: Vec<GroupOption>,
    /// The steering groups for the filters: the active ones for admins and HR, the ones a manager
    /// is responsible for (also a deactivated one: its days still need checking).
    pub steering_groups: Vec<SteeringGroupOption>,
    /// IANA name of the organisation time zone: all times on the staff pages are shown in it,
    /// whatever the zone of the browser.
    pub timezone: String,
}

/// Today's registration state; times are preformatted `hh:mm` in the organisation time zone.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum TodayStatusDto {
    NotStarted,
    /// Nobody expects a start: today is a day off for this person.
    DayOff,
    Started(String),
    Stopped(String),
    OutOfZone(String),
    /// A start without a stop: the last event overall is a start on an earlier day, or today's
    /// start is open longer than the configured time; `since` is preformatted in the organisation
    /// time zone, like `di 18/11 07:42` or `08:00`.
    MissingStop {
        since: String,
    },
    /// No start on a day with contract time while the local time is past the configured time
    /// (a signal); `since` is that time, like `10:00`.
    MissingStart {
        since: String,
    },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct TeamMemberDto {
    pub id: Uuid,
    pub name: String,
    pub active: bool,
    pub device_linked: bool,
    pub today: TodayStatusDto,
}

/// One person on the "Vandaag" page.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct TodayRowDto {
    pub id: Uuid,
    pub name: String,
    pub today: TodayStatusDto,
    /// The employee's own explanation of a start outside the zone, or of an early or late stop.
    pub note: Option<String>,
    /// The day was stopped outside the margin around the contract (the stop that `note` explains).
    pub stop_deviation: Option<StopDeviation>,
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

/// Counters and lists of the "Vandaag" page.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct TodayOverviewDto {
    pub working: u32,
    pub not_started: u32,
    pub out_of_zone: u32,
    pub not_stopped: u32,
    /// People with a signal (not stopped or no start) in this overview.
    pub signals: u32,
    /// Not stopped, out of the zone, not started, then stopped early or late; each group sorted by
    /// name.
    pub attention: Vec<TodayRowDto>,
    pub working_rows: Vec<TodayRowDto>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct EnrollmentDto {
    /// Rendered SVG markup of the QR code.
    pub qr_svg: String,
    pub url: String,
    /// The same enrollment as a code to type, `XXXX-XXXX-XXXX`, for a device without camera.
    pub code: String,
    /// Unix milliseconds.
    pub issued_at: i64,
    /// Unix milliseconds.
    pub expires_at: i64,
}

/// One linked device (passkey) of a person. The label is a coarse, non-personal description
/// derived from the browser at registration, absent when it could not be determined.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DeviceDto {
    pub id: Uuid,
    pub label: Option<String>,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Unix milliseconds.
    pub last_used_at: Option<i64>,
    /// The device this request is signed in with (only ever set on the caller's own devices).
    pub current: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum EnrollStateDto {
    Waiting,
    Linked,
    Expired,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RoleDto {
    Employee,
    Manager,
    Hr,
    Admin,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SiteRowDto {
    pub id: Uuid,
    pub name: String,
    pub address: String,
    pub lat: f64,
    pub lng: f64,
    pub radius_m: u32,
    pub break_minutes: u32,
    pub break_after_minutes: u32,
    pub active: bool,
    /// Payroll cost centre, set by admins.
    pub cost_centre: Option<String>,
    /// The school switches the start signal off.
    pub missing_start_off: bool,
    /// Overrides of the signal settings; `None` means "as the organisation".
    pub missing_start_after: Option<String>,
    pub missing_stop_after_minutes: Option<u32>,
    /// The school's own margin on the daily difference (0 to 60); `None` as the organisation.
    pub difference_margin_minutes: Option<u32>,
    /// The school's own follow-up period; `None` as the organisation.
    pub follow_up_period: Option<FollowUpPeriod>,
}

/// Validated on the server again. `id` is `None` for a new site.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SiteFormDto {
    pub id: Option<Uuid>,
    pub name: String,
    pub address: String,
    pub lat: f64,
    pub lng: f64,
    pub radius_m: u32,
    pub break_minutes: u32,
    pub break_after_minutes: u32,
    /// Signal overrides of the school: `missing_start_off`, or `missing_start_after` as `HH:MM`
    /// (never both); the stop signal in minutes (1 to 1440); `None` means "as the organisation".
    pub missing_start_off: bool,
    pub missing_start_after: Option<String>,
    pub missing_stop_after_minutes: Option<u32>,
    /// The school's own margin on the daily difference (0 to 60); `None` as the organisation.
    pub difference_margin_minutes: Option<u32>,
    /// The school's own follow-up period; `None` as the organisation.
    pub follow_up_period: Option<FollowUpPeriod>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct RoleRowDto {
    pub role: RoleDto,
    pub site_id: Option<Uuid>,
    pub site_name: Option<String>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct PersonRowDto {
    pub id: Uuid,
    pub name: String,
    pub active: bool,
    pub device_linked: bool,
    /// Whether the caller may run identity actions (device, deactivate, sites) on this person.
    pub can_manage: bool,
    /// Whether the caller may change the contract schedule and breaks: `can_manage`, or for a
    /// manager someone of their steering groups (who has no identity actions for them).
    pub can_schedule: bool,
    /// The person is in the caller's site scope (or the caller sees every site). A manager also
    /// lists, read only, people reached through a steering group: for those this is false.
    pub site_reach: bool,
    pub roles: Vec<RoleRowDto>,
}

impl StaffContext {
    pub fn can_view_all_sites(&self) -> bool {
        self.is_admin || self.is_hr
    }
}

#[post("/api/staff/context")]
pub async fn staff_context() -> Result<StaffContext, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(staff::staff_context(&staff::StaffEnv::new(&state), &scope).await?)
}

/// `site_id` `None` covers all sites in the caller's scope.
#[post("/api/staff/today")]
pub async fn today_overview(site_id: Option<Uuid>) -> Result<TodayOverviewDto, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(staff::today_overview(&env, &scope, site_id, chrono::Utc::now()).await?)
}

/// Like `today_overview` for the sites of a group, limited to the caller's scope.
#[post("/api/staff/today/group")]
pub async fn today_overview_group(group_id: Uuid) -> Result<TodayOverviewDto, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(staff::today_overview_group(&env, &scope, group_id, chrono::Utc::now()).await?)
}

/// The number of people with a signal (not stopped, or no start) in the caller's scope, for the
/// badge on "Vandaag". Same scope and decision as `today_overview` with `site_id` `None`.
#[post("/api/staff/today/signal-count")]
pub async fn today_signal_count() -> Result<u32, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(
        staff::today_signal_count(&staff::StaffEnv::new(&state), &scope, chrono::Utc::now())
            .await?,
    )
}

/// Everyone in the caller's scope, optionally limited to one site or to the people whose steering
/// group is `group_filter` today. A manager also gets, read only, the people whose steering group
/// today is one they are responsible for.
#[post("/api/staff/people")]
pub async fn people(
    site_filter: Option<Uuid>,
    group_filter: Option<Uuid>,
) -> Result<Vec<PersonRowDto>, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(staff::people(
        &staff::StaffEnv::new(&state),
        &scope,
        site_filter,
        group_filter,
        chrono::Utc::now(),
    )
    .await?)
}

/// The steering groups a person is responsible for as a manager. HR and admins only.
#[post("/api/staff/people/managed-steering-groups")]
pub async fn person_managed_steering_groups(
    person_id: Uuid,
) -> Result<Vec<SteeringGroupOption>, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(staff::managed_steering_groups(&staff::StaffEnv::new(&state), &scope, person_id).await?)
}

/// HR and admins, on managers they may manage. Makes the given groups the ones the manager is
/// responsible for: they see and check the days of those groups on every site, nothing else.
/// 400 when the person is no manager, 409 (`inactive`) for a new group that is not active.
#[post("/api/staff/people/managed-steering-groups/set")]
pub async fn set_managed_steering_groups(
    person_id: Uuid,
    steering_group_ids: Vec<Uuid>,
) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(staff::set_managed_steering_groups(
        &staff::StaffEnv::new(&state),
        &scope,
        person_id,
        steering_group_ids,
    )
    .await?)
}

/// Admins and HR; the logic limits which roles each may give and to whom. `site_ids` gives the
/// sites of someone moving from an organisation role to employee or manager.
#[post("/api/staff/people/role")]
pub async fn set_person_role(
    person_id: Uuid,
    role: RoleDto,
    site_ids: Vec<Uuid>,
) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(staff::set_person_role(&env, &scope, person_id, role, site_ids).await?)
}

/// Admins and HR for any sites, managers for sites and employees in their own scope.
#[post("/api/staff/people/sites")]
pub async fn set_person_sites(person_id: Uuid, site_ids: Vec<Uuid>) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(staff::set_person_sites(&env, &scope, person_id, site_ids).await?)
}

#[post("/api/staff/members/add")]
pub async fn add_member(
    name: String,
    role: RoleDto,
    site_id: Option<Uuid>,
) -> Result<TeamMemberDto, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    // Role and school scope are checked by the logic; this only needs a staff session.
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(
        staff::add_person_with_role(&staff::StaffEnv::new(&state), &scope, &name, role, site_id)
            .await?,
    )
}

#[post("/api/staff/people/active")]
pub async fn set_person_active(person_id: Uuid, active: bool) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(staff::set_person_active(&env, &scope, person_id, active).await?)
}

/// Removes a person without history (set up by mistake); refused with 409 when they have any.
#[post("/api/staff/people/delete")]
pub async fn delete_person(person_id: Uuid) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    let reauth = staff::request_reauth(scope.person_id).await?;
    Ok(staff::delete_person(&env, &scope, person_id, reauth).await?)
}

#[post("/api/staff/devices/revoke")]
pub async fn revoke_devices(person_id: Uuid) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let reauth = staff::request_reauth(scope.person_id).await?;
    Ok(staff::revoke_devices(&staff::StaffEnv::new(&state), &scope, person_id, reauth).await?)
}

/// The linked devices of a person in the caller's scope, or of the caller themselves.
#[post("/api/staff/devices")]
pub async fn devices(person_id: Uuid) -> Result<Vec<DeviceDto>, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let user = auth::current_user().await?;
    let state = app_state().await?;
    let mut list = staff::devices(&staff::StaffEnv::new(&state), &scope, person_id).await?;
    if person_id == user.person_id {
        for d in &mut list {
            d.current = d.id == user.passkey_id;
        }
    }
    Ok(list)
}

/// Revokes one device; only sessions signed in with it end. Needs a recent passkey check
/// (`reauth-required`, 403).
#[post("/api/staff/devices/revoke-one")]
pub async fn revoke_device(person_id: Uuid, passkey_id: Uuid) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    let reauth = staff::request_reauth(scope.person_id).await?;
    Ok(staff::revoke_device(&env, &scope, person_id, passkey_id, reauth).await?)
}

/// Enrollment code to link one more device for the signed-in staff member themselves. Needs a
/// recent passkey check (`reauth-required`, 403).
#[post("/api/staff/enrollment/start-own")]
pub async fn start_own_enrollment() -> Result<EnrollmentDto, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let reauth = staff::request_reauth(scope.person_id).await?;
    Ok(staff::start_own_enrollment(&staff::StaffEnv::new(&state), &scope, reauth).await?)
}

#[post("/api/staff/enrollment/start")]
pub async fn start_enrollment(person_id: Uuid) -> Result<EnrollmentDto, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let reauth = staff::request_reauth(scope.person_id).await?;
    Ok(staff::start_enrollment(&staff::StaffEnv::new(&state), &scope, person_id, reauth).await?)
}

#[post("/api/staff/enrollment/status")]
pub async fn enrollment_status(
    person_id: Uuid,
    issued_at: i64,
) -> Result<EnrollStateDto, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(staff::enrollment_status(&env, &scope, person_id, issued_at, chrono::Utc::now()).await?)
}

#[post("/api/admin/sites")]
pub async fn list_sites() -> Result<Vec<SiteRowDto>, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(staff::list_sites(&staff::StaffEnv::new(&state), &scope).await?)
}

#[post("/api/admin/sites/save")]
pub async fn save_site(form: SiteFormDto) -> Result<SiteRowDto, ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(staff::save_site(&staff::StaffEnv::new(&state), &scope, form).await?)
}

#[post("/api/admin/sites/active")]
pub async fn set_site_active(site_id: Uuid, active: bool) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(staff::set_site_active(&env, &scope, site_id, active).await?)
}

/// Every group with all its sites. Admins only.
#[post("/api/admin/site-groups")]
pub async fn list_site_groups() -> Result<Vec<SiteGroupDto>, ServerFnError> {
    use crate::server::{app_state, auth, site_groups, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(site_groups::list_groups(&staff::StaffEnv::new(&state), &scope).await?)
}

/// Admins only. 409 when the name is taken (in any case).
#[post("/api/admin/site-groups/save")]
pub async fn save_site_group(form: SiteGroupFormDto) -> Result<SiteGroupDto, ServerFnError> {
    use crate::server::{app_state, auth, site_groups, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(site_groups::save_group(&staff::StaffEnv::new(&state), &scope, form).await?)
}

/// Admins only. 409 while the group still has sites.
#[post("/api/admin/site-groups/delete")]
pub async fn delete_site_group(group_id: Uuid) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, site_groups, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(site_groups::delete_group(&staff::StaffEnv::new(&state), &scope, group_id).await?)
}

/// Puts a site in a group, or takes it out (`None`). Admins only.
#[post("/api/admin/sites/group")]
pub async fn set_site_group(site_id: Uuid, group_id: Option<Uuid>) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, site_groups, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(site_groups::set_site_group(&env, &scope, site_id, group_id).await?)
}
