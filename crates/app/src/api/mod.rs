//! Server function declarations. Compiled for both targets: the macro keeps the body on the
//! server and generates an HTTP call on the client. Bodies delegate to `crate::server`.

pub mod auth;
pub mod catalogues;
pub mod clock;
pub mod days_off;
pub mod email;
pub mod export;
pub mod follow_up;
pub mod geocode;
pub mod hours;
pub mod impersonation;
pub mod integrations;
pub mod messages;
pub mod my_hours;
pub mod org_config;
pub mod push;
pub mod setup;
pub mod staff;
pub mod steering_groups;

use dioxus::prelude::*;

/// Version of this build, which client and server share (the workspace version).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Repository of the project, for the links under "Over" in the settings.
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// The version the server runs. Public and cheap (no database): every open client asks it now and
/// then, to notice that a newer version was deployed. Under `/api/`, so the service worker never
/// caches it.
#[get("/api/version")]
pub async fn app_version() -> Result<String> {
    Ok(VERSION.to_string())
}

/// Liveness probe: checks that the database answers.
#[get("/api/health")]
pub async fn health() -> Result<String> {
    let state = crate::server::app_state().await?;
    crate::server::check_database(&state.pool).await?;
    Ok(crate::server::health_status().to_string())
}
