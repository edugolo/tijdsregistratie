use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use serde::{Deserialize, Serialize};

/// What a row represents. Absence codes are organisation-defined short strings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ExportKind {
    Worked,
    Absence(String),
}

/// Whether the hours of a person come from clocking or from the contract schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SourceMode {
    Registered,
    Contract,
}

/// One person, one day, one kind (and site). The neutral input of every profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportRow {
    /// Payroll / contract number (the number the payroll provider knows the employee by). Must not be empty.
    pub person_key: String,
    pub person_name: String,
    /// Code of the person's contract type; empty without one.
    pub contract_type: String,
    pub site_code: Option<String>,
    /// Name and cost centre of the group the site belongs to; `None` without a group (or without
    /// a cost centre for the group).
    pub group_name: Option<String>,
    pub group_cost_centre: Option<String>,
    /// Code and name of the steering group the day's hours belong to; `None` without one.
    pub steering_group_code: Option<String>,
    pub steering_group_name: Option<String>,
    pub date: NaiveDate,
    pub start: Option<NaiveTime>,
    pub stop: Option<NaiveTime>,
    pub break_minutes: u32,
    pub worked_minutes: u32,
    pub contract_minutes: u32,
    pub kind: ExportKind,
    pub source_mode: SourceMode,
}

/// The period an export covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportPeriod {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub generated_at: DateTime<Utc>,
    pub organisation: String,
}
