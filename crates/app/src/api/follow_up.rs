//! Server function for the periodic follow-up: who has too many or too few hours over a closed
//! period. Managers reach the people of their own sites; HR and admins everyone. The logic lives
//! in `crate::server::follow_up`.

use chrono::NaiveDate;
use dioxus::prelude::*;
use domain::FollowUpPeriod;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// How many closed periods back the follow-up reaches.
pub const MAX_PERIODS_BACK: u32 = 520;

/// One person whose difference with the contract is not within the margin.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct FollowUpRowDto {
    pub person_id: Uuid,
    pub name: String,
    pub worked_minutes: u32,
    pub contract_minutes: u32,
    /// `worked - contract` summed over the days, each within its margin; never 0.
    pub deviation_minutes: i32,
}

/// A closed period with the people who worked too much and too little, the largest difference
/// first.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct FollowUpDto {
    /// The frequency that applies: the school's own with a school selected, else the organisation's.
    pub period: FollowUpPeriod,
    /// 0 is the last closed period, 1 the one before it, and so on.
    pub back: u32,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub over: Vec<FollowUpRowDto>,
    pub under: Vec<FollowUpRowDto>,
}

/// The follow-up of a closed period, `back` periods before the last closed one (at most 520).
/// `site_id` limits it to one school and its frequency; without it the organisation's frequency
/// applies to everyone in scope.
#[post("/api/follow-up")]
pub async fn follow_up(site_id: Option<Uuid>, back: u32) -> Result<FollowUpDto, ServerFnError> {
    use crate::server::{app_state, auth, follow_up as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::follow_up(&env, &scope, site_id, back, chrono::Utc::now()).await?)
}
