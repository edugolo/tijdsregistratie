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

/// What to do with the stored SMTP password when saving. Debug never shows the password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PasswordInput {
    /// Leave it as it is (the form shows "Wachtwoord ingesteld").
    Keep,
    Set(String),
    Clear,
}

impl std::fmt::Debug for PasswordInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Keep => "PasswordInput::Keep",
            Self::Set(_) => "PasswordInput::Set(<redacted>)",
            Self::Clear => "PasswordInput::Clear",
        })
    }
}

/// The e-mail settings to save; validated on the server again. Debug never shows the user name or
/// the password.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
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

impl std::fmt::Debug for EmailSettingsInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailSettingsInput")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &"<redacted>")
            .field("password", &self.password)
            .finish_non_exhaustive()
    }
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
    /// A test mail went out less than 30 seconds ago.
    TooSoon,
}

/// Where the person's own address for notices stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmailState {
    /// No address ("Niet ingesteld").
    NotSet,
    /// An address waits for the code that was mailed to it ("Wacht op bevestiging").
    Pending,
    /// The address is confirmed ("Bevestigd"): only then are notices mailed to it.
    Verified,
}

/// The signed-in person's address for notices. `available` is false while the e-mail channel
/// is off, so the screen shows nothing then. `address` is the confirmed or the waiting one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyEmailDto {
    pub available: bool,
    pub state: EmailState,
    pub address: Option<String>,
}

impl std::fmt::Debug for MyEmailDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MyEmailDto")
            .field("available", &self.available)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// What saving an address came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmailRequestOutcome {
    /// The address was removed.
    Removed,
    /// It is the confirmed address already: nothing changed.
    AlreadyVerified,
    /// The address is pending and the code was mailed to it.
    CodeSent,
    /// The address is pending but the mail with the code could not be sent; "send again" retries.
    CodeNotSent,
    /// Three codes were sent today already.
    LimitReached,
    /// The e-mail channel is off or not filled in: nothing was changed.
    ChannelOff,
}

/// What entering a code came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmailConfirm {
    Confirmed,
    Wrong,
    /// No code waits or it is older than 30 minutes.
    Expired,
    /// Five tries are used: ask for a new code.
    Locked,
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

/// Saves the signed-in person's own address as pending and mails a code to it (or, with `None`,
/// removes the address). The address is only used once the code is confirmed.
#[post("/api/email/me")]
pub async fn save_my_email(address: Option<String>) -> Result<EmailRequestOutcome, ServerFnError> {
    let user = crate::server::auth::current_user().await?;
    let state = crate::server::app_state().await?;
    crate::server::email_settings::request_my_email(
        &crate::server::staff::StaffEnv::new(&state),
        user.person_id,
        address,
        state.sender.mail(),
    )
    .await
    .map_err(ServerFnError::from)
}

/// Confirms the waiting address with the code from the mail: five tries, 30 minutes.
#[post("/api/email/me/confirm")]
pub async fn confirm_my_email(code: String) -> Result<EmailConfirm, ServerFnError> {
    let user = crate::server::auth::current_user().await?;
    let state = crate::server::app_state().await?;
    crate::server::email_settings::confirm_my_email(
        &crate::server::staff::StaffEnv::new(&state),
        user.person_id,
        &code,
    )
    .await
    .map_err(ServerFnError::from)
}
