//! Server functions to import and export the organisation file (TOML). Admins only. The logic
//! lives in `crate::server::org_config`.

// The browser build only uses these types once the settings screens call the functions (a later
// step of the configuration work); until then the client side of the DTOs is unused.
#![allow(dead_code)]

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// One entry of a section, by its key or code.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct OrgConfigItemDto {
    /// `site_group`, `site`, `steering_group`, `contract_type`, `time_kind` or `activity`.
    pub section: String,
    pub id: String,
}

/// What an import did, or with `dry_run` would do.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct OrgConfigReportDto {
    pub created: Vec<OrgConfigItemDto>,
    pub updated: Vec<OrgConfigItemDto>,
    pub unchanged: Vec<OrgConfigItemDto>,
    /// In the database, not in the file, in a section the file describes. Never deleted.
    pub not_in_file: Vec<OrgConfigItemDto>,
}

/// One thing wrong with the file.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct OrgConfigProblemDto {
    /// For example `site[2].radius_m`; empty for the file as a whole.
    pub path: String,
    pub message: String,
}

/// Either the problems of the file (nothing was written), or the report.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct OrgConfigImportDto {
    pub dry_run: bool,
    pub problems: Vec<OrgConfigProblemDto>,
    pub report: Option<OrgConfigReportDto>,
}

/// Admins only. The file is at most 256 KiB (400 otherwise). Problems in the file come back in the
/// answer, not as an error; the UI runs a dry run before it applies. 409 with details `name` or
/// `key` when a value clashes with another row.
#[post("/api/admin/org-config/import")]
pub async fn import_org_config(
    toml: String,
    dry_run: bool,
) -> Result<OrgConfigImportDto, ServerFnError> {
    use crate::server::{app_state, auth, org_config, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(org_config::import(&staff::StaffEnv::new(&state), &scope, &toml, dry_run).await?)
}

/// Admins only. The current state as a file. `sections` are table names (`site`, `time_kind`, ...);
/// empty means all of them.
#[post("/api/admin/org-config/export")]
pub async fn export_org_config(sections: Vec<String>) -> Result<String, ServerFnError> {
    use crate::server::{app_state, auth, org_config, staff};
    let scope = auth::require_admin().await?;
    let state = app_state().await?;
    Ok(org_config::export(&staff::StaffEnv::new(&state), &scope, &sections).await?)
}
