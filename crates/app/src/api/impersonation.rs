//! Server functions for impersonation: an admin looks along as an employee or manager, view-only.
//! The logic lives in `crate::server::impersonation`; the guard that refuses every
//! state-changing call meanwhile is `crate::server::auth::http`.

use chrono::{DateTime, Utc};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Message of the 403 that every refused call gets while an admin looks along.
pub const VIEW_ONLY: &str = "view-only";

/// The impersonation of the current session, for the banner.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ImpersonationDto {
    pub target_id: Uuid,
    /// Full name of the person the admin looks along as.
    pub target_name: String,
    /// Manager: the staff home. Otherwise the employee home.
    pub target_is_manager: bool,
    pub admin_first_name: String,
    /// When looking along ends by itself.
    pub expires_at: DateTime<Utc>,
}

/// Starts looking along as `person_id`. Admins only, for active people who are only employee
/// and/or manager. Needs a recent passkey check (`reauth-required`, 403) and a reason of 5 to 500
/// characters.
#[post("/api/impersonation/start")]
pub async fn start_impersonation(
    person_id: Uuid,
    reason: String,
) -> Result<ImpersonationDto, ServerFnError> {
    use crate::server::{app_state, auth, impersonation, session, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    let reauth = staff::request_reauth(scope.person_id).await?;
    Ok(impersonation::start(
        &staff::StaffEnv::new(&state),
        &session().await?,
        &scope,
        person_id,
        &reason,
        reauth,
        Utc::now(),
    )
    .await?)
}

/// Stops looking along (also fine when it already ended). Returns who was looked along as.
#[post("/api/impersonation/end")]
pub async fn end_impersonation() -> Result<Option<Uuid>, ServerFnError> {
    use crate::server::{app_state, auth, impersonation, session, staff};
    auth::real_user().await?;
    let state = app_state().await?;
    Ok(impersonation::end(&staff::StaffEnv::new(&state), &session().await?).await?)
}

/// The impersonation of this session, or `None`. Also ends one that ran out.
#[post("/api/impersonation/status")]
pub async fn impersonation_status() -> Result<Option<ImpersonationDto>, ServerFnError> {
    use crate::server::{app_state, impersonation, session, staff};
    let state = app_state().await?;
    Ok(impersonation::status(&staff::StaffEnv::new(&state), &session().await?, Utc::now()).await?)
}
