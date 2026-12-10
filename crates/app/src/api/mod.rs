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

/// Liveness probe: checks that the database answers.
#[get("/api/health")]
pub async fn health() -> Result<String> {
    let state = crate::server::app_state().await?;
    crate::server::check_database(&state.pool).await?;
    Ok(crate::server::health_status().to_string())
}
