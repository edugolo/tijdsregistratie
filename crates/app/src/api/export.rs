//! Server functions for payroll export: profiles, preview, file download and history. HR and
//! admins only; creating, editing and deactivating custom profiles is admin only. Dates are local
//! dates, timestamps unix milliseconds. The logic lives in `crate::server::export`.

use chrono::NaiveDate;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Which minutes the `amount` field of a profile uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum TimeBasisDto {
    /// Worked (registered) minutes.
    Registered,
    /// Contract minutes.
    Contract,
}

/// A shipped or custom export profile. `key` is what the other functions take as `profile`: the
/// id of a shipped profile (`generic-csv`) or the uuid of a custom one.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ExportProfileDto {
    pub key: String,
    pub name: String,
    pub description: String,
    /// `csv` or `xlsx`.
    pub format: String,
    pub shipped: bool,
    pub active: bool,
    /// The profile source, to show, copy or edit.
    pub toml: String,
}

/// One thing wrong with a profile, as the server reports it (details of a 400). Mirrors
/// `export::ProfileProblem` on the wire; the client has no access to that crate.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ProfileProblemDto {
    UnsupportedVersion {
        found: u32,
        expected: u32,
    },
    EmptyName,
    NoColumns,
    BadSeparator {
        found: String,
    },
    BadDecimalSeparator {
        found: String,
    },
    SeparatorsEqual,
    EncodingOnlyCsv,
    BomOnlyUtf8,
    BadSheetName {
        found: String,
    },
    /// `column` counts from 1.
    FieldNotPerPeriod {
        column: usize,
        header: String,
        field: String,
    },
    BadDatePattern {
        field: String,
        pattern: String,
    },
    BadTimePattern {
        field: String,
        pattern: String,
    },
    BadDurationFormat {
        field: String,
        format: String,
    },
    FormatNotAllowed {
        field: String,
        format: String,
    },
    CodeColumnNeedsWorked,
    EmptyCodeMapping,
    Parse {
        detail: String,
    },
    MissingCode {
        kind: String,
    },
    Unencodable {
        encoding: String,
    },
    Format {
        detail: String,
    },
}

/// A site whose validation does not cover the whole period: `from..=to` is a stretch without an
/// active validation.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct UnvalidatedPeriodDto {
    pub site_id: Uuid,
    pub site_name: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
}

/// A person with hours in the period but no payroll number.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct MissingPayrollDto {
    pub person_id: Uuid,
    pub name: String,
}

/// A person with days in the export that belong to no steering group.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct MissingSteeringGroupDto {
    pub person_id: Uuid,
    pub name: String,
}

/// A steering group to choose for an export per steering group.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ExportSteeringGroupDto {
    pub id: Uuid,
    pub code: String,
    pub name: String,
}

/// A person whose data (name, payroll number or a cost centre) holds a character that the
/// profile's file encoding (windows-1252) cannot represent. HR fixes the data and tries again.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct UnencodablePersonDto {
    pub person_id: Uuid,
    pub name: String,
}

/// Why an export cannot be produced yet. All lists empty: nothing blocks it.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct ExportProblemsDto {
    pub unvalidated: Vec<UnvalidatedPeriodDto>,
    pub missing_payroll: Vec<MissingPayrollDto>,
    #[serde(default)]
    pub unencodable: Vec<UnencodablePersonDto>,
    /// People with days that belong to no steering group, where the export needs one: when it is
    /// per steering group, or the profile has a steering group column (and the organisation uses
    /// steering groups).
    #[serde(default)]
    pub missing_steering_group: Vec<MissingSteeringGroupDto>,
}

impl ExportProblemsDto {
    pub fn is_empty(&self) -> bool {
        self.unvalidated.is_empty()
            && self.missing_payroll.is_empty()
            && self.unencodable.is_empty()
            && self.missing_steering_group.is_empty()
    }
}

/// The first rows of an export as the profile formats them. With `problems` the rows are empty.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ExportPreviewDto {
    pub columns: Vec<String>,
    /// At most 20 rows.
    pub first_rows: Vec<Vec<String>>,
    /// Number of rows of the whole export (of the neutral input when there are problems).
    pub row_count: u32,
    pub problems: ExportProblemsDto,
    /// First day of the period that is left out because only days before today (in the
    /// organisation time zone) are exported. `None` when the whole period is in the past.
    #[serde(default)]
    pub excluded_from: Option<NaiveDate>,
    /// Days in the export that belong to no steering group (zero when the organisation has none).
    /// A note, not a problem: the days are exported without a group.
    #[serde(default)]
    pub unassigned_count: u32,
}

/// A produced export. The batch is recorded; the file is not stored on the server.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ExportFileDto {
    pub filename: String,
    pub content_type: String,
    pub bytes_base64: String,
    /// Lower-case hex SHA-256 of the decoded bytes.
    pub sha256: String,
    pub batch_id: Uuid,
}

