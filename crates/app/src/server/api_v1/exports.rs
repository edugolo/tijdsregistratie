//! `GET /api/v1/exports/{profile}`: the payroll export file of validated days.

use std::sync::LazyLock;
use std::time::Instant;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Extension, Path, Query};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use store::repo::api_key::{ApiKey, ApiScope};
use store::repo::steering_group;
use uuid::Uuid;

use super::auth::{ApiAuth, ApiState};
use super::error::{ApiError, ErrorBody};
use crate::api::export::TimeBasisDto;
use crate::server::AppState;
use crate::server::auth::http::RateLimiter;
use crate::server::export::{
    Actor, ExportError, Produced, Selection, export_slot, produce, resolve_profile,
    resolve_selection,
};
use crate::server::staff::StaffEnv;

/// Exports per minute and key. Generating one is heavy, so this is far below the general limit
/// of the API.
pub const EXPORTS_PER_MINUTE: u32 = 10;

static EXPORT_LIMITER: LazyLock<RateLimiter> =
    LazyLock::new(|| RateLimiter::new(EXPORTS_PER_MINUTE));

const SHA256_HEADER: HeaderName = HeaderName::from_static("x-export-sha256");
const BATCH_HEADER: HeaderName = HeaderName::from_static("x-export-batch");

/// Which minutes the profile's `amount` field uses.
#[derive(Debug, Clone, Copy, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum BasisParam {
    /// Worked minutes.
    Registered,
    /// Contract minutes.
    Contract,
}

