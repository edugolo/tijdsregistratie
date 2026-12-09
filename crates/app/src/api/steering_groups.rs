//! Server functions for steering groups ("sturingsgroepen"): the groups themselves (admins) and
//! the groups of a person (read by staff in scope, changed by HR and admins). The logic lives in
//! `crate::server::steering_groups`.

use chrono::NaiveDate;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A steering group: organisation configuration, not personal data.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SteeringGroupDto {
    pub id: Uuid,
    /// 1 to 20 letters, digits or `-`, unique without regard to case; an export hands it out.
    pub code: String,
    pub name: String,
    /// A deactivated group stays on the people who have it but cannot be chosen any more.
    pub active: bool,
    /// A link uses the group: its code cannot change and it cannot be deleted.
    pub in_use: bool,
}

/// Validated on the server again. `id` is `None` for a new group.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SteeringGroupFormDto {
    pub id: Option<Uuid>,
    pub code: String,
    pub name: String,
}

/// A link that starts later than today.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ComingSteeringDto {
    pub group_id: Option<Uuid>,
    pub from: NaiveDate,
}

/// The link in force today for the default or for one site, and the next one that starts later.
/// On a site `group_id` `None` means "as the default"; on the default it means "none".
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct SteeringStateDto {
    pub group_id: Option<Uuid>,
    /// When the link in force started; `None` without any link.
    pub since: Option<NaiveDate>,
    pub coming: Option<ComingSteeringDto>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SiteSteeringDto {
    pub site_id: Uuid,
    pub site_name: String,
    pub state: SteeringStateDto,
}

/// The steering groups of one person, as of `today` (organisation time zone).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct PersonSteeringDto {
    pub today: NaiveDate,
    pub default: SteeringStateDto,
    /// The person's employee sites by name.
    pub sites: Vec<SiteSteeringDto>,
    /// Every group, for the names and for the choices (the active ones).
    pub groups: Vec<SteeringGroupDto>,
}

/// Every steering group by code, deactivated ones included. Admins only.
#[post("/api/admin/steering-groups")]
pub async fn list_steering_groups() -> Result<Vec<SteeringGroupDto>, ServerFnError> {
    use crate::server::{app_state, auth, staff, steering_groups};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(steering_groups::list_groups(&staff::StaffEnv::new(&state), &scope).await?)
}

/// Admins only. 409 (details `code` or `name`) when taken in any case; 409 (details
/// `code_in_use`) when the code of a group that people have is changed.
#[post("/api/admin/steering-groups/save")]
pub async fn save_steering_group(
    form: SteeringGroupFormDto,
) -> Result<SteeringGroupDto, ServerFnError> {
    use crate::server::{app_state, auth, staff, steering_groups};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(steering_groups::save_group(&staff::StaffEnv::new(&state), &scope, form).await?)
}

/// Admins only. People keep a deactivated group; it only cannot be chosen any more.
#[post("/api/admin/steering-groups/active")]
pub async fn set_steering_group_active(
    id: Uuid,
    active: bool,
) -> Result<SteeringGroupDto, ServerFnError> {
    use crate::server::{app_state, auth, staff, steering_groups};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(
        steering_groups::set_group_active(&staff::StaffEnv::new(&state), &scope, id, active)
            .await?,
    )
}

/// Admins only. 409 while a link uses the group.
#[post("/api/admin/steering-groups/delete")]
pub async fn delete_steering_group(id: Uuid) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff, steering_groups};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(steering_groups::delete_group(&staff::StaffEnv::new(&state), &scope, id).await?)
}

/// The steering groups of a person. HR and admins for anyone; managers for the people who work
/// at one of their sites (read only).
#[post("/api/staff/people/steering-groups")]
pub async fn person_steering_groups(person_id: Uuid) -> Result<PersonSteeringDto, ServerFnError> {
    use crate::server::{app_state, auth, staff, steering_groups};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(steering_groups::person_links(&env, &scope, person_id, chrono::Utc::now()).await?)
}

/// HR and admins, on people they may manage (not admins, HR members or themselves). Sets the
/// group of the person's default (`site_id` `None`) or of one of their sites from `valid_from`
/// (default today); `steering_group_id` `None` means "none" for the default and "as the default"
/// for a site. 409 when the days from that date are validated (`period_validated`) or the group
/// is not active.
#[post("/api/staff/people/steering-groups/set")]
pub async fn set_person_steering_group(
    person_id: Uuid,
    site_id: Option<Uuid>,
    steering_group_id: Option<Uuid>,
    valid_from: Option<NaiveDate>,
) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, staff, steering_groups};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(steering_groups::set_person_steering_group(
        &env,
        &scope,
        person_id,
        site_id,
        steering_group_id,
        valid_from,
        chrono::Utc::now(),
    )
    .await?)
}
