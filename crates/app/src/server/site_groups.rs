//! Groups of sites ("Groepen van vestigingen"): a school with several campuses, or a region.
//! Admins manage the groups and the membership of a site; every staff member can filter an
//! overview by a group. The filter is expanded here, on the server: the sites of the group
//! limited to the caller's scope, so nobody sees a site outside their scope through a group.

use std::collections::HashMap;

use store::repo::role::StaffScope;
use store::repo::site_group::{self, DeleteOutcome, SiteGroup};
use uuid::Uuid;

use super::staff::{
    Result, StaffEnv, StaffError, audit, begin, commit, require_admin, validate_name,
};
use crate::api::staff::{GroupOption, SiteGroupDto, SiteGroupFormDto};

/// The cost centre of a group: blank means none; otherwise 1 to 50 characters without control
/// characters (the same rule as the cost centre of a site).
pub fn validate_cost_centre(value: Option<&str>) -> Result<Option<String>> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > site_group::COST_CENTRE_MAX_CHARS
        || value.chars().any(char::is_control)
    {
        return Err(StaffError::Invalid("cost_centre"));
    }
    Ok(Some(value.to_string()))
}

/// The sites of each group, by group id.
fn members_by_group(memberships: Vec<(Uuid, Uuid)>) -> HashMap<Uuid, Vec<Uuid>> {
    let mut by_group: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (group, site) in memberships {
        by_group.entry(group).or_default().push(site);
    }
    by_group
}

fn in_scope(scope: &StaffScope, site: Uuid) -> bool {
    scope.can_view_all_sites() || scope.site_ids.contains(&site)
}

/// The active sites of a group that the caller may see: the sites of the group intersected
/// with the scope (admins and HR: all of them; managers: their own sites). `NotFound` for a group
/// that does not exist. This is the one place where a group filter becomes sites.
pub(super) async fn sites_in_scope(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    group_id: Uuid,
) -> Result<Vec<Uuid>> {
    site_group::get(env.pool, group_id)
        .await?
        .ok_or(StaffError::NotFound)?;
    Ok(site_group::site_ids(env.pool, group_id, true)
        .await?
        .into_iter()
        .filter(|site| in_scope(scope, *site))
        .collect())
}

/// The groups for the filters: only groups with at least one active site in the caller's scope,
/// with just those sites, sorted by name.
pub async fn options(env: &StaffEnv<'_>, scope: &StaffScope) -> Result<Vec<GroupOption>> {
    let mut members = members_by_group(site_group::memberships(env.pool, true).await?);
    Ok(site_group::list(env.pool)
        .await?
        .into_iter()
        .filter_map(|group| {
            let site_ids: Vec<Uuid> = members
                .remove(&group.id)?
                .into_iter()
                .filter(|site| in_scope(scope, *site))
                .collect();
            (!site_ids.is_empty()).then_some(GroupOption {
                id: group.id,
                name: group.name,
                site_ids,
            })
        })
        .collect())
}

fn group_dto(group: SiteGroup, site_ids: Vec<Uuid>) -> SiteGroupDto {
    SiteGroupDto {
        id: group.id,
        name: group.name,
        cost_centre: group.cost_centre,
        site_ids,
    }
}

/// Every group with all its sites (also inactive ones). Admins only.
pub async fn list_groups(env: &StaffEnv<'_>, scope: &StaffScope) -> Result<Vec<SiteGroupDto>> {
    require_admin(scope)?;
    let mut members = members_by_group(site_group::memberships(env.pool, false).await?);
    Ok(site_group::list(env.pool)
        .await?
        .into_iter()
        .map(|group| {
            let site_ids = members.remove(&group.id).unwrap_or_default();
            group_dto(group, site_ids)
        })
        .collect())
}

/// A taken name is a conflict; any other repository error stays internal.
fn name_taken(e: store::repo::RepoError) -> StaffError {
    match e {
        store::repo::RepoError::Taken(_) => StaffError::Conflict("name"),
        e => e.into(),
    }
}

