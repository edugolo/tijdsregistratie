//! Server functions for days off (school holidays, public holidays, a closed day): on such a day
//! the contract counts as 0. Admins only. The logic lives in `crate::server::days_off`.

use chrono::NaiveDate;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A day off: the organisation (`site_id` `None`) or one school, both days included.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DayOffDto {
    pub id: Uuid,
    pub site_id: Option<Uuid>,
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
    pub label: String,
}

/// Recent (the last 90 days) and upcoming days off, earliest first. Admins only.
#[post("/api/days-off")]
pub async fn days_off() -> Result<Vec<DayOffDto>, ServerFnError> {
    use crate::server::{app_state, auth, days_off as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::list(&env, &scope, chrono::Utc::now()).await?)
}

/// Admins only. A whole organisation (`site_id` `None`) or one school; the last day is not before
/// the first and the span is at most 366 days; the label is 2 to 80 characters on one line.
#[post("/api/days-off/add")]
pub async fn add_day_off(
    site_id: Option<Uuid>,
    first_day: NaiveDate,
    last_day: NaiveDate,
    label: String,
) -> Result<DayOffDto, ServerFnError> {
    use crate::server::{app_state, auth, days_off as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::create(&env, &scope, site_id, first_day, last_day, &label).await?)
}

/// Admins only; 404 for an unknown one.
#[post("/api/days-off/delete")]
pub async fn delete_day_off(id: Uuid) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, days_off as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::delete(&env, &scope, id).await?)
}
