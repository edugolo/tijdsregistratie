//! Steering groups ("sturingsgroepen"): which school the hours of a day belong to for the payroll
//! processing. Admins manage the groups; HR and admins link people to them. A link is valid from a
//! date and never rewrites a past day: a change that reaches back into validated days is refused.
//! A manager can also be made responsible for groups (see `staff::set_managed_steering_groups`):
//! that is a reach for checking days, decided in `hours`.

use std::collections::HashSet;

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use domain::{SteeringLink, link_in_force, single_line_allowed, steering_code, within_reach};
use sqlx::{PgConnection, PgPool};
use store::repo::role::{self, Role, StaffScope};
use store::repo::steering_group::{self, DeleteOutcome, SteeringGroup, Updated};
use store::repo::{RepoError, person, settings, site, time_event, validation};
use uuid::Uuid;

use super::hours;
use super::staff::{
    Result, Right, StaffEnv, StaffError, audit, begin, commit, require_admin, roles_for_change,
    validate_name,
};
use crate::api::staff::SteeringGroupOption;
use crate::api::steering_groups::{
    ComingSteeringDto, PersonSteeringDto, SiteSteeringDto, SteeringGroupDto, SteeringGroupFormDto,
    SteeringStateDto,
};

/// A code by the rule of `domain::steering_code`.
pub fn validate_code(code: &str) -> Result<String> {
    steering_code(code).ok_or(StaffError::Invalid("code"))
}

/// A name: trimmed, 1 to 100 characters on one line, with the character rule of free text.
fn validate_group_name(name: &str) -> Result<String> {
    let name = validate_name(name)?;
    if !single_line_allowed(&name) {
        return Err(StaffError::Invalid("name"));
    }
    Ok(name)
}

/// A group as a choice in a filter or list: its code and name.
pub(super) fn option(group: SteeringGroup) -> SteeringGroupOption {
    SteeringGroupOption {
        id: group.id,
        code: group.code,
        name: group.name,
    }
}

/// The groups the caller can choose in the filters: the active ones for admins and HR, the ones a
/// manager is responsible for (a deactivated one too: its days still need checking).
pub(super) async fn options(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
) -> Result<Vec<SteeringGroupOption>> {
    if scope.can_view_all_sites() {
        options_of(env, true, &[]).await
    } else {
        options_of(env, false, &scope.steering_group_ids).await
    }
}

/// The groups as choices, by code: with `active_only` every active one, otherwise only those in
/// `ids` (deactivated ones included).
pub(super) async fn options_of(
    env: &StaffEnv<'_>,
    active_only: bool,
    ids: &[Uuid],
) -> Result<Vec<SteeringGroupOption>> {
    Ok(steering_group::list(env.pool, active_only)
        .await?
        .into_iter()
        .filter(|g| active_only || ids.contains(&g.id))
        .map(option)
        .collect())
}

fn group_dto(group: SteeringGroup, used: &HashSet<Uuid>) -> SteeringGroupDto {
    SteeringGroupDto {
        in_use: used.contains(&group.id),
        id: group.id,
        code: group.code,
        name: group.name,
        active: group.active,
    }
}

/// A taken code or name is a conflict, naming which; any other repository error stays internal.
fn taken(e: RepoError) -> StaffError {
    match e {
        RepoError::Taken(what) => StaffError::Conflict(what),
        e => e.into(),
    }
}

/// Every group with whether it is in use, deactivated ones included.
async fn all_groups(pool: &PgPool) -> Result<Vec<SteeringGroupDto>> {
    let used = steering_group::used_ids(pool).await?;
    Ok(steering_group::list(pool, false)
        .await?
        .into_iter()
        .map(|g| group_dto(g, &used))
        .collect())
}

/// Every group with whether it is in use, deactivated ones included. Admins only.
pub async fn list_groups(env: &StaffEnv<'_>, scope: &StaffScope) -> Result<Vec<SteeringGroupDto>> {
    require_admin(scope)?;
    all_groups(env.pool).await
}

