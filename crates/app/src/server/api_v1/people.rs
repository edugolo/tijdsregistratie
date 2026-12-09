//! `GET /api/v1/people`.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Extension, Path, Query};
use axum::http::StatusCode;
use chrono::{NaiveDate, Utc};
use crypto::{BlindIndexKey, DataKeys};
use domain::{SteeringLink, link_in_force, steering_group_on};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{PgConnection, PgPool};
use store::repo::api_key::{ApiKey, ApiScope};
use store::repo::role::{self, Role};
use store::repo::{RepoError, audit, contract_type, person, settings, site, steering_group};
use uuid::Uuid;

use super::auth::{ApiAuth, ApiState, record_call};
use super::error::{ApiError, ErrorBody};
use crate::server::hours::{PAYROLL_NUMBER_MAX_CHARS, local_date};
use crate::server::staff::{StaffError, validate_name};
use crate::server::steering_groups::{require_open_days, validate_code};

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PeopleQuery {
    /// Only people with a role at this site. Must be a site the key may see.
    pub site: Option<Uuid>,
    /// `true`: only active people, `false`: only deactivated ones. Default: both.
    pub active: Option<bool>,
}

#[derive(Debug, Serialize, PartialEq, utoipa::ToSchema)]
pub struct PersonDto {
    pub id: Uuid,
    /// Display name.
    pub name: String,
    pub active: bool,
    /// Distinct roles: `employee`, `manager`, `hr`, `admin`.
    pub roles: Vec<String>,
    /// Ids of the sites the person has a role at.
    pub sites: Vec<Uuid>,
    /// Whether the person has a registered device (passkey) to clock with.
    pub device_linked: bool,
    /// Code of the person's contract type (lastenboek 6.7), `null` without one. The code stays
    /// when the type is deactivated.
    pub contract_type: Option<String>,
    /// The steering groups (sturingsgroepen) that apply today.
    pub steering_groups: PersonSteeringGroups,
}

/// The steering groups of a person as of today, as codes. The code stays when the group is
/// deactivated.
#[derive(Debug, Serialize, PartialEq, utoipa::ToSchema)]
pub struct PersonSteeringGroups {
    /// The person's own default: for sites without a group of their own and for days without a
    /// registration. `null` is none.
    pub default: Option<String>,
    /// One entry per site the person has a role at (a restricted key: its own sites), with the
    /// group that applies there today: the site's own, else the default, else `null`.
    pub sites: Vec<SiteSteeringGroup>,
}

#[derive(Debug, Serialize, PartialEq, utoipa::ToSchema)]
pub struct SiteSteeringGroup {
    pub site_id: Uuid,
    pub code: Option<String>,
}

/// List people.
///
/// A key restricted to sites sees employees of those sites only, and of each person only the
/// roles and sites within the key's sites (organisation-wide roles are not shown). An
/// unrestricted key sees everyone, including organisation-wide roles.
#[utoipa::path(
    get,
    path = "/api/v1/people",
    tag = "people",
    params(PeopleQuery),
    security(("bearer" = ["people:read"])),
    responses(
        (status = 200, description = "People, sorted by name", body = Vec<PersonDto>),
        (status = 400, description = "Invalid query", body = ErrorBody),
        (status = 401, description = "Missing, unknown, revoked or expired key", body = ErrorBody),
        (status = 403, description = "Scope missing or site not allowed for this key", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
    )
)]
pub async fn list_people(
    auth: ApiAuth,
    Extension(state): Extension<ApiState>,
    query: Result<Query<PeopleQuery>, QueryRejection>,
) -> Result<Json<Vec<PersonDto>>, ApiError> {
    auth.require(ApiScope::PeopleRead)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequest)?;
    Ok(Json(
        people(&state.app.pool, &state.app.keys, &auth.0, &query).await?,
    ))
}