impl From<BasisParam> for TimeBasisDto {
    fn from(b: BasisParam) -> Self {
        match b {
            BasisParam::Registered => TimeBasisDto::Registered,
            BasisParam::Contract => TimeBasisDto::Contract,
        }
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ExportQuery {
    /// First day, `YYYY-MM-DD`.
    pub from: NaiveDate,
    /// Last day, inclusive. At most 366 days after `from`.
    pub to: NaiveDate,
    /// Only this site. Default: every site with employees that the key may see.
    pub site: Option<Uuid>,
    /// Time basis of the profile's `amount` field. Default: the profile's own.
    pub basis: Option<BasisParam>,
    /// Export the days of these steering groups instead of the people of sites: codes, separated
    /// by commas. Not together with `site`, and not for a key restricted to sites (`403`).
    pub steering_groups: Option<String>,
}

/// The most steering groups one export may name.
const MAX_STEERING_GROUPS: usize = 50;

/// The ids of the steering groups named by `codes` (comma separated); an unknown code or no code
/// at all is invalid.
async fn steering_group_ids(state: &AppState, codes: &str) -> Result<Vec<Uuid>, ApiError> {
    let codes: Vec<&str> = codes.split(',').map(str::trim).collect();
    if codes.is_empty() || codes.len() > MAX_STEERING_GROUPS || codes.contains(&"") {
        return Err(ExportError::Invalid("steering_groups").into());
    }
    let mut lower: Vec<String> = codes.iter().map(|c| c.to_lowercase()).collect();
    lower.sort();
    lower.dedup();
    let found = steering_group::find_by_codes(&state.pool, &lower)
        .await
        .map_err(ExportError::from)?;
    if found.len() != lower.len() {
        return Err(ExportError::Invalid("steering_groups").into());
    }
    Ok(found.into_iter().map(|g| g.id).collect())
}

/// The export of `profile` for the days in `[from, to]`, as a file download. Records an export
/// batch (visible to HR and admins in the history, marked as made through the API).
pub async fn export(
    state: &AppState,
    key: &ApiKey,
    profile: &str,
    query: &ExportQuery,
    now: DateTime<Utc>,
) -> Result<Produced, ApiError> {
    let profile = resolve_profile(&state.pool, profile, false).await?;
    let requested: Vec<Uuid> = query.site.into_iter().collect();
    let groups = match &query.steering_groups {
        Some(codes) => steering_group_ids(state, codes).await?,
        None => Vec::new(),
    };
    let (sites, groups) =
        resolve_selection(&state.pool, &requested, &groups, key.site_ids.as_deref()).await?;
    let sel = Selection {
        from: query.from,
        to: query.to,
        site_ids: &sites,
        steering_group_ids: &groups,
        basis: query.basis.map(TimeBasisDto::from),
    };
    Ok(produce(
        &StaffEnv::new(state),
        Actor::ApiKey(key.id),
        &profile,
        &sel,
        now,
    )
    .await?)
}

/// Download a payroll export.
///
/// `profile` is the id of a shipped profile (`generic-csv`, `generic-xlsx`) or
/// the uuid of an active custom profile. Only days before today (organisation time zone) are
/// exported: later days are left out, and a period that ends today or later is cut off at
/// yesterday (the batch records the cut period). Days must be in a validated period of the site
/// where they were worked, and everyone with hours needs a payroll number and values the file
/// encoding can hold: otherwise nothing is produced (`409`; `GET /api/v1/periods` shows what is
/// not validated). Text cells that a spreadsheet could read as a formula (starting with `=`, `+`,
/// `-`, `@`, tab or carriage return) get a leading `'` in CSV files. At most 200 000 rows per
/// export (`400` otherwise), 10 exports per minute per key and 2 exports at a time on the server
/// (`429`). The same inputs give the same bytes and checksum.
///
/// With `steering_groups` (codes, comma separated) the export holds the days that belong to those
/// steering groups, whichever site they were worked at: each such day must be validated at the
/// site where it started, and every person with a day in the period that belongs to no steering
/// group blocks it (`409`). Only keys that are not restricted to sites may do this.
#[utoipa::path(
    get,
    path = "/api/v1/exports/{profile}",
    tag = "export",
    params(("profile" = String, Path, description = "Shipped profile id or custom profile uuid"), ExportQuery),
    security(("bearer" = ["export:read"])),
    responses(
        (
            status = 200,
            description = "The export file",
            content(
                (String = "text/csv"),
                (String = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
            ),
            headers(
                ("Content-Disposition" = String, description = "attachment with the file name"),
                ("X-Export-Sha256" = String, description = "SHA-256 of the file, hex"),
                ("X-Export-Batch" = String, description = "Id of the recorded export batch"),
            )
        ),
        (status = 400, description = "Invalid query, range, a period with no past days, or more than 200 000 rows", body = ErrorBody),
        (status = 401, description = "Missing, unknown, revoked or expired key", body = ErrorBody),
        (status = 403, description = "Scope missing or site not allowed for this key", body = ErrorBody),
        (status = 404, description = "Unknown or inactive profile or unknown site", body = ErrorBody),
        (status = 409, description = "Not every site is validated for the whole period, someone has no payroll number or a value the file encoding cannot hold, or the profile cannot be applied (`conflict`); an export per steering group without a single row (`empty_export`)", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded (10 exports per minute per key) or the server is busy with other exports", body = ErrorBody),
    )
)]
pub async fn get_export(
    auth: ApiAuth,
    Extension(state): Extension<ApiState>,
    Path(profile): Path<String>,
    query: Result<Query<ExportQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    auth.require(ApiScope::ExportRead)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequest)?;
    if !EXPORT_LIMITER.allow(&auth.0.id.to_string(), Instant::now()) {
        return Err(ApiError::RateLimited);
    }
    let _slot = export_slot()?;
    let produced = export(&state.app, &auth.0, &profile, &query, Utc::now()).await?;
    let header = |value: &str| HeaderValue::from_str(value).map_err(|_| ApiError::Internal);
    let mut res = (StatusCode::OK, produced.output.bytes).into_response();
    let headers = res.headers_mut();
    headers.insert(CONTENT_TYPE, header(produced.output.content_type)?);
    headers.insert(
        CONTENT_DISPOSITION,
        header(&format!("attachment; filename=\"{}\"", produced.filename))?,
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(SHA256_HEADER, header(&produced.output.sha256)?);
    headers.insert(BATCH_HEADER, header(&produced.batch.id.to_string())?);
    Ok(res)
}