/// Creates a group, or changes its code and name (`form.id`). Admins only; a code or name that is
/// taken (in any case) is `Conflict("code")` or `Conflict("name")`, a changed code of a group
/// that people have `Conflict("code_in_use")`. An unchanged save writes nothing.
pub async fn save_group(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    form: SteeringGroupFormDto,
) -> Result<SteeringGroupDto> {
    require_admin(scope)?;
    let code = validate_code(&form.code)?;
    let name = validate_group_name(&form.name)?;
    let mut tx = begin(env).await?;
    let saved = match form.id {
        Some(id) => {
            // Locked, so the fields that changed are those of the row that is replaced.
            let existing = steering_group::get_for_update(&mut tx, id)
                .await?
                .ok_or(StaffError::NotFound)?;
            let mut fields = Vec::new();
            if existing.code != code {
                fields.push("code");
            }
            if existing.name != name {
                fields.push("name");
            }
            if fields.is_empty() {
                existing
            } else {
                let saved = match steering_group::update(&mut tx, id, &code, &name)
                    .await
                    .map_err(taken)?
                {
                    Updated::Saved(saved) => saved,
                    Updated::CodeInUse => return Err(StaffError::Conflict("code_in_use")),
                };
                audit(
                    &mut *tx,
                    scope,
                    "steering_group.updated",
                    "steering_group",
                    id,
                    &fields,
                )
                .await?;
                saved
            }
        }
        None => {
            let saved = steering_group::create(&mut *tx, &code, &name)
                .await
                .map_err(taken)?;
            audit(
                &mut *tx,
                scope,
                "steering_group.created",
                "steering_group",
                saved.id,
                &["code", "name"],
            )
            .await?;
            saved
        }
    };
    commit(tx).await?;
    let used = steering_group::used_ids(env.pool).await?;
    Ok(group_dto(saved, &used))
}

/// Admins only. People keep a deactivated group; it only cannot be chosen any more.
pub async fn set_group_active(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    id: Uuid,
    active: bool,
) -> Result<SteeringGroupDto> {
    require_admin(scope)?;
    let mut tx = begin(env).await?;
    match steering_group::set_active(&mut *tx, id, active).await? {
        None => return Err(StaffError::NotFound),
        // Already so: nothing changed, so nothing is audited.
        Some(false) => {}
        Some(true) => {
            let action = if active {
                "steering_group.activated"
            } else {
                "steering_group.deactivated"
            };
            audit(&mut *tx, scope, action, "steering_group", id, &["active"]).await?;
        }
    }
    let saved = steering_group::get(&mut *tx, id)
        .await?
        .ok_or(StaffError::NotFound)?;
    commit(tx).await?;
    let used = steering_group::used_ids(env.pool).await?;
    Ok(group_dto(saved, &used))
}

/// Admins only. A group that a link uses is a `Conflict("in_use")`: deactivate it instead.
pub async fn delete_group(env: &StaffEnv<'_>, scope: &StaffScope, id: Uuid) -> Result<()> {
    require_admin(scope)?;
    let mut tx = begin(env).await?;
    match steering_group::delete_unused(&mut tx, id).await? {
        DeleteOutcome::Deleted => {}
        DeleteOutcome::InUse => return Err(StaffError::Conflict("in_use")),
        DeleteOutcome::NotFound => return Err(StaffError::NotFound),
    }
    audit(
        &mut *tx,
        scope,
        "steering_group.deleted",
        "steering_group",
        id,
        &[],
    )
    .await?;
    commit(tx).await
}

/// The link in force on `today` for the default (`None`) or one site, and the first one that
/// starts later.
fn state_of(links: &[SteeringLink], site: Option<Uuid>, today: NaiveDate) -> SteeringStateDto {
    let current = link_in_force(links, today, site);
    let coming = links
        .iter()
        .filter(|l| l.site_id == site && l.valid_from > today)
        .min_by_key(|l| l.valid_from)
        .map(|l| ComingSteeringDto {
            group_id: l.group_id,
            from: l.valid_from,
        });
    SteeringStateDto {
        group_id: current.and_then(|l| l.group_id),
        since: current.map(|l| l.valid_from),
        coming,
    }
}

