//! `GET /api/v1/steering-groups`: the steering groups (sturingsgroepen) of the organisation.
//!
//! They are organisation configuration without personal data, so any key with `people:read` may
//! list them, also a key restricted to sites.

use axum::Json;
use axum::extract::Extension;
use serde::Serialize;
use sqlx::PgPool;
use store::repo::api_key::ApiScope;
use store::repo::steering_group;

use super::auth::{ApiAuth, ApiState};
use super::error::{ApiError, ErrorBody};

/// A steering group: which school the hours of a day belong to for the payroll processing.
#[derive(Debug, Serialize, PartialEq, Eq, utoipa::ToSchema)]
pub struct SteeringGroupDto {
    pub id: uuid::Uuid,
    /// 1 to 20 letters, digits or `-`, unique without regard to case. What `people` and the
    /// export hand out.
    pub code: String,
    pub name: String,
    /// A deactivated group stays on the people who have it but cannot be given any more.
    pub active: bool,
}

pub async fn groups(pool: &PgPool) -> Result<Vec<SteeringGroupDto>, ApiError> {
    Ok(steering_group::list(pool, false)
        .await?
        .into_iter()
        .map(|g| SteeringGroupDto {
            id: g.id,
            code: g.code,
            name: g.name,
            active: g.active,
        })
        .collect())
}

/// List steering groups.
///
/// Sorted by code, deactivated ones included.
#[utoipa::path(
    get,
    path = "/api/v1/steering-groups",
    tag = "people",
    security(("bearer" = ["people:read"])),
    responses(
        (status = 200, description = "Steering groups, sorted by code", body = Vec<SteeringGroupDto>),
        (status = 401, description = "Missing, unknown, revoked or expired key", body = ErrorBody),
        (status = 403, description = "Scope missing", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
    )
)]
pub async fn list_steering_groups(
    auth: ApiAuth,
    Extension(state): Extension<ApiState>,
) -> Result<Json<Vec<SteeringGroupDto>>, ApiError> {
    auth.require(ApiScope::PeopleRead)?;
    Ok(Json(groups(&state.app.pool).await?))
}