pub async fn people(
    pool: &PgPool,
    keys: &DataKeys,
    key: &ApiKey,
    query: &PeopleQuery,
) -> Result<Vec<PersonDto>, ApiError> {
    let sites = match (query.site, &key.site_ids) {
        (Some(site), _) if !key.allows_site(site) => return Err(ApiError::Forbidden),
        (Some(site), _) => Some(vec![site]),
        (None, restriction) => restriction.clone(),
    };
    let found = match &sites {
        Some(sites) => person::list_people_for_sites(pool, keys, sites).await,
        None => person::list_all_people(pool, keys).await,
    }
    .map_err(ApiError::from)?;
    let found: Vec<_> = found
        .into_iter()
        .filter(|p| query.active.is_none_or(|active| p.active == active))
        .collect();
    dtos(pool, found, key.site_ids.as_deref()).await
}

/// The API form of `found`, in the same order. With `restrict`, only roles at those sites count.
async fn dtos(
    pool: &PgPool,
    found: Vec<person::Person>,
    restrict: Option<&[Uuid]>,
) -> Result<Vec<PersonDto>, ApiError> {
    let ids: Vec<Uuid> = found.iter().map(|p| p.id).collect();

    let assignments: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT person_id, role, site_id FROM role_assignment \
         WHERE person_id = ANY($1) ORDER BY created_at, id",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(store::repo::RepoError::from)?;
    let linked: HashSet<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT person_id FROM passkey WHERE person_id = ANY($1) AND revoked_at IS NULL",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(store::repo::RepoError::from)?
    .into_iter()
    .collect();
    let contract_types = contract_type::codes_for(pool, &ids).await?;
    let today = local_date(settings::get_settings(pool).await?.timezone, Utc::now());
    let codes: HashMap<Uuid, String> = steering_group::list(pool, false)
        .await?
        .into_iter()
        .map(|g| (g.id, g.code))
        .collect();
    let mut links = steering_group::links_of(pool, &ids).await?;

    let mut roles: HashMap<Uuid, Vec<String>> = HashMap::new();
    let mut person_sites: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (person, role, site) in assignments {
        if restrict.is_some_and(|allowed| !site.is_some_and(|s| allowed.contains(&s))) {
            continue;
        }
        let list = roles.entry(person).or_default();
        if !list.contains(&role) {
            list.push(role);
        }
        if let Some(site) = site {
            let list = person_sites.entry(person).or_default();
            if !list.contains(&site) {
                list.push(site);
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|p| {
            let sites = person_sites.remove(&p.id).unwrap_or_default();
            let person_links = links.remove(&p.id).unwrap_or_default();
            PersonDto {
                roles: roles.remove(&p.id).unwrap_or_default(),
                steering_groups: steering_groups_of(&person_links, &sites, today, &codes),
                sites,
                device_linked: linked.contains(&p.id),
                contract_type: contract_types.get(&p.id).cloned(),
                id: p.id,
                name: p.display_name,
                active: p.active,
            }
        })
        .collect())
}

/// The codes that apply on `today`: the default and for each of `sites` the group at that site.
fn steering_groups_of(
    links: &[SteeringLink],
    sites: &[Uuid],
    today: NaiveDate,
    codes: &HashMap<Uuid, String>,
) -> PersonSteeringGroups {
    let code_on = |site| steering_group_on(links, today, site).and_then(|g| codes.get(&g).cloned());
    PersonSteeringGroups {
        default: code_on(None),
        sites: sites
            .iter()
            .map(|s| SiteSteeringGroup {
                site_id: *s,
                code: code_on(Some(*s)),
            })
            .collect(),
    }
}

/// The only role an API key may give. Managers, HR and admins are never set through the API: a
/// leaked or misused key must not be able to create someone who can validate hours, correct them
/// or manage others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum WritableRole {
    Employee,
}

/// Longest `external_id`, in characters.
const EXTERNAL_ID_MAX_CHARS: usize = PAYROLL_NUMBER_MAX_CHARS;