/// A recorded export, newest first in the history.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ExportBatchDto {
    pub id: Uuid,
    pub profile_key: String,
    /// `None` when the profile no longer exists.
    pub profile_name: Option<String>,
    pub period_from: NaiveDate,
    pub period_to: NaiveDate,
    pub site_ids: Vec<Uuid>,
    /// The steering groups of an export per steering group; empty for an export per site.
    #[serde(default)]
    pub steering_group_ids: Vec<Uuid>,
    /// Their codes, sorted (a group that was deleted since is missing).
    #[serde(default)]
    pub steering_group_codes: Vec<String>,
    pub time_basis: TimeBasisDto,
    pub row_count: u32,
    pub sha256: String,
    /// `None` for an export made through the API.
    pub created_by_name: Option<String>,
    pub via_api: bool,
    pub created_at_ms: i64,
    /// Set when an admin reopened the period afterwards: the hours may differ from this export.
    pub superseded: Option<SupersededDto>,
}

/// An export that was superseded: an admin reopened its period.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SupersededDto {
    pub at_ms: i64,
    pub by_name: Option<String>,
    /// Free text an admin typed. Show it apart from the text around it. `None` when it cannot
    /// be read any more (an old key version was removed).
    pub reason: Option<String>,
}

/// Shipped profiles and custom ones. HR sees active custom profiles only; admins all.
#[post("/api/export/profiles")]
pub async fn export_profiles() -> Result<Vec<ExportProfileDto>, ServerFnError> {
    use crate::server::{app_state, auth, export as logic};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(logic::list_profiles(&state.pool, &scope).await?)
}

/// HR and admins. `site_ids` empty: all sites with employees; or give `steering_group_ids` to
/// export the days of those steering groups (400 together with sites). `time_basis` `None`: the
/// profile's own. At most 366 days; days from today on are never included (`excluded_from`). Problems are
/// part of the answer, not an error. 429 when other exports are being generated.
#[post("/api/export/preview")]
pub async fn export_preview(
    profile: String,
    from: NaiveDate,
    to: NaiveDate,
    site_ids: Vec<Uuid>,
    steering_group_ids: Vec<Uuid>,
    time_basis: Option<TimeBasisDto>,
) -> Result<ExportPreviewDto, ServerFnError> {
    use crate::server::{app_state, auth, export as logic, staff};
    let scope = auth::require_staff().await?;
    let _slot = logic::export_slot()?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    let sel = logic::Selection {
        from,
        to,
        site_ids: &site_ids,
        steering_group_ids: &steering_group_ids,
        basis: time_basis,
    };
    Ok(logic::preview(&env, &scope, &profile, &sel, chrono::Utc::now()).await?)
}

/// HR and admins. Produces the file and records the batch. 409 (details: the problems) when a
/// site is not validated for the whole period, someone has no payroll number or a value cannot
/// be encoded; 413 when the export has too many rows; 429 when other exports are being generated.
#[post("/api/export/file")]
pub async fn export_file(
    profile: String,
    from: NaiveDate,
    to: NaiveDate,
    site_ids: Vec<Uuid>,
    steering_group_ids: Vec<Uuid>,
    time_basis: Option<TimeBasisDto>,
) -> Result<ExportFileDto, ServerFnError> {
    use crate::server::{app_state, auth, export as logic, staff};
    let scope = auth::require_staff().await?;
    let _slot = logic::export_slot()?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    let sel = logic::Selection {
        from,
        to,
        site_ids: &site_ids,
        steering_group_ids: &steering_group_ids,
        basis: time_basis,
    };
    Ok(logic::file(&env, &scope, &profile, &sel, chrono::Utc::now()).await?)
}

/// HR and admins. The steering groups an export can be made for, by code. Empty when the
/// organisation has none.
#[post("/api/export/steering-groups")]
pub async fn export_steering_groups() -> Result<Vec<ExportSteeringGroupDto>, ServerFnError> {
    use crate::server::{app_state, auth, export as logic};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    Ok(logic::list_steering_groups(&state.pool, &scope).await?)
}

/// HR and admins. The recorded exports, newest first (`limit` 1 to 200).
#[post("/api/export/history")]
pub async fn export_history(limit: u32) -> Result<Vec<ExportBatchDto>, ServerFnError> {
    use crate::server::{app_state, auth, export as logic, staff};
    let scope = auth::require_staff().await?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::history(&env, &scope, limit).await?)
}

/// HR and admins. Regenerates a recorded export and tells whether it gives the same checksum
/// (false when the profile was edited, a period was reopened or the data changed).
#[post("/api/export/verify")]
pub async fn export_verify(batch_id: Uuid) -> Result<bool, ServerFnError> {
    use crate::server::{app_state, auth, export as logic, staff};
    let scope = auth::require_staff().await?;
    let _slot = logic::export_slot()?;
    let state = app_state().await?;
    let env = staff::StaffEnv::new(&state);
    Ok(logic::verify(&env, &scope, batch_id, chrono::Utc::now()).await?)
}

/// Admins only. `id` `None` creates a custom profile (to copy a shipped one, pass its `toml`),
/// `Some` replaces name and TOML. The TOML is validated; 400 with the problems in `details`.
#[post("/api/export/profiles/save")]
pub async fn save_custom_profile(
    id: Option<Uuid>,
    name: String,
    toml: String,
) -> Result<ExportProfileDto, ServerFnError> {
    use crate::server::{app_state, auth, export as logic};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(logic::save_profile(&state.pool, &scope, id, &name, &toml).await?)
}

/// Admins only. A deactivated profile can no longer be used for exports.
#[post("/api/export/profiles/deactivate")]
pub async fn deactivate_profile(id: Uuid) -> Result<(), ServerFnError> {
    use crate::server::{app_state, auth, export as logic};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(logic::deactivate_profile(&state.pool, &scope, id).await?)
}
