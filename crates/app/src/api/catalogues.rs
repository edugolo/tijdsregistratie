//! Server functions for the organisation's catalogues: time kinds (absences, overtime, planned
//! extra work) and activities. Anyone on the staff reads them; admins change them. The logic
//! lives in `crate::server::catalogues`.

// The browser build only uses these types once the settings screens call the functions (the next
// step of the catalogues work); until then the client side of the DTOs is unused.
#![allow(dead_code)]

use dioxus::prelude::*;
use domain::{EnteredBy, KindCategory, Pay};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A time kind: organisation configuration, not personal data.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct TimeKindDto {
    pub id: Uuid,
    /// Stable key (lower case letters, digits, `_`, `-`); configuration files match on it.
    pub key: String,
    pub label: String,
    /// `#rrggbb`.
    pub colour: String,
    pub category: KindCategory,
    /// Code for the payroll or accounting system; `None` until the organisation sets one.
    pub export_code: Option<String>,
    /// Only meant for absences and overtime taken; the other categories carry the defaults.
    pub pay: Pay,
    pub entered_by: EnteredBy,
    /// False: the payroll provider fills the kind itself.
    pub exported: bool,
    pub sort_order: i16,
    pub active: bool,
    /// Something refers to the kind: its category cannot change, and it can only be deactivated.
    pub in_use: bool,
}

/// The editable fields of a time kind, validated on the server again. `key` is used on creation
/// only: a key never changes.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct TimeKindFormDto {
    pub key: String,
    pub label: String,
    pub colour: String,
    pub category: KindCategory,
    pub export_code: Option<String>,
    pub pay: Pay,
    pub entered_by: EnteredBy,
    pub exported: bool,
    pub sort_order: i16,
}

/// An activity: organisation configuration, not personal data.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ActivityDto {
    pub id: Uuid,
    pub key: String,
    pub label: String,
    /// `#rrggbb`.
    pub colour: String,
    pub cost_centre: Option<String>,
    pub sort_order: i16,
    pub active: bool,
}

/// The editable fields of an activity, validated on the server again. `key` is used on creation
/// only.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ActivityFormDto {
    pub key: String,
    pub label: String,
    pub colour: String,
    pub cost_centre: Option<String>,
    pub sort_order: i16,
}

/// Every time kind in display order, deactivated ones included. Any staff member: the calendar
/// and the day screens show them.
#[post("/api/catalogues/time-kinds")]
pub async fn list_time_kinds() -> Result<Vec<TimeKindDto>, ServerFnError> {
    use crate::server::{app_state, auth, catalogues, staff};
    auth::require_staff().await?;
    let state = app_state().await?;
    Ok(catalogues::list_time_kinds(&staff::StaffEnv::new(&state)).await?)
}

/// Admins only. 409 with details `key` when the key is taken, `one_accrue` when a second active
/// overtime accrual kind would exist.
#[post("/api/admin/catalogues/time-kind")]
pub async fn create_time_kind(form: TimeKindFormDto) -> Result<TimeKindDto, ServerFnError> {
    use crate::server::{app_state, auth, catalogues, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(catalogues::create_time_kind(&staff::StaffEnv::new(&state), &scope, form).await?)
}

/// Admins only. Replaces every field but the key. 404 for an unknown kind; 409 with details
/// `in_use` when the category of a kind that is in use changes, `one_accrue` as on creation.
#[post("/api/admin/catalogues/time-kind/update")]
pub async fn update_time_kind(
    id: Uuid,
    form: TimeKindFormDto,
) -> Result<TimeKindDto, ServerFnError> {
    use crate::server::{app_state, auth, catalogues, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(catalogues::update_time_kind(&staff::StaffEnv::new(&state), &scope, id, form).await?)
}

/// Admins only. A deactivated kind keeps its uses; it only cannot be chosen any more. 409 with
/// details `one_accrue` when activating a second overtime accrual kind.
#[post("/api/admin/catalogues/time-kind/active")]
pub async fn set_time_kind_active(id: Uuid, active: bool) -> Result<TimeKindDto, ServerFnError> {
    use crate::server::{app_state, auth, catalogues, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(catalogues::set_time_kind_active(&staff::StaffEnv::new(&state), &scope, id, active).await?)
}

/// Every activity in display order, deactivated ones included. Any staff member.
#[post("/api/catalogues/activities")]
pub async fn list_activities() -> Result<Vec<ActivityDto>, ServerFnError> {
    use crate::server::{app_state, auth, catalogues, staff};
    auth::require_staff().await?;
    let state = app_state().await?;
    Ok(catalogues::list_activities(&staff::StaffEnv::new(&state)).await?)
}

/// Admins only. 409 with details `key` when the key is taken.
#[post("/api/admin/catalogues/activity")]
pub async fn create_activity(form: ActivityFormDto) -> Result<ActivityDto, ServerFnError> {
    use crate::server::{app_state, auth, catalogues, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(catalogues::create_activity(&staff::StaffEnv::new(&state), &scope, form).await?)
}

/// Admins only. Replaces every field but the key. 404 for an unknown activity.
#[post("/api/admin/catalogues/activity/update")]
pub async fn update_activity(
    id: Uuid,
    form: ActivityFormDto,
) -> Result<ActivityDto, ServerFnError> {
    use crate::server::{app_state, auth, catalogues, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(catalogues::update_activity(&staff::StaffEnv::new(&state), &scope, id, form).await?)
}

/// Admins only. A deactivated activity keeps its uses; it only cannot be chosen any more.
#[post("/api/admin/catalogues/activity/active")]
pub async fn set_activity_active(id: Uuid, active: bool) -> Result<ActivityDto, ServerFnError> {
    use crate::server::{app_state, auth, catalogues, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(catalogues::set_activity_active(&staff::StaffEnv::new(&state), &scope, id, active).await?)
}
