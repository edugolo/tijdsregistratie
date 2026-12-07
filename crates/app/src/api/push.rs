//! Server functions for Web Push: the signed-in person's own subscriptions only (any role); the
//! person comes from the session. The logic lives in `crate::server::push`.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Whether the browser may offer notifications, and what it needs to subscribe.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PushConfigDto {
    /// Web Push is configured on this server.
    pub available: bool,
    /// The server's public VAPID key (base64url), the browser's `applicationServerKey`.
    pub public_key: Option<String>,
}

/// Whether notifications are available, with the public key. Without a session: refused.
#[get("/api/push/config")]
pub async fn push_config() -> Result<PushConfigDto, ServerFnError> {
    use crate::server::{app_state, auth, push};
    auth::current_user().await?;
    let state = app_state().await?;
    Ok(push::config_of(state.push.as_deref()))
}

/// Stores this browser's subscription for the signed-in person (`PushSubscription.toJSON()`:
/// endpoint and the base64url keys). The same browser again updates it. Refused when Web Push is
/// off, or when the endpoint is not an https URL on a public host.
#[post("/api/push/subscribe")]
pub async fn subscribe_push(
    endpoint: String,
    p256dh: String,
    auth: String,
) -> Result<(), ServerFnError> {
    use crate::server::staff::{StaffEnv, StaffError};
    use crate::server::{app_state, auth as session_auth, push};
    let user = session_auth::current_user().await?;
    let state = app_state().await?;
    if state.push.is_none() {
        return Err(StaffError::NotFound.into());
    }
    let env = StaffEnv::new(&state);
    Ok(push::subscribe(&env, user.person_id, &endpoint, &p256dh, &auth).await?)
}

/// Removes this browser's subscription of the signed-in person.
#[post("/api/push/unsubscribe")]
pub async fn unsubscribe_push(endpoint: String) -> Result<(), ServerFnError> {
    use crate::server::staff::StaffEnv;
    use crate::server::{app_state, auth, push};
    let user = auth::current_user().await?;
    let state = app_state().await?;
    let env = StaffEnv::new(&state);
    Ok(push::unsubscribe(&env, user.person_id, &endpoint).await?)
}

/// Whether the signed-in person has at least one subscription (on any browser).
#[get("/api/push/status")]
pub async fn push_status() -> Result<bool, ServerFnError> {
    use crate::server::staff::StaffEnv;
    use crate::server::{app_state, auth, push};
    let user = auth::current_user().await?;
    let state = app_state().await?;
    let env = StaffEnv::new(&state);
    Ok(push::status(&env, user.person_id).await?)
}