/// Creates a group, or renames it and changes its cost centre (`form.id`). Admins only; a
/// name that is taken (in any case) is a `Conflict`. An unchanged save writes nothing.
pub async fn save_group(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    form: SiteGroupFormDto,
) -> Result<SiteGroupDto> {
    require_admin(scope)?;
    let name = validate_name(&form.name)?;
    if !domain::single_line_allowed(&name) {
        return Err(StaffError::Invalid("name"));
    }
    let cost_centre = validate_cost_centre(form.cost_centre.as_deref())?;
    let saved = match form.id {
        Some(id) => {
            let existing = site_group::get(env.pool, id)
                .await?
                .ok_or(StaffError::NotFound)?;
            let mut fields = Vec::new();
            if existing.name != name {
                fields.push("name");
            }
            if existing.cost_centre != cost_centre {
                fields.push("cost_centre");
            }
            if fields.is_empty() {
                existing
            } else {
                let mut tx = begin(env).await?;
                let saved = site_group::update(&mut *tx, id, &name, cost_centre.as_deref())
                    .await
                    .map_err(name_taken)?;
                audit(
                    &mut *tx,
                    scope,
                    "site_group.updated",
                    "site_group",
                    id,
                    &fields,
                )
                .await?;
                commit(tx).await?;
                saved
            }
        }
        None => {
            let mut tx = begin(env).await?;
            let saved = site_group::create(&mut *tx, &name, cost_centre.as_deref())
                .await
                .map_err(name_taken)?;
            let fields: &[&str] = if cost_centre.is_some() {
                &["name", "cost_centre"]
            } else {
                &["name"]
            };
            audit(
                &mut *tx,
                scope,
                "site_group.created",
                "site_group",
                saved.id,
                fields,
            )
            .await?;
            commit(tx).await?;
            saved
        }
    };
    let site_ids = site_group::site_ids(env.pool, saved.id, false).await?;
    Ok(group_dto(saved, site_ids))
}

/// Deletes an empty group. Admins only; a group with sites is a `Conflict`.
pub async fn delete_group(env: &StaffEnv<'_>, scope: &StaffScope, id: Uuid) -> Result<()> {
    require_admin(scope)?;
    let mut tx = begin(env).await?;
    match site_group::delete(&mut tx, id).await? {
        DeleteOutcome::Deleted => {}
        DeleteOutcome::NotEmpty => return Err(StaffError::Conflict("not_empty")),
        DeleteOutcome::NotFound => return Err(StaffError::NotFound),
    }
    audit(&mut *tx, scope, "site_group.deleted", "site_group", id, &[]).await?;
    commit(tx).await
}

