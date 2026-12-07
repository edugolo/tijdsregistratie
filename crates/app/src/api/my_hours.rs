//! Server functions for "Mijn uren": the signed-in person's own hours. Any role; the person
//! comes from the session, so no request can ask for somebody else's hours. The logic lives in
//! `crate::server::hours`.

use chrono::NaiveDate;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// One day of the signed-in person.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct MyDayDto {
    pub date: NaiveDate,
    /// First effective start, `HH:MM` in the organisation time zone; `None` without a start.
    pub start: Option<String>,
    /// Last effective stop, `HH:MM` in the organisation time zone; `None` without a stop.
    pub stop: Option<String>,
    pub break_minutes: u32,
    /// Net worked minutes, after the break. For a day that still runs, until now.
    pub worked_minutes: u32,
    /// Contract minutes of this weekday (0 without a contract).
    pub contract_minutes: u32,
    /// The label of the day off when this day is one for the person (the contract counts as 0).
    pub day_off: Option<String>,
    /// Worked minus contract minutes, counted as 0 within the organisation's margin.
    pub deviation_minutes: i32,
    /// An event of this day was replaced, added or voided by a correction.
    pub corrected: bool,
    /// A start on a day that is over, without a stop.
    pub missing_stop: bool,
    /// A start or stop as it was recorded, outside the school.
    pub out_of_zone: bool,
}

/// Totals of one week, Monday to Sunday.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct MyWeekDto {
    /// First day of the week.
    pub monday: NaiveDate,
    pub worked_minutes: u32,
    pub contract_minutes: u32,
    /// The sum of the days' differences (each within the margin).
    pub deviation_minutes: i32,
}

/// The days with events or contract time, oldest first, and every week of the period.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct MyHoursDto {
    pub from: NaiveDate,
    /// The asked end, cut at `today`.
    pub to: NaiveDate,
    /// Today in the organisation time zone.
    pub today: NaiveDate,
    pub days: Vec<MyDayDto>,
    pub weeks: Vec<MyWeekDto>,
}

/// The signed-in person's own hours over `[from, to]`: at most 62 days. The end is cut at today
/// in the organisation time zone; a start after today is refused.
#[post("/api/hours/my")]
pub async fn my_hours(from: NaiveDate, to: NaiveDate) -> Result<MyHoursDto, ServerFnError> {
    use crate::server::{app_state, auth, hours as logic, staff};
    let user = auth::current_user().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::my_hours(&env, user.person_id, from, to, chrono::Utc::now()).await?)
}