/// The local date of `now` in the organisation time zone.
async fn today_of(pool: &PgPool, now: DateTime<Utc>) -> Result<NaiveDate> {
    Ok(hours::local_date(
        settings::get_settings(pool).await?.timezone,
        now,
    ))
}

/// The steering groups of a person as of today. HR and admins for anyone (an unknown person is
/// `NotFound`); managers for the people who work at one of their sites, read only (anyone else is
/// `Forbidden`, like in the hours), and only with the schools of their own scope; the default is
/// always shown.
pub async fn person_links(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    now: DateTime<Utc>,
) -> Result<PersonSteeringDto> {
    if scope.can_view_all_sites()
        && !person::created_at(env.pool, &[person_id])
            .await?
            .contains_key(&person_id)
    {
        return Err(StaffError::NotFound);
    }
    let employee_sites = role::employee_sites(env.pool, person_id).await?;
    if !role::scope_allows_sites(scope, &employee_sites) {
        return Err(StaffError::Forbidden);
    }
    let today = today_of(env.pool, now).await?;
    let links = steering_group::links_of(env.pool, &[person_id])
        .await?
        .remove(&person_id)
        .unwrap_or_default();
    let sites = site::list_sites(env.pool, env.keys, false)
        .await?
        .into_iter()
        .filter(|s| employee_sites.contains(&s.id))
        // A manager sees the schools of their own scope only, not those of another school.
        .filter(|s| scope.can_view_all_sites() || scope.site_ids.contains(&s.id))
        .map(|s| SiteSteeringDto {
            site_id: s.id,
            site_name: s.name,
            state: state_of(&links, Some(s.id), today),
        })
        .collect();
    Ok(PersonSteeringDto {
        today,
        default: state_of(&links, None, today),
        sites,
        groups: all_groups(env.pool).await?,
    })
}

/// Refuses (`Conflict("period_validated")`) a link from `from` that reaches into validated days.
/// Takes the person lock and the validation lock of every site where the person works or worked
/// in `[from, today]` (in site order, like a correction and a period validation do), so the check
/// and the change see a validation that is committing at the same moment. Today itself is
/// included: it normally cannot be validated, but a validation that commits right after
/// midnight, when today was still tomorrow, must be seen. A `from` after today has nothing to
/// check.
pub(super) async fn require_open_days(
    conn: &mut PgConnection,
    tz: Tz,
    person_id: Uuid,
    employee_sites: &[Uuid],
    from: NaiveDate,
    today: NaiveDate,
) -> Result<()> {
    if from > today {
        return Ok(());
    }
    time_event::lock_person(&mut *conn, person_id).await?;
    let bounds = |date| hours::day_bounds(tz, date).map_err(|_| StaffError::Internal);
    let (start, end) = (bounds(from)?.0, bounds(today)?.1);
    let mut sites: Vec<Uuid> = time_event::events_between(&mut *conn, &[person_id], start, end)
        .await?
        .into_iter()
        .filter_map(|e| e.site_id)
        .chain(employee_sites.iter().copied())
        .collect();
    sites.sort();
    sites.dedup();
    for site_id in &sites {
        validation::lock_site(&mut *conn, *site_id).await?;
    }
    if validation::active_between(&mut *conn, &sites, from, today)
        .await?
        .is_empty()
    {
        Ok(())
    } else {
        Err(StaffError::Conflict("period_validated"))
    }
}

