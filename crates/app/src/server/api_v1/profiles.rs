//! `/api/v1/export-profiles`: list the payroll export profiles and create or update custom ones.
//!
//! Profiles are organisation-wide and hold no personal data, so any key with `export:read` may
//! list them, also a key restricted to sites. Writing needs `export-profiles:write` and an
//! unrestricted key (the admin screen is admin only and organisation-wide as well). Limits and
//! validation are those of the staff app; the audit rows are the same, without a staff actor.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use store::repo::api_key::{ApiKey, ApiScope};
use utoipa::ToSchema;
use uuid::Uuid;

use super::auth::{ApiAuth, ApiState, record_call};
use super::error::{ApiError, ErrorBody};
use crate::server::export::{
    ExportError, ResolvedProfile, check_profile_input, custom, resolved_profiles, write_profile,
};

const POST_ROUTE: &str = "/api/v1/export-profiles";
const PUT_ROUTE: &str = "/api/v1/export-profiles/{id}";

/// A shipped or custom export profile.
#[derive(Debug, Serialize, PartialEq, Eq, ToSchema)]
pub struct ProfileDto {
    /// Id of a shipped profile (`generic-csv`) or the uuid of a custom one. This is what
    /// `GET /api/v1/exports/{profile}` takes.
    pub key: String,
    pub name: String,
    pub description: String,
    /// `csv` or `xlsx`.
    pub format: String,
    /// Shipped profiles cannot be changed.
    pub shipped: bool,
    /// Deactivated custom profiles cannot be used for exports.
    pub active: bool,
}

impl From<&ResolvedProfile> for ProfileDto {
    fn from(p: &ResolvedProfile) -> Self {
        Self {
            key: p.key.clone(),
            name: p.name.clone(),
            description: p.profile.description.clone(),
            format: p.format_name().to_string(),
            shipped: p.shipped,
            active: p.active,
        }
    }
}

/// Body of `POST` and `PUT`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ProfileBody {
    /// 1 to 100 characters, no control characters.
    pub name: String,
    /// The profile source (TOML), at most 65 536 bytes. See `docs/export-profiles.md`.
    pub toml: String,
}

/// Answer of a profile that does not validate.
#[derive(Serialize, ToSchema)]
pub struct InvalidProfileBody {
    /// Always `invalid_request`.
    #[schema(example = "invalid_request")]
    pub error: String,
    /// Every problem found: `code` (stable, snake_case), `message` (English) and the values the
    /// problem is about.
    #[schema(value_type = Vec<Object>)]
    pub problems: Vec<serde_json::Value>,
}

/// An [`ApiError`], or a `400` that lists what is wrong with the profile.
#[derive(Debug)]
pub enum ProfileApiError {
    Api(ApiError),
    Problems(Vec<export::ProfileProblem>),
}

impl From<ApiError> for ProfileApiError {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

impl From<ExportError> for ProfileApiError {
    fn from(e: ExportError) -> Self {
        match e {
            ExportError::ProfileInvalid(problems) => Self::Problems(problems),
            e => Self::Api(e.into()),
        }
    }
}

impl From<store::repo::RepoError> for ProfileApiError {
    fn from(e: store::repo::RepoError) -> Self {
        Self::Api(e.into())
    }
}

impl IntoResponse for ProfileApiError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(e) => e.into_response(),
            Self::Problems(problems) => {
                let problems = problems
                    .iter()
                    .map(|p| {
                        let mut value = serde_json::to_value(p).unwrap_or_default();
                        if let Some(map) = value.as_object_mut() {
                            map.insert("message".to_string(), p.to_string().into());
                        }
                        value
                    })
                    .collect();
                let body = InvalidProfileBody {
                    error: ApiError::InvalidRequest.code().to_string(),
                    problems,
                };
                (ApiError::InvalidRequest.status(), Json(body)).into_response()
            }
        }
    }
}

/// Shipped profiles first, then the custom ones, deactivated ones included.
pub async fn list(pool: &PgPool) -> Result<Vec<ProfileDto>, ProfileApiError> {
    let profiles = resolved_profiles(pool, true).await?;
    Ok(profiles.iter().map(ProfileDto::from).collect())
}

