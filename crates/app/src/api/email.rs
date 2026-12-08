//! Server functions for the e-mail channel: the admin's settings and test mail, and the signed-in
//! person's own address for notices. The logic lives in `crate::server::email_settings`. The SMTP
//! password never travels to the browser: it is only ever sent in, and read back as a flag.

use dioxus::prelude::*;
use domain::SmtpSecurity;
use serde::{Deserialize, Serialize};

/// The e-mail settings as the form shows them. `has_password` says that one is stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmailSettingsDto {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    pub username: String,
    pub has_password: bool,
    pub from_address: String,
    pub from_name: String,
}

/// What to do with the stored SMTP password when saving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PasswordInput {
    /// Leave it as it is (the form shows "Wachtwoord ingesteld").
    Keep,
    Set(String),
    Clear,
}

/// The e-mail settings to save; validated on the server again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmailSettingsInput {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    pub username: String,
    pub password: PasswordInput,
    pub from_address: String,
    pub from_name: String,
}

/// How the test mail went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MailTestOutcome {
    Sent,
    /// The server or the sender is not filled in (and saved) yet.
    NotConfigured,
    /// The admin has no e-mail address of their own yet.
    NoAddress,
    /// The server did not take the mail.
    Failed,
}

/// The signed-in person's address for notices. `available` is false while the e-mail channel is
/// off, so the screen shows nothing then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyEmailDto {
    pub available: bool,
    pub address: Option<String>,
}

/// The e-mail settings. Admin only.
#[get("/api/admin/email")]
pub async fn email_settings() -> Result<EmailSettingsDto, ServerFnError> {
    let scope = crate::server::auth::require_admin().await?;
    let state = crate::server::app_state().await?;
    crate::server::email_settings::settings(&crate::server::staff::StaffEnv::new(&state), &scope)
        .await
        .map_err(ServerFnError::from)
}

/// Saves the e-mail settings. Admin only; audited as `settings.updated` (field names only).
#[post("/api/admin/email")]
pub async fn save_email_settings(input: EmailSettingsInput) -> Result<(), ServerFnError> {
    let scope = crate::server::auth::require_admin().await?;
    let state = crate::server::app_state().await?;
    crate::server::email_settings::save(&crate::server::staff::StaffEnv::new(&state), &scope, input)
        .await
        .map_err(ServerFnError::from)
}

/// Sends a test mail to the admin's own address with the saved settings. Admin only.
#[post("/api/admin/email/test")]
pub async fn send_test_mail() -> Result<MailTestOutcome, ServerFnError> {
    let scope = crate::server::auth::require_admin().await?;
    let state = crate::server::app_state().await?;
    crate::server::email_settings::send_test(
        &crate::server::staff::StaffEnv::new(&state),
        &scope,
        state.sender.mail(),
    )
    .await
    .map_err(ServerFnError::from)
}

/// The signed-in person's own address for notices (any role).
#[get("/api/email/me")]
pub async fn my_email() -> Result<MyEmailDto, ServerFnError> {
    let user = crate::server::auth::current_user().await?;
    let state = crate::server::app_state().await?;
    crate::server::email_settings::my_email(
        &crate::server::staff::StaffEnv::new(&state),
        user.person_id,
    )
    .await
    .map_err(ServerFnError::from)
}

/// Saves (or, with `None`, removes) the signed-in person's own address for notices.
#[post("/api/email/me")]
pub async fn save_my_email(address: Option<String>) -> Result<(), ServerFnError> {
    let user = crate::server::auth::current_user().await?;
    let state = crate::server::app_state().await?;
    crate::server::email_settings::save_my_email(
        &crate::server::staff::StaffEnv::new(&state),
        user.person_id,
        address,
    )
    .await
    .map_err(ServerFnError::from)
}