/// `external_id`: 1 to 20 characters from `A-Z a-z 0-9 . _ / -`, not starting with `=`, `+`, `-`
/// or `@` (spreadsheet formula characters: the number ends up in exports).
pub fn validate_external_id(value: &str) -> Result<String, ApiError> {
    let ok = (1..=EXTERNAL_ID_MAX_CHARS).contains(&value.chars().count())
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
        && !value.starts_with(['=', '+', '-', '@']);
    ok.then(|| value.to_string())
        .ok_or(ApiError::InvalidRequest)
}

/// The desired state of a person, identified by payroll number.
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PersonUpsert {
    /// Display name, 1 to 100 characters.
    pub name: String,
    /// Always `employee`, at every site in `site_ids`.
    pub role: WritableRole,
    /// Sites the person works at: at least one, active sites only. The person's employee roles
    /// are made to match exactly.
    pub site_ids: Vec<Uuid>,
    /// `false` deactivates the person (sessions end immediately).
    pub active: bool,
    /// The person's default steering group by code: for sites without a group of their own and
    /// for days without a registration. `null` clears it; absent leaves it as it is. A change
    /// starts today. An unknown or deactivated code is refused (400).
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable = true)]
    pub steering_group: Option<Option<String>>,
    /// Steering groups per site: site id to code. A `null` code means "as the default". Only
    /// sites in `site_ids`; sites that are absent stay as they are. A change starts today.
    #[serde(default)]
    #[schema(value_type = Option<std::collections::BTreeMap<String, Option<String>>>)]
    pub site_steering_groups: Option<std::collections::BTreeMap<Uuid, Option<String>>>,
}

/// Tells a field that is present as `null` from one that is absent (which `default` makes `None`).
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// The steering group changes of an upsert, validated: the person's default, and the group per
/// site (`None`: as the default).
struct SteeringChanges {
    default: Option<Option<String>>,
    sites: Vec<(Uuid, Option<String>)>,
}

/// Reads the requested steering group changes. Every site must be one the person is given.
fn steering_changes(body: &PersonUpsert, sites: &[Uuid]) -> Result<SteeringChanges, ApiError> {
    let code = |c: &Option<String>| -> Result<Option<String>, ApiError> {
        c.as_deref()
            .map(|c| validate_code(c).map_err(|_| ApiError::InvalidRequest))
            .transpose()
    };
    let default = body.steering_group.as_ref().map(code).transpose()?;
    let mut per_site = Vec::new();
    for (site, wanted) in body.site_steering_groups.iter().flatten() {
        if !sites.contains(site) {
            return Err(ApiError::InvalidRequest);
        }
        per_site.push((*site, code(wanted)?));
    }
    Ok(SteeringChanges {
        default,
        sites: per_site,
    })
}

/// Makes the link at `site` (`None`: the default) start today as `code` says, when that differs
/// from what is in force. An unknown or deactivated code is refused, except when it is the one
/// the person already has. Returns whether a link was written.
async fn set_steering_link(
    conn: &mut PgConnection,
    person_id: Uuid,
    site: Option<Uuid>,
    code: Option<&str>,
    links: &[SteeringLink],
    today: NaiveDate,
) -> Result<bool, ApiError> {
    let wanted = match code {
        Some(code) => Some(
            steering_group::find_by_code(&mut *conn, code)
                .await?
                .ok_or(ApiError::InvalidRequest)?
                .id,
        ),
        None => None,
    };
    let current = link_in_force(links, today, site).and_then(|l| l.group_id);
    if current == wanted {
        return Ok(false);
    }
    if let Some(id) = wanted {
        let group = steering_group::get_for_share(&mut *conn, id)
            .await?
            .ok_or(ApiError::InvalidRequest)?;
        if !group.active {
            return Err(ApiError::InvalidRequest);
        }
    }
    steering_group::set_link(&mut *conn, person_id, site, wanted, today, None).await?;
    Ok(true)
}