/// Puts a site in a group, or takes it out (`None`). Admins only.
pub async fn set_site_group(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Uuid,
    group_id: Option<Uuid>,
) -> Result<()> {
    require_admin(scope)?;
    let mut tx = begin(env).await?;
    site_group::set_site_group(&mut *tx, site_id, group_id).await?;
    audit(
        &mut *tx,
        scope,
        "site.group_changed",
        "site",
        site_id,
        &["group_id"],
    )
    .await?;
    commit(tx).await
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use sqlx::PgPool;
    use store::repo::person;
    use store::repo::role::{self, Role};
    use store::repo::site::{self, SiteInput, ZonePolicy};

    use super::*;
    use crate::server::staff::today_overview_group;

    struct Keys(DataKeys, BlindIndexKey);

    fn keys() -> Keys {
        Keys(
            DataKeys::parse(&generate_key_line(1)).unwrap(),
            BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        )
    }

    fn staff_env<'a>(pool: &'a PgPool, k: &'a Keys) -> StaffEnv<'a> {
        StaffEnv {
            pool,
            keys: &k.0,
            blind: &k.1,
            app_origin: "https://tijd.example.org",
        }
    }

    async fn mk_site(pool: &PgPool, k: &Keys, name: &str) -> Uuid {
        let input = SiteInput {
            name: name.to_string(),
            address: None,
            lat: Some(51.0),
            lng: Some(4.0),
            radius_m: 120.0,
            break_minutes: 30,
            break_after_minutes: 360,
            zone_policy: ZonePolicy::Flag,
            active: true,
        };
        site::create_site(pool, &k.0, &input).await.unwrap().id
    }

    async fn mk_person(
        pool: &PgPool,
        k: &Keys,
        name: &str,
        role: Role,
        site: Option<Uuid>,
    ) -> Uuid {
        let id = person::create_person(pool, &k.0, &k.1, name, None)
            .await
            .unwrap()
            .id;
        role::assign(pool, id, role, site, None).await.unwrap();
        id
    }

    async fn scope_of(pool: &PgPool, person: Uuid) -> StaffScope {
        role::scope_from_roles(person, &role::roles_of(pool, person).await.unwrap()).unwrap()
    }

    async fn actions(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT action FROM audit_log ORDER BY at, id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    fn form(id: Option<Uuid>, name: &str, cost_centre: Option<&str>) -> SiteGroupFormDto {
        SiteGroupFormDto {
            id,
            name: name.to_string(),
            cost_centre: cost_centre.map(str::to_string),
        }
    }

    #[test]
    fn the_cost_centre_is_optional_and_short() {
        assert_eq!(validate_cost_centre(None), Ok(None));
        assert_eq!(validate_cost_centre(Some("  ")), Ok(None));
        assert_eq!(
            validate_cost_centre(Some(" KP-1 ")),
            Ok(Some("KP-1".into()))
        );
        assert!(validate_cost_centre(Some(&"x".repeat(50))).is_ok());
        for bad in ["x".repeat(51), "a\tb".to_string()] {
            assert_eq!(
                validate_cost_centre(Some(&bad)),
                Err(StaffError::Invalid("cost_centre"))
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admins_change_groups_and_every_change_is_audited(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let site_a = mk_site(&pool, &k, "Campus Noord").await;
        let admin_id = mk_person(&pool, &k, "Ada Admin", Role::Admin, None).await;
        let admin = scope_of(&pool, admin_id).await;
        let hr_id = mk_person(&pool, &k, "Hanna Hr", Role::Hr, None).await;
        let hr = scope_of(&pool, hr_id).await;
        let manager_id = mk_person(&pool, &k, "Mia Manager", Role::Manager, Some(site_a)).await;
        let manager = scope_of(&pool, manager_id).await;

        for who in [&hr, &manager] {
            assert_eq!(
                save_group(&e, who, form(None, "Scholengroep Noord", None)).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(list_groups(&e, who).await, Err(StaffError::Forbidden));
            assert_eq!(
                set_site_group(&e, who, site_a, None).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(
                delete_group(&e, who, Uuid::new_v4()).await,
                Err(StaffError::Forbidden)
            );
        }
        assert!(actions(&pool).await.is_empty());

        let group = save_group(&e, &admin, form(None, " Scholengroep Noord ", Some("KP-1")))
            .await
            .unwrap();
        assert_eq!(group.name, "Scholengroep Noord");
        assert_eq!(group.cost_centre.as_deref(), Some("KP-1"));
        // A taken name, in any case, is a conflict and writes nothing.
        assert_eq!(
            save_group(&e, &admin, form(None, "scholengroep noord", None)).await,
            Err(StaffError::Conflict("name"))
        );
        let renamed = save_group(&e, &admin, form(Some(group.id), "Scholengroep Zuid", None))
            .await
            .unwrap();
        assert_eq!(renamed.name, "Scholengroep Zuid");
        assert_eq!(renamed.cost_centre, None);
        // Unchanged: no audit row.
        save_group(&e, &admin, form(Some(group.id), "Scholengroep Zuid", None))
            .await
            .unwrap();
        assert_eq!(
            save_group(&e, &admin, form(Some(Uuid::new_v4()), "Iets", None)).await,
            Err(StaffError::NotFound)
        );
        set_site_group(&e, &admin, site_a, Some(group.id))
            .await
            .unwrap();
        let listed = list_groups(&e, &admin).await.unwrap();
        let mine = listed.iter().find(|g| g.id == group.id).unwrap();
        assert_eq!(mine.site_ids, vec![site_a]);
        // Not while it has sites.
        assert_eq!(
            delete_group(&e, &admin, group.id).await,
            Err(StaffError::Conflict("not_empty"))
        );
        set_site_group(&e, &admin, site_a, None).await.unwrap();
        delete_group(&e, &admin, group.id).await.unwrap();
        assert_eq!(
            delete_group(&e, &admin, group.id).await,
            Err(StaffError::NotFound)
        );
        assert_eq!(
            actions(&pool).await,
            [
                "site_group.created",
                "site_group.updated",
                "site.group_changed",
                "site.group_changed",
                "site_group.deleted",
            ]
        );
        let created: Vec<(Option<Uuid>, Vec<String>)> = sqlx::query_as(
            "SELECT entity_id, changed_fields FROM audit_log WHERE action = 'site_group.created'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            created,
            vec![(
                Some(group.id),
                vec!["name".to_string(), "cost_centre".to_string()]
            )]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_group_filter_never_reaches_beyond_the_scope(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let site_a = mk_site(&pool, &k, "Campus Noord").await;
        let site_b = mk_site(&pool, &k, "Campus Zuid").await;
        let admin_id = mk_person(&pool, &k, "Ada Admin", Role::Admin, None).await;
        let admin = scope_of(&pool, admin_id).await;
        let manager_id = mk_person(&pool, &k, "Mia Manager", Role::Manager, Some(site_a)).await;
        let manager_a = scope_of(&pool, manager_id).await;
        let hr_id = mk_person(&pool, &k, "Hanna Hr", Role::Hr, None).await;
        let hr = scope_of(&pool, hr_id).await;
        mk_person(&pool, &k, "Eva Employee", Role::Employee, Some(site_a)).await;
        mk_person(&pool, &k, "Bob Employee", Role::Employee, Some(site_b)).await;
        let group = save_group(&e, &admin, form(None, "Scholengroep Noord", None))
            .await
            .unwrap();
        for site in [site_a, site_b] {
            set_site_group(&e, &admin, site, Some(group.id))
                .await
                .unwrap();
        }

        let mut both = vec![site_a, site_b];
        both.sort();
        for who in [&admin, &hr] {
            assert_eq!(sites_in_scope(&e, who, group.id).await.unwrap(), both);
        }
        assert_eq!(
            sites_in_scope(&e, &manager_a, group.id).await.unwrap(),
            vec![site_a]
        );
        assert_eq!(
            sites_in_scope(&e, &manager_a, Uuid::new_v4()).await,
            Err(StaffError::NotFound)
        );
        let now = Utc::now();
        let as_manager = today_overview_group(&e, &manager_a, group.id, now)
            .await
            .unwrap();
        let as_admin = today_overview_group(&e, &admin, group.id, now)
            .await
            .unwrap();
        assert_eq!(as_manager.not_started, 1);
        assert_eq!(as_admin.not_started, 2);

        // The options of the filters: the manager gets the group with only their campus.
        let mine = options(&e, &manager_a).await.unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].id, group.id);
        assert_eq!(mine[0].site_ids, vec![site_a]);
        let all = options(&e, &admin).await.unwrap();
        assert_eq!(all[0].site_ids.len(), 2);

        // A manager of a site outside the group does not see the group at all.
        let site_c = mk_site(&pool, &k, "Campus Oost").await;
        let manager_c_id = mk_person(&pool, &k, "Cor Manager", Role::Manager, Some(site_c)).await;
        let manager_c = scope_of(&pool, manager_c_id).await;
        assert!(options(&e, &manager_c).await.unwrap().is_empty());
        assert!(
            sites_in_scope(&e, &manager_c, group.id)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