/// HR and admins, on people they may manage (not admins, HR members or themselves): the same
/// person rules as the contract data, checked on freshly read roles under the admin-change lock.
/// Sets the group of the person's default (`site` `None`) or of one of their employee sites from
/// `valid_from` (default today; at most 366 days back or ahead). `group` `None` is "none" for the
/// default and "as the default" for a site; a group must be active. A date up to today is
/// refused when it reaches into validated days (`Conflict("period_validated")`). The same
/// (person, site, date) replaces the earlier link. Audit: ids and field names only.
pub async fn set_person_steering_group(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    person_id: Uuid,
    site: Option<Uuid>,
    group: Option<Uuid>,
    valid_from: Option<NaiveDate>,
    now: DateTime<Utc>,
) -> Result<()> {
    if !scope.can_view_all_sites() {
        return Err(StaffError::Forbidden);
    }
    let tz = settings::get_settings(env.pool).await?.timezone;
    let today = hours::local_date(tz, now);
    let from = valid_from.unwrap_or(today);
    if !within_reach(today, from) {
        return Err(StaffError::Invalid("valid_from"));
    }
    let mut tx = begin(env).await?;
    role::lock_admin_changes(&mut tx).await?;
    let roles = roles_for_change(env, scope, &mut tx, person_id, Right::Identity).await?;
    let employee_sites: Vec<Uuid> = roles
        .iter()
        .filter(|r| r.role == Role::Employee)
        .filter_map(|r| r.site_id)
        .collect();
    if site.is_some_and(|s| !employee_sites.contains(&s)) {
        return Err(StaffError::Invalid("site"));
    }
    if let Some(id) = group {
        let active = steering_group::get_for_share(&mut tx, id)
            .await?
            .ok_or(StaffError::NotFound)?
            .active;
        if !active {
            return Err(StaffError::Conflict("inactive"));
        }
    }
    require_open_days(&mut tx, tz, person_id, &employee_sites, from, today).await?;
    steering_group::set_link(&mut tx, person_id, site, group, from, Some(scope.person_id)).await?;
    let place = site.map_or_else(|| "default".to_string(), |s| format!("site:{s}"));
    audit(
        &mut *tx,
        scope,
        "person.steering_group_changed",
        "person",
        person_id,
        &[&place, "steering_group_id", "valid_from"],
    )
    .await?;
    commit(tx).await
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use domain::{EventKind, ZoneStatus};
    use sqlx::PgPool;
    use store::repo::site::{SiteInput, ZonePolicy};
    use store::repo::time_event::NewEvent;

    use super::*;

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

    fn form(id: Option<Uuid>, code: &str, name: &str) -> SteeringGroupFormDto {
        SteeringGroupFormDto {
            id,
            code: code.to_string(),
            name: name.to_string(),
        }
    }

    async fn audit_rows(pool: &PgPool) -> Vec<(String, Vec<String>)> {
        sqlx::query_as("SELECT action, changed_fields FROM audit_log ORDER BY at, id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    fn d(date: &str) -> NaiveDate {
        date.parse().unwrap()
    }

    #[test]
    fn a_code_is_short_and_plain() {
        assert_eq!(validate_code(" 1234 "), Ok("1234".into()));
        assert_eq!(validate_code("ab-12"), Ok("ab-12".into()));
        assert!(validate_code(&"1".repeat(20)).is_ok());
        for bad in [
            "",
            "  ",
            "12 a",
            "12_a",
            "bevé",
            "a.b",
            "a\nb",
            &"1".repeat(21),
        ] {
            assert_eq!(
                validate_code(bad),
                Err(StaffError::Invalid("code")),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_state_has_the_link_in_force_and_the_next_one() {
        let (g1, g2, s) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(9));
        let link = |site, group, from: &str| SteeringLink {
            site_id: site,
            group_id: group,
            valid_from: d(from),
        };
        let links = [
            link(None, Some(g1), "2026-03-01"),
            link(None, Some(g2), "2026-04-01"),
            link(None, None, "2026-05-01"),
            link(Some(s), Some(g2), "2026-04-01"),
        ];
        let state = state_of(&links, None, d("2026-03-15"));
        assert_eq!(state.group_id, Some(g1));
        assert_eq!(state.since, Some(d("2026-03-01")));
        assert_eq!(
            state.coming,
            Some(ComingSteeringDto {
                group_id: Some(g2),
                from: d("2026-04-01")
            })
        );
        assert_eq!(state_of(&links, None, d("2026-06-01")).coming, None);
        assert_eq!(state_of(&links, Some(s), d("2026-03-15")).since, None);
        assert_eq!(
            state_of(&[], None, d("2026-03-15")),
            SteeringStateDto::default()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admins_manage_groups_and_every_change_is_audited(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let site_a = mk_site(&pool, &k, "Campus Noord").await;
        let admin = scope_of(
            &pool,
            mk_person(&pool, &k, "Ada Admin", Role::Admin, None).await,
        )
        .await;
        let hr = scope_of(
            &pool,
            mk_person(&pool, &k, "Hanna Hr", Role::Hr, None).await,
        )
        .await;
        let manager = scope_of(
            &pool,
            mk_person(&pool, &k, "Mia Manager", Role::Manager, Some(site_a)).await,
        )
        .await;
        for who in [&hr, &manager] {
            assert_eq!(
                save_group(&e, who, form(None, "1234", "Noord")).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(list_groups(&e, who).await, Err(StaffError::Forbidden));
            assert_eq!(
                set_group_active(&e, who, Uuid::new_v4(), false).await,
                Err(StaffError::Forbidden)
            );
            assert_eq!(
                delete_group(&e, who, Uuid::new_v4()).await,
                Err(StaffError::Forbidden)
            );
        }
        assert!(audit_rows(&pool).await.is_empty());

        // The code is checked before anything is stored.
        assert_eq!(
            save_group(&e, &admin, form(None, "12 a", "Noord")).await,
            Err(StaffError::Invalid("code"))
        );
        assert_eq!(
            save_group(&e, &admin, form(None, "1234", "  ")).await,
            Err(StaffError::Invalid("name"))
        );
        let group = save_group(&e, &admin, form(None, " 1234 ", " Basisschool Noord "))
            .await
            .unwrap();
        assert_eq!(
            (group.code.as_str(), group.name.as_str()),
            ("1234", "Basisschool Noord")
        );
        assert!(group.active && !group.in_use);
        assert_eq!(
            save_group(&e, &admin, form(None, "1234", "Andere")).await,
            Err(StaffError::Conflict("code"))
        );
        assert_eq!(
            save_group(&e, &admin, form(None, "5678", "basisschool noord")).await,
            Err(StaffError::Conflict("name"))
        );
        // An unchanged save writes nothing; a rename writes only the changed field.
        save_group(
            &e,
            &admin,
            form(Some(group.id), "1234", "Basisschool Noord"),
        )
        .await
        .unwrap();
        save_group(
            &e,
            &admin,
            form(Some(group.id), "1235", "Basisschool Noord"),
        )
        .await
        .unwrap();
        assert_eq!(
            save_group(&e, &admin, form(Some(Uuid::new_v4()), "9", "x")).await,
            Err(StaffError::NotFound)
        );
        let off = set_group_active(&e, &admin, group.id, false).await.unwrap();
        assert!(!off.active);
        set_group_active(&e, &admin, group.id, true).await.unwrap();
        delete_group(&e, &admin, group.id).await.unwrap();
        assert_eq!(
            delete_group(&e, &admin, group.id).await,
            Err(StaffError::NotFound)
        );
        assert_eq!(
            audit_rows(&pool).await,
            [
                ("steering_group.created", vec!["code", "name"]),
                ("steering_group.updated", vec!["code"]),
                ("steering_group.deactivated", vec!["active"]),
                ("steering_group.activated", vec!["active"]),
                ("steering_group.deleted", vec![]),
            ]
            .map(|(a, f)| (
                a.to_string(),
                f.into_iter().map(String::from).collect::<Vec<_>>()
            ))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_used_group_keeps_its_code_and_cannot_be_deleted(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let site_a = mk_site(&pool, &k, "Campus Noord").await;
        let admin = scope_of(
            &pool,
            mk_person(&pool, &k, "Ada Admin", Role::Admin, None).await,
        )
        .await;
        let anna = mk_person(&pool, &k, "Anna Voorbeeld", Role::Employee, Some(site_a)).await;
        let now = Utc::now();
        let group = save_group(&e, &admin, form(None, "1234", "Noord"))
            .await
            .unwrap();
        set_person_steering_group(&e, &admin, anna, None, Some(group.id), None, now)
            .await
            .unwrap();
        assert!(list_groups(&e, &admin).await.unwrap()[0].in_use);
        assert_eq!(
            save_group(&e, &admin, form(Some(group.id), "9999", "Noord")).await,
            Err(StaffError::Conflict("code_in_use"))
        );
        // The name may change, and deactivating keeps the link.
        let renamed = save_group(&e, &admin, form(Some(group.id), "1234", "Noord basis"))
            .await
            .unwrap();
        assert_eq!(renamed.name, "Noord basis");
        assert_eq!(
            delete_group(&e, &admin, group.id).await,
            Err(StaffError::Conflict("in_use"))
        );
        set_group_active(&e, &admin, group.id, false).await.unwrap();
        let links = person_links(&e, &admin, anna, now).await.unwrap();
        assert_eq!(links.default.group_id, Some(group.id));
        assert!(!links.groups[0].active);
        // An inactive group cannot be newly assigned.
        assert_eq!(
            set_person_steering_group(&e, &admin, anna, None, Some(group.id), None, now).await,
            Err(StaffError::Conflict("inactive"))
        );
        // Taking it away is always possible.
        set_person_steering_group(&e, &admin, anna, None, None, None, now)
            .await
            .unwrap();
        assert_eq!(
            person_links(&e, &admin, anna, now)
                .await
                .unwrap()
                .default
                .group_id,
            None
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn links_follow_the_person_rules_and_are_audited_without_names(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let (site_a, site_b) = (
            mk_site(&pool, &k, "Campus Noord").await,
            mk_site(&pool, &k, "Campus Zuid").await,
        );
        let admin_id = mk_person(&pool, &k, "Ada Admin", Role::Admin, None).await;
        let admin = scope_of(&pool, admin_id).await;
        let hr_id = mk_person(&pool, &k, "Hanna Hr", Role::Hr, None).await;
        let hr = scope_of(&pool, hr_id).await;
        let manager = scope_of(
            &pool,
            mk_person(&pool, &k, "Mia Manager", Role::Manager, Some(site_a)).await,
        )
        .await;
        let anna = mk_person(&pool, &k, "Anna Voorbeeld", Role::Employee, Some(site_a)).await;
        let other_site_employee =
            mk_person(&pool, &k, "Bram Voorbeeld", Role::Employee, Some(site_b)).await;
        let group_a = save_group(&e, &admin, form(None, "1111", "Noord"))
            .await
            .unwrap()
            .id;
        let group_b = save_group(&e, &admin, form(None, "2222", "Zuid"))
            .await
            .unwrap()
            .id;
        let now = Utc::now();
        let today = person_links(&e, &admin, anna, now).await.unwrap().today;

        // A manager reads the people of their sites and changes nothing.
        assert!(person_links(&e, &manager, anna, now).await.is_ok());
        assert_eq!(
            person_links(&e, &manager, other_site_employee, now).await,
            Err(StaffError::Forbidden)
        );
        assert_eq!(
            set_person_steering_group(&e, &manager, anna, None, Some(group_a), None, now).await,
            Err(StaffError::Forbidden)
        );
        assert_eq!(
            person_links(&e, &admin, Uuid::new_v4(), now).await,
            Err(StaffError::NotFound)
        );
        // HR changes employees, not admins, HR members or themselves.
        for target in [admin_id, hr_id] {
            assert_eq!(
                set_person_steering_group(&e, &hr, target, None, Some(group_a), None, now).await,
                Err(StaffError::Forbidden)
            );
        }
        // Site rows need an employee link at that site; groups must exist.
        assert_eq!(
            set_person_steering_group(&e, &hr, anna, Some(site_b), Some(group_a), None, now).await,
            Err(StaffError::Invalid("site"))
        );
        assert_eq!(
            set_person_steering_group(&e, &hr, anna, None, Some(Uuid::new_v4()), None, now).await,
            Err(StaffError::NotFound)
        );
        // Dates: at most a year ahead or back.
        for far in [today + Duration::days(400), today - Duration::days(400)] {
            assert_eq!(
                set_person_steering_group(&e, &hr, anna, None, Some(group_a), Some(far), now).await,
                Err(StaffError::Invalid("valid_from"))
            );
        }
        assert!(
            audit_rows(&pool)
                .await
                .iter()
                .all(|(a, _)| a.starts_with("steering_group."))
        );

        set_person_steering_group(&e, &hr, anna, None, Some(group_a), None, now)
            .await
            .unwrap();
        set_person_steering_group(&e, &admin, anna, Some(site_a), Some(group_b), None, now)
            .await
            .unwrap();
        let later = today + Duration::days(10);
        set_person_steering_group(&e, &hr, anna, None, Some(group_b), Some(later), now)
            .await
            .unwrap();
        let links = person_links(&e, &hr, anna, now).await.unwrap();
        assert_eq!(links.default.group_id, Some(group_a));
        assert_eq!(links.default.since, Some(today));
        assert_eq!(
            links.default.coming,
            Some(ComingSteeringDto {
                group_id: Some(group_b),
                from: later
            })
        );
        assert_eq!(links.sites.len(), 1);
        assert_eq!(links.sites[0].site_name, "Campus Noord");
        assert_eq!(links.sites[0].state.group_id, Some(group_b));

        // The audit rows hold ids and field names, never a name.
        let rows = audit_rows(&pool).await;
        let changed: Vec<_> = rows
            .iter()
            .filter(|(a, _)| a == "person.steering_group_changed")
            .collect();
        assert_eq!(changed.len(), 3);
        assert_eq!(changed[0].1, ["default", "steering_group_id", "valid_from"]);
        assert_eq!(changed[1].1[0], format!("site:{site_a}"));
        assert!(
            rows.iter()
                .flat_map(|(_, f)| f)
                .all(|f| !f.contains("Anna") && !f.contains("Noord"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_change_never_reaches_into_validated_days(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let site_a = mk_site(&pool, &k, "Campus Noord").await;
        let site_b = mk_site(&pool, &k, "Campus Zuid").await;
        let admin_id = mk_person(&pool, &k, "Ada Admin", Role::Admin, None).await;
        let admin = scope_of(&pool, admin_id).await;
        let anna = mk_person(&pool, &k, "Anna Voorbeeld", Role::Employee, Some(site_a)).await;
        let group = save_group(&e, &admin, form(None, "1111", "Noord"))
            .await
            .unwrap()
            .id;
        let now = Utc::now();
        let today = person_links(&e, &admin, anna, now).await.unwrap().today;
        let (tenth, fifth) = (today - Duration::days(10), today - Duration::days(5));

        // Anna works at site A only, but clocked at site B on one day, and only B is validated: the
        // check has to find B through that registration.
        let tz = settings::get_settings(&pool).await.unwrap().timezone;
        let noon = tz
            .from_local_datetime(&(today - Duration::days(7)).and_hms_opt(12, 0, 0).unwrap())
            .earliest()
            .unwrap()
            .with_timezone(&Utc);
        time_event::append(
            &pool,
            &k.0,
            NewEvent {
                person_id: anna,
                kind: EventKind::Start,
                server_ts: noon,
                client_ts: None,
                site_id: Some(site_b),
                location: None,
                zone_status: ZoneStatus::InZone,
                source: "personal",
            },
        )
        .await
        .unwrap();
        let mut tx = pool.begin().await.unwrap();
        validation::lock_site(&mut tx, site_b).await.unwrap();
        validation::validate(&mut tx, site_b, tenth, fifth, admin_id)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();

        // From today: allowed (today is never validated). From a date that reaches her day at B
        // (validated there): refused, nothing written. B's validation only concerns Anna on the
        // day she worked there, so a start after that day is checked against site A only.
        set_person_steering_group(&e, &admin, anna, None, Some(group), None, now)
            .await
            .unwrap();
        for from in [tenth, today - Duration::days(8), today - Duration::days(7)] {
            assert_eq!(
                set_person_steering_group(&e, &admin, anna, None, Some(group), Some(from), now)
                    .await,
                Err(StaffError::Conflict("period_validated")),
                "{from}"
            );
        }
        assert_eq!(
            person_links(&e, &admin, anna, now)
                .await
                .unwrap()
                .default
                .since,
            Some(today)
        );
        // After the validated period it works; before it does not: a link reaches forward.
        set_person_steering_group(
            &e,
            &admin,
            anna,
            None,
            Some(group),
            Some(fifth + Duration::days(1)),
            now,
        )
        .await
        .unwrap();
        assert_eq!(
            set_person_steering_group(
                &e,
                &admin,
                anna,
                None,
                None,
                Some(tenth - Duration::days(1)),
                now
            )
            .await,
            Err(StaffError::Conflict("period_validated"))
        );
        // Reopened: allowed again.
        sqlx::query("UPDATE period_validation SET reopened_at = now(), reopened_by = $1")
            .bind(admin_id)
            .execute(&pool)
            .await
            .unwrap();
        set_person_steering_group(&e, &admin, anna, None, Some(group), Some(tenth), now)
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_validation_that_is_committing_is_seen_by_a_back_dated_link(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let site_a = mk_site(&pool, &k, "Campus Noord").await;
        let admin_id = mk_person(&pool, &k, "Ada Admin", Role::Admin, None).await;
        let admin = scope_of(&pool, admin_id).await;
        let anna = mk_person(&pool, &k, "Anna Voorbeeld", Role::Employee, Some(site_a)).await;
        let group = save_group(&e, &admin, form(None, "1111", "Noord"))
            .await
            .unwrap()
            .id;
        let now = Utc::now();
        let today = person_links(&e, &admin, anna, now).await.unwrap().today;

        // A validation of the days up to yesterday holds the site lock and is not committed yet.
        let mut validating = pool.begin().await.unwrap();
        validation::lock_site(&mut validating, site_a)
            .await
            .unwrap();
        validation::validate(
            &mut validating,
            site_a,
            today - Duration::days(3),
            today - Duration::days(1),
            admin_id,
        )
        .await
        .unwrap()
        .unwrap();
        // A link from inside that period has to wait for it, then sees it. Without the lock it
        // would not see the uncommitted validation and succeed.
        let link = set_person_steering_group(
            &e,
            &admin,
            anna,
            None,
            Some(group),
            Some(today - Duration::days(2)),
            now,
        );
        let commit_later = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            validating.commit().await.unwrap();
        };
        let (result, ()) = tokio::join!(link, commit_later);
        assert_eq!(result, Err(StaffError::Conflict("period_validated")));
        assert_eq!(
            person_links(&e, &admin, anna, now)
                .await
                .unwrap()
                .default
                .since,
            None
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_sees_only_the_schools_of_their_scope(pool: PgPool) {
        let k = keys();
        let e = staff_env(&pool, &k);
        let site_a = mk_site(&pool, &k, "Campus Noord").await;
        let site_b = mk_site(&pool, &k, "Campus Zuid").await;
        let admin = scope_of(
            &pool,
            mk_person(&pool, &k, "Ada Admin", Role::Admin, None).await,
        )
        .await;
        let manager = scope_of(
            &pool,
            mk_person(&pool, &k, "Mia Manager", Role::Manager, Some(site_a)).await,
        )
        .await;
        let carla = mk_person(&pool, &k, "Carla Voorbeeld", Role::Employee, Some(site_a)).await;
        role::assign(&pool, carla, Role::Employee, Some(site_b), None)
            .await
            .unwrap();
        let now = Utc::now();
        let names = |dto: &PersonSteeringDto| {
            dto.sites
                .iter()
                .map(|s| s.site_name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&person_links(&e, &admin, carla, now).await.unwrap()),
            ["Campus Noord", "Campus Zuid"]
        );
        assert_eq!(
            names(&person_links(&e, &manager, carla, now).await.unwrap()),
            ["Campus Noord"]
        );
    }
}