/// Creates (`id` `None`) or replaces a custom profile. Audited like the staff app does, plus the
/// `api.call` row, all in one transaction.
pub async fn write(
    pool: &PgPool,
    key: &ApiKey,
    id: Option<Uuid>,
    body: &ProfileBody,
) -> Result<ProfileDto, ProfileApiError> {
    // Profiles are organisation-wide.
    if key.site_ids.is_some() {
        return Err(ApiError::Forbidden.into());
    }
    let name = check_profile_input(&body.name, &body.toml)?;
    let mut tx = pool.begin().await.map_err(ExportError::from)?;
    let stored = write_profile(&mut tx, None, id, name, &body.toml).await?;
    let (route, status) = match id {
        None => (POST_ROUTE, StatusCode::CREATED),
        Some(_) => (PUT_ROUTE, StatusCode::OK),
    };
    record_call(&mut *tx, key.id, route, status.as_u16()).await?;
    tx.commit().await.map_err(ExportError::from)?;
    Ok(ProfileDto::from(&custom(stored)?))
}

/// List export profiles.
///
/// Shipped and custom profiles, including deactivated custom ones (`active` is `false`). The
/// profile source is not part of the list. Profiles hold no personal data, so a key restricted to
/// sites may list them too.
#[utoipa::path(
    get,
    path = "/api/v1/export-profiles",
    tag = "export",
    security(("bearer" = ["export:read"])),
    responses(
        (status = 200, description = "The profiles", body = Vec<ProfileDto>),
        (status = 401, description = "Missing, unknown, revoked or expired key", body = ErrorBody),
        (status = 403, description = "Scope missing", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
    )
)]
pub async fn list_profiles(
    auth: ApiAuth,
    Extension(state): Extension<ApiState>,
) -> Result<Json<Vec<ProfileDto>>, ProfileApiError> {
    auth.require(ApiScope::ExportRead)?;
    Ok(Json(list(&state.app.pool).await?))
}

/// Create a custom export profile.
///
/// The TOML is validated like in the staff app: at most 65 536 bytes and every problem of the
/// profile is reported (`400`, `problems`). Needs a key that is not restricted to sites.
#[utoipa::path(
    post,
    path = "/api/v1/export-profiles",
    tag = "export",
    request_body = ProfileBody,
    security(("bearer" = ["export-profiles:write"])),
    responses(
        (status = 201, description = "The created profile; `key` is its new id", body = ProfileDto),
        (status = 400, description = "Invalid body, name or TOML; an invalid profile lists its `problems`", body = InvalidProfileBody),
        (status = 401, description = "Missing, unknown, revoked or expired key", body = ErrorBody),
        (status = 403, description = "Scope missing, or the key is restricted to sites", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
    )
)]
pub async fn create_profile(
    auth: ApiAuth,
    Extension(state): Extension<ApiState>,
    body: Result<Json<ProfileBody>, JsonRejection>,
) -> Result<(StatusCode, Json<ProfileDto>), ProfileApiError> {
    auth.require(ApiScope::ExportProfilesWrite)?;
    let Json(body) = body.map_err(|_| ApiError::InvalidRequest)?;
    let created = write(&state.app.pool, &auth.0, None, &body).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Replace a custom export profile.
///
/// Replaces name and TOML. Shipped profiles cannot be changed: their keys, like unknown ones,
/// give `404`. Needs a key that is not restricted to sites.
#[utoipa::path(
    put,
    path = "/api/v1/export-profiles/{id}",
    tag = "export",
    params(("id" = String, Path, description = "Uuid of a custom profile")),
    request_body = ProfileBody,
    security(("bearer" = ["export-profiles:write"])),
    responses(
        (status = 200, description = "The updated profile", body = ProfileDto),
        (status = 400, description = "Invalid body, name or TOML; an invalid profile lists its `problems`", body = InvalidProfileBody),
        (status = 401, description = "Missing, unknown, revoked or expired key", body = ErrorBody),
        (status = 403, description = "Scope missing, or the key is restricted to sites", body = ErrorBody),
        (status = 404, description = "Unknown custom profile, or a shipped profile", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
    )
)]
pub async fn put_profile(
    auth: ApiAuth,
    Extension(state): Extension<ApiState>,
    Path(id): Path<String>,
    body: Result<Json<ProfileBody>, JsonRejection>,
) -> Result<Json<ProfileDto>, ProfileApiError> {
    auth.require(ApiScope::ExportProfilesWrite)?;
    // A shipped key is no uuid either.
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::NotFound)?;
    let Json(body) = body.map_err(|_| ApiError::InvalidRequest)?;
    Ok(Json(
        write(&state.app.pool, &auth.0, Some(id), &body).await?,
    ))
}
