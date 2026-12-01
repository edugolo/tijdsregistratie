//! Server functions for internal messages: the inbox of the signed-in person, and sending,
//! listing and withdrawing by staff. The DTOs compile for both targets; the bodies run on the
//! server only. Timestamps are unix milliseconds. The logic lives in `crate::server::messages`.

// The screens that read these DTOs are the next task; until they exist the client build has no
// reader for them, which the dead-code lint reports as unused types.
#![allow(dead_code)]

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Who a message is for: one person, one site or the whole organisation.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum AudienceDto {
    Person { person_id: Uuid },
    Site { site_id: Uuid },
    Organisation,
}

/// An unread message of the signed-in person.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct InboxMessageDto {
    pub id: Uuid,
    /// First word of the author's display name.
    pub author_first_name: String,
    /// Unix milliseconds.
    pub created_at: i64,
    pub body: String,
}

/// One message of a staff member's "sent" list.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SentMessageDto {
    pub id: Uuid,
    pub audience: AudienceDto,
    /// Who a person message goes to.
    pub person_id: Option<Uuid>,
    pub person_name: Option<String>,
    /// Which site a site message goes to.
    pub site_id: Option<Uuid>,
    pub site_name: Option<String>,
    pub author_id: Uuid,
    pub author_name: String,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Unix milliseconds; `None` while the message stands.
    pub withdrawn_at: Option<i64>,
    /// How many people receive the message now, and how many of them have read it.
    pub recipient_count: u32,
    pub read_count: u32,
    /// `None` once the retention purge removed the text.
    pub body: Option<String>,
}

/// The signed-in person's unread messages, oldest first, at most 20.
#[get("/api/messages/inbox")]
pub async fn my_unread_messages() -> Result<Vec<InboxMessageDto>, ServerFnError> {
    use crate::server::{app_state, auth::current_user, messages as logic};
    let user = current_user().await?;
    let state = app_state().await?;
    Ok(logic::inbox(&state.pool, &state.keys, user.person_id).await?)
}

/// Marks messages of the signed-in person as read, at most 100 ids per call (more is refused).
/// Ids that are not in their inbox change nothing; a message that was read stays read.
#[post("/api/messages/read")]
pub async fn mark_messages_read(ids: Vec<Uuid>) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth::current_user, messages as logic};
    let user = current_user().await?;
    let state = app_state().await?;
    logic::mark_read(&state.pool, user.person_id, &ids).await?;
    Ok(())
}

/// Sends a message of 1 to 1000 characters and returns its id. Managers reach their own sites
/// and the people with a role there; HR and admins also every other person, every active site
/// and the whole organisation. Nobody reaches an inactive person or site.
#[post("/api/messages/send")]
pub async fn send_message(audience: AudienceDto, body: String) -> Result<Uuid, ServerFnError> {
    use crate::server::{app_state, auth, messages as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(logic::send(&staff::StaffEnv::new(&state), &scope, audience, &body).await?)
}

/// The caller's sent messages, newest first: a manager the site messages to their sites and the
/// person messages they wrote themselves, HR and admins all. `site_id` limits the list to one
/// site of the scope.
#[post("/api/messages/sent")]
pub async fn sent_messages(site_id: Option<Uuid>) -> Result<Vec<SentMessageDto>, ServerFnError> {
    use crate::server::{app_state, auth, messages as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(logic::sent(&staff::StaffEnv::new(&state), &scope, site_id).await?)
}

/// Withdraws a message so recipients no longer see it. The author, HR and admins may; withdrawing
/// a withdrawn message changes nothing.
#[post("/api/messages/withdraw")]
pub async fn withdraw_message(id: Uuid) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, messages as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    logic::withdraw(
        &staff::StaffEnv::new(&state),
        &scope,
        id,
        chrono::Utc::now(),
    )
    .await?;
    Ok(())
}