#[derive(Debug)]
pub struct Upserted {
    pub created: bool,
    pub person: PersonDto,
}

/// The route pattern of [`put_person`], as recorded in the audit row of a call.
const PUT_ROUTE: &str = "/api/v1/people/{external_id}";

/// Create or update the employee with payroll number `external_id`. An existing person can only
/// be changed when they have role assignments, all of them `employee` at sites the key may use:
/// anyone else (no roles, manager, HR, admin, someone who also works elsewhere) is refused with
/// the same `conflict` answer, so a restricted key learns nothing about people outside its
/// sites. Changes are audited with field names only; the `api.call` audit row is written in the
/// same transaction, so a change is never committed without it.
pub async fn upsert_person(
    pool: &PgPool,
    keys: &DataKeys,
    blind: &BlindIndexKey,
    key: &ApiKey,
    external_id: &str,
    body: &PersonUpsert,
) -> Result<Upserted, ApiError> {
    let external_id = validate_external_id(external_id)?;
    let name = validate_name(&body.name).map_err(|_| ApiError::InvalidRequest)?;
    let mut sites = body.site_ids.clone();
    sites.sort();
    sites.dedup();
    if sites.is_empty() {
        return Err(ApiError::InvalidRequest);
    }
    if !sites.iter().all(|s| key.allows_site(*s)) {
        return Err(ApiError::Forbidden);
    }
    let steering = steering_changes(body, &sites)?;
    let api_key = format!("api_key:{}", key.id);

    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    for id in &sites {
        let found = site::get_site_for_share(&mut tx, keys, *id)
            .await?
            .filter(|s| s.active);
        if found.is_none() {
            return Err(ApiError::InvalidRequest);
        }
    }
    let existing = person::find_by_payroll_number(&mut *tx, blind, &external_id).await?;
    let (id, created, mut changed) = match existing {
        None => {
            let p = person::create_person(&mut *tx, keys, blind, &name, None).await?;
            if !person::set_payroll_number(&mut *tx, keys, blind, p.id, Some(&external_id)).await? {
                return Err(ApiError::Conflict);
            }
            let fields = ["display_name", "payroll_number", "role", "site_id"];
            (p.id, true, fields.map(String::from).to_vec())
        }
        Some(id) => {
            let current = role::roles_of(&mut *tx, id).await?;
            let manageable = !current.is_empty()
                && current.iter().all(|r| {
                    r.role == Role::Employee && r.site_id.is_some_and(|s| key.allows_site(s))
                });
            if !manageable {
                return Err(ApiError::Conflict);
            }
            let p = person::get_person(&mut *tx, keys, id)
                .await?
                .ok_or(ApiError::Conflict)?;
            let mut changed = Vec::new();
            if p.display_name != name {
                person::rename(&mut *tx, keys, blind, id, &name).await?;
                changed.push("display_name".to_string());
            }
            if p.active != body.active {
                person::set_active(&mut *tx, id, body.active).await?;
                changed.push("active".to_string());
            }
            let mut roles_changed = false;
            for r in current
                .iter()
                .filter(|r| !r.site_id.is_some_and(|s| sites.contains(&s)))
            {
                role::revoke(&mut *tx, id, r.role, r.site_id).await?;
                roles_changed = true;
            }
            for s in &sites {
                if !current.iter().any(|r| r.site_id == Some(*s)) {
                    role::assign(&mut *tx, id, Role::Employee, Some(*s), None).await?;
                    roles_changed = true;
                }
            }
            if roles_changed {
                changed.push("role".to_string());
                changed.push("site_id".to_string());
            }
            (id, false, changed)
        }
    };
    if created {
        for s in &sites {
            role::assign(&mut *tx, id, Role::Employee, Some(*s), None).await?;
        }
        if !body.active {
            person::set_active(&mut *tx, id, false).await?;
        }
    }
    if steering.default.is_some() || !steering.sites.is_empty() {
        let tz = settings::get_settings(pool).await?.timezone;
        let today = local_date(tz, Utc::now());
        // Same locks and check as the staff screen: a link that starts today still waits for a
        // validation that is committing.
        require_open_days(&mut tx, tz, id, &sites, today, today)
            .await
            .map_err(|e| match e {
                StaffError::Conflict(_) => ApiError::Conflict,
                _ => ApiError::Internal,
            })?;
        let links = steering_group::links_of(&mut *tx, &[id])
            .await?
            .remove(&id)
            .unwrap_or_default();
        let mut places = Vec::new();
        if let Some(code) = &steering.default {
            places.push((None, code.as_deref()));
        }
        places.extend(steering.sites.iter().map(|(s, c)| (Some(*s), c.as_deref())));
        for (site, code) in places {
            if set_steering_link(&mut tx, id, site, code, &links, today).await? {
                changed.push(site.map_or_else(
                    || "steering_group:default".to_string(),
                    |s| format!("steering_group:site:{s}"),
                ));
            }
        }
    }
    if !changed.is_empty() {
        changed.push(api_key);
        let fields: Vec<&str> = changed.iter().map(String::as_str).collect();
        let action = if created {
            "person.created"
        } else {
            "person.updated"
        };
        audit::record(&mut *tx, None, action, "person", Some(id), &fields).await?;
    }
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    record_call(&mut *tx, key.id, PUT_ROUTE, status.as_u16()).await?;
    tx.commit().await.map_err(RepoError::from)?;

    let found = person::get_person(pool, keys, id)
        .await?
        .ok_or(ApiError::Internal)?;
    let person = dtos(pool, vec![found], key.site_ids.as_deref())
        .await?
        .pop()
        .ok_or(ApiError::Internal)?;
    Ok(Upserted { created, person })
}

/// Create or update a person by payroll number.
///
/// `external_id` is the person's payroll number. The person is created when no one has it,
/// otherwise updated (`201` or `200`). Only the role `employee` can be set. An existing person
/// is only changed when they are an employee at sites the key may use and have no other role;
/// managers, HR, admins, people without roles and people who also work at other sites are
/// refused with `409`, the same answer for every such case. This includes deactivating and
/// reactivating: the API only touches the employees it may manage.
#[utoipa::path(
    put,
    path = "/api/v1/people/{external_id}",
    tag = "people",
    params(("external_id" = String, Path, description = "Payroll number: 1 to 20 characters from A-Z a-z 0-9 . _ / -, not starting with = + - or @")),
    request_body = PersonUpsert,
    security(("bearer" = ["people:write"])),
    responses(
        (status = 200, description = "The updated person", body = PersonDto),
        (status = 201, description = "The created person", body = PersonDto),
        (status = 400, description = "Invalid body, payroll number or site", body = ErrorBody),
        (status = 401, description = "Missing, unknown, revoked or expired key", body = ErrorBody),
        (status = 403, description = "Scope missing or a requested site not allowed for this key", body = ErrorBody),
        (status = 409, description = "The payroll number belongs to someone this key may not change, or was taken in the meantime", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
    )
)]
pub async fn put_person(
    auth: ApiAuth,
    Extension(state): Extension<ApiState>,
    Path(external_id): Path<String>,
    body: Result<Json<PersonUpsert>, JsonRejection>,
) -> Result<(StatusCode, Json<PersonDto>), ApiError> {
    auth.require(ApiScope::PeopleWrite)?;
    let Json(body) = body.map_err(|_| ApiError::InvalidRequest)?;
    let done = upsert_person(
        &state.app.pool,
        &state.app.keys,
        &state.app.blind,
        &auth.0,
        &external_id,
        &body,
    )
    .await?;
    let status = if done.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(done.person)))
}
