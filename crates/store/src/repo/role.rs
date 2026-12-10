//! Role assignments: employee and manager are per site, admin and hr (personeelsdienst) are
//! organisation-wide. The `created_at` and `created_by` of a site role are when and by whom the
//! person joined the site; a change between employee and manager at the same site keeps both,
//! also when the person holds the two rows (then those of the earlier row)
//! ([`swap_role_at_site`]), and the role change itself is in `audit_log`.

use std::str::FromStr;

use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::{RepoError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Employee,
    Manager,
    Hr,
    Admin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Employee => "employee",
            Role::Manager => "manager",
            Role::Hr => "hr",
            Role::Admin => "admin",
        }
    }
}

impl FromStr for Role {
    type Err = RepoError;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "employee" => Ok(Role::Employee),
            "manager" => Ok(Role::Manager),
            "hr" => Ok(Role::Hr),
            "admin" => Ok(Role::Admin),
            _ => Err(RepoError::InvalidValue("role")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleAssignment {
    pub role: Role,
    pub site_id: Option<Uuid>,
}

/// Returns false if the person already had this role (the database check constraints reject an
/// admin or hr with a site and a site role without one).
pub async fn assign<'e>(
    executor: impl PgExecutor<'e>,
    person_id: Uuid,
    role: Role,
    site_id: Option<Uuid>,
    by: Option<Uuid>,
) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO role_assignment (person_id, role, site_id, created_by) \
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(person_id)
    .bind(role.as_str())
    .bind(site_id)
    .bind(by)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Changes the role `from` into `to` at one site in place, so the row keeps when and by whom
/// the person joined the site (`created_at` and `created_by`): a site message from before a
/// promotion from employee to manager (or back) still reaches them. The role change itself is
/// not stored on the row; the caller writes it to `audit_log`. Who ends with which role is
/// exactly as with [`revoke`] and [`assign`]: someone who has no `from` there or `to` already
/// gets that too. With both rows, the `to` row that stays takes the earlier of the two starts,
/// and with it by whom the person was added then, so the membership start never moves later.
///
/// Both roles must be employee or manager, and different: anything else is
/// [`RepoError::InvalidArgument`] and changes nothing.
pub async fn swap_role_at_site(
    conn: &mut PgConnection,
    person_id: Uuid,
    site_id: Uuid,
    from: Role,
    to: Role,
    by: Option<Uuid>,
) -> Result<()> {
    let is_site_role = |role: Role| matches!(role, Role::Employee | Role::Manager);
    if !is_site_role(from) || !is_site_role(to) || from == to {
        return Err(RepoError::InvalidArgument("site role swap"));
    }
    let moved = sqlx::query(
        "UPDATE role_assignment SET role = $4 \
         WHERE person_id = $1 AND site_id = $2 AND role = $3 \
           AND NOT EXISTS (SELECT 1 FROM role_assignment other \
                           WHERE other.person_id = $1 AND other.site_id = $2 \
                             AND other.role = $4)",
    )
    .bind(person_id)
    .bind(site_id)
    .bind(from.as_str())
    .bind(to.as_str())
    .execute(&mut *conn)
    .await?;
    if moved.rows_affected() == 0 {
        // The person has `to` already: when the `from` row is the older one, the row that stays
        // takes its start and its maker, then `from` goes. (Without a `from` this changes
        // nothing and `assign` starts the membership now.)
        sqlx::query(
            "UPDATE role_assignment AS staying \
             SET created_at = leaving.created_at, created_by = leaving.created_by \
             FROM role_assignment AS leaving \
             WHERE staying.person_id = $1 AND staying.site_id = $2 AND staying.role = $4 \
               AND leaving.person_id = $1 AND leaving.site_id = $2 AND leaving.role = $3 \
               AND leaving.created_at < staying.created_at",
        )
        .bind(person_id)
        .bind(site_id)
        .bind(from.as_str())
        .bind(to.as_str())
        .execute(&mut *conn)
        .await?;
        revoke(&mut *conn, person_id, from, Some(site_id)).await?;
        assign(&mut *conn, person_id, to, Some(site_id), by).await?;
    }
    Ok(())
}

/// Returns false if the person did not have this role.
pub async fn revoke<'e>(
    executor: impl PgExecutor<'e>,
    person_id: Uuid,
    role: Role,
    site_id: Option<Uuid>,
) -> Result<bool> {
    let done = sqlx::query(
        "DELETE FROM role_assignment \
         WHERE person_id = $1 AND role = $2 AND site_id IS NOT DISTINCT FROM $3",
    )
    .bind(person_id)
    .bind(role.as_str())
    .bind(site_id)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() > 0)
}

pub async fn roles_of<'e>(
    executor: impl PgExecutor<'e>,
    person_id: Uuid,
) -> Result<Vec<RoleAssignment>> {
    let rows: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT role, site_id FROM role_assignment WHERE person_id = $1 ORDER BY created_at, id",
    )
    .bind(person_id)
    .fetch_all(executor)
    .await?;
    rows.into_iter()
        .map(|(role, site_id)| {
            Ok(RoleAssignment {
                role: role.parse()?,
                site_id,
            })
        })
        .collect()
}

/// The roles of many people, oldest first; people without a role are absent.
pub async fn roles_of_many<'e>(
    executor: impl PgExecutor<'e>,
    person_ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Vec<RoleAssignment>>> {
    let rows: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT person_id, role, site_id FROM role_assignment WHERE person_id = ANY($1) \
         ORDER BY created_at, id",
    )
    .bind(person_ids)
    .fetch_all(executor)
    .await?;
    let mut out: std::collections::HashMap<Uuid, Vec<RoleAssignment>> =
        std::collections::HashMap::new();
    for (person_id, role, site_id) in rows {
        out.entry(person_id).or_default().push(RoleAssignment {
            role: role.parse()?,
            site_id,
        });
    }
    Ok(out)
}

async fn sites_with_role(pool: &PgPool, person_id: Uuid, role: Role) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT site_id FROM role_assignment \
         WHERE person_id = $1 AND role = $2 AND site_id IS NOT NULL ORDER BY site_id",
    )
    .bind(person_id)
    .bind(role.as_str())
    .fetch_all(pool)
    .await?)
}

pub async fn employee_sites(pool: &PgPool, person_id: Uuid) -> Result<Vec<Uuid>> {
    sites_with_role(pool, person_id, Role::Employee).await
}

pub async fn managed_sites(pool: &PgPool, person_id: Uuid) -> Result<Vec<Uuid>> {
    sites_with_role(pool, person_id, Role::Manager).await
}

/// Every site the person has a role at, employee or manager (admin and HR have no site).
pub async fn role_sites(pool: &PgPool, person_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT site_id FROM role_assignment WHERE person_id = $1 AND site_id IS NOT NULL",
    )
    .bind(person_id)
    .fetch_all(pool)
    .await?)
}

pub async fn is_admin(pool: &PgPool, person_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM role_assignment WHERE person_id = $1 AND role = 'admin')",
    )
    .bind(person_id)
    .fetch_one(pool)
    .await?)
}

/// How far a staff member reaches. Admin outranks HR, HR outranks manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    Admin,
    Hr,
    Manager,
}

/// What a manager, HR member or admin may see and do: all sites (admin, HR) or the sites they
/// manage. `site_ids` are the managed sites, also kept for admin and HR who manage some.
/// `steering_group_ids` are the steering groups a manager is responsible for (empty for admin
/// and HR, who see everything, and for a scope built from roles alone: the caller fills it in).
/// They give the manager the people whose group it is ([`scope_reaches_by_group`]) and the days
/// that belong to the group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaffScope {
    pub person_id: Uuid,
    pub kind: ScopeKind,
    pub site_ids: Vec<Uuid>,
    pub steering_group_ids: Vec<Uuid>,
}

impl StaffScope {
    pub fn is_admin(&self) -> bool {
        self.kind == ScopeKind::Admin
    }

    pub fn is_hr(&self) -> bool {
        self.kind == ScopeKind::Hr
    }

    /// Admin and HR see and (where allowed) act on every site.
    pub fn can_view_all_sites(&self) -> bool {
        matches!(self.kind, ScopeKind::Admin | ScopeKind::Hr)
    }

    /// Organisation settings, sites, branding and geocoding: admin only.
    pub fn can_manage_settings(&self) -> bool {
        self.is_admin()
    }

    /// Which role a caller may give to someone (or take the person back to). Only admins grant
    /// admin and HR; HR moves people between employee and manager; a manager adds employees.
    pub fn can_grant_role(&self, role: Role) -> bool {
        match self.kind {
            ScopeKind::Admin => true,
            ScopeKind::Hr => matches!(role, Role::Employee | Role::Manager),
            ScopeKind::Manager => role == Role::Employee,
        }
    }
}

/// Pure part of the staff guard: derives the scope from a person's roles, `None` if they are
/// neither admin, HR nor manager of any site.
pub fn scope_from_roles(person_id: Uuid, roles: &[RoleAssignment]) -> Option<StaffScope> {
    let site_ids: Vec<Uuid> = roles
        .iter()
        .filter(|r| r.role == Role::Manager)
        .filter_map(|r| r.site_id)
        .collect();
    let has = |wanted: Role| roles.iter().any(|r| r.role == wanted);
    let kind = if has(Role::Admin) {
        ScopeKind::Admin
    } else if has(Role::Hr) {
        ScopeKind::Hr
    } else if !site_ids.is_empty() {
        ScopeKind::Manager
    } else {
        return None;
    };
    Some(StaffScope {
        person_id,
        kind,
        site_ids,
        steering_group_ids: Vec::new(),
    })
}

/// Pure part of the person check: admin and HR always, otherwise the person must work at one of
/// the scope's sites.
pub fn scope_allows_sites(scope: &StaffScope, person_employee_sites: &[Uuid]) -> bool {
    scope.can_view_all_sites()
        || person_employee_sites
            .iter()
            .any(|s| scope.site_ids.contains(s))
}

/// Pure part of the identity-action check for managers: the person must work at at least one site
/// and ALL of their employee sites must be managed by the scope. People who also work at another
/// site are admin-only. Admins and HR always pass (HR is further limited by `may_manage`).
pub fn scope_covers_all_sites(scope: &StaffScope, person_employee_sites: &[Uuid]) -> bool {
    scope.can_view_all_sites()
        || (!person_employee_sites.is_empty()
            && person_employee_sites
                .iter()
                .all(|s| scope.site_ids.contains(s)))
}

/// Whether a steering group can reach `person_id` for this scope at all, for people (R1g) and for
/// single days alike: the scope is a manager with
/// groups, the person is someone else, and holds employee roles only (a manager, HR or admin
/// is never reached through a group).
pub fn group_reach_candidate(
    scope: &StaffScope,
    person_id: Uuid,
    roles: &[RoleAssignment],
) -> bool {
    scope.kind == ScopeKind::Manager
        && person_id != scope.person_id
        && !scope.steering_group_ids.is_empty()
        && !roles.is_empty()
        && roles.iter().all(|r| r.role == Role::Employee)
}

fn employee_sites_in(roles: &[RoleAssignment]) -> Vec<Uuid> {
    roles.iter().filter_map(|r| r.site_id).collect()
}

/// Pure part of the group reach for lists: the person's steering group is one of the scope's on
/// any day of `from..=to` (see [`domain::in_groups_during`]); the caller shows only the days that
/// belong to the groups. See [`group_reach_candidate`] for who qualifies.
pub fn scope_reaches_by_group(
    scope: &StaffScope,
    person_id: Uuid,
    roles: &[RoleAssignment],
    links: &[domain::SteeringLink],
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
) -> bool {
    from <= to
        && group_reach_candidate(scope, person_id, roles)
        && domain::in_groups_during(
            links,
            &scope.steering_group_ids,
            &employee_sites_in(roles),
            from,
            to,
        )
}

/// Pure part of the whole-person group reach (schedule, whole days): on `date` the default group
/// and the group at every employee site are the scope's (see [`domain::wholly_in_groups_on`]).
pub fn scope_wholly_in_groups(
    scope: &StaffScope,
    person_id: Uuid,
    roles: &[RoleAssignment],
    links: &[domain::SteeringLink],
    date: chrono::NaiveDate,
) -> bool {
    group_reach_candidate(scope, person_id, roles)
        && domain::wholly_in_groups_on(
            links,
            &scope.steering_group_ids,
            &employee_sites_in(roles),
            date,
        )
}

/// Constant key of the advisory lock that serialises every change that can remove the ability
/// of the last admin to sign in.
const ADMIN_CHANGE_LOCK: i64 = 0x7469_6a64_6d69_6e01;

/// Takes the admin-change lock for the rest of the transaction.
pub async fn lock_admin_changes(conn: &mut PgConnection) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ADMIN_CHANGE_LOCK)
        .execute(conn)
        .await?;
    Ok(())
}

/// Whether `person_id` is an active admin with an active passkey, i.e. someone who can sign in
/// and administer.
pub async fn is_working_admin<'e>(executor: impl PgExecutor<'e>, person_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM person p WHERE p.id = $1 AND p.active \
           AND EXISTS (SELECT 1 FROM role_assignment r WHERE r.person_id = p.id AND r.role = 'admin') \
           AND EXISTS (SELECT 1 FROM passkey k WHERE k.person_id = p.id AND k.revoked_at IS NULL))",
    )
    .bind(person_id)
    .fetch_one(executor)
    .await?)
}

/// Number of active admins with an active passkey, leaving out `except`.
pub async fn working_admins_except<'e>(executor: impl PgExecutor<'e>, except: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM person p WHERE p.id <> $1 AND p.active \
           AND EXISTS (SELECT 1 FROM role_assignment r WHERE r.person_id = p.id AND r.role = 'admin') \
           AND EXISTS (SELECT 1 FROM passkey k WHERE k.person_id = p.id AND k.revoked_at IS NULL)",
    )
    .bind(except)
    .fetch_one(executor)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_covers_only_people_wholly_within_their_sites() {
        let (s1, s2) = (Uuid::new_v4(), Uuid::new_v4());
        let mgr = StaffScope {
            person_id: Uuid::new_v4(),
            kind: ScopeKind::Manager,
            site_ids: vec![s1],
            steering_group_ids: vec![],
        };
        let admin = StaffScope {
            kind: ScopeKind::Admin,
            site_ids: vec![],
            ..mgr.clone()
        };
        assert!(scope_covers_all_sites(&mgr, &[s1]));
        assert!(!scope_covers_all_sites(&mgr, &[s1, s2]));
        assert!(!scope_covers_all_sites(&mgr, &[s2]));
        assert!(!scope_covers_all_sites(&mgr, &[]));
        assert!(scope_covers_all_sites(&admin, &[s1, s2]));
    }

    #[test]
    fn a_manager_reaches_only_employees_of_their_groups_and_never_themselves() {
        let day = |n| chrono::NaiveDate::from_ymd_opt(2026, 3, n).unwrap();
        let (group, other, person) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let link = |group_id| domain::SteeringLink {
            site_id: None,
            group_id: Some(group_id),
            valid_from: day(1),
        };
        let at = |role| {
            [RoleAssignment {
                role,
                site_id: Some(Uuid::new_v4()),
            }]
        };
        let mgr = StaffScope {
            person_id: Uuid::new_v4(),
            kind: ScopeKind::Manager,
            site_ids: vec![],
            steering_group_ids: vec![group],
        };
        let employee = at(Role::Employee);
        let reaches = |scope: &StaffScope, who, roles: &[RoleAssignment], group_id| {
            let links = [link(group_id)];
            (
                scope_reaches_by_group(scope, who, roles, &links, day(2), day(3)),
                scope_wholly_in_groups(scope, who, roles, &links, day(2)),
            )
        };
        assert_eq!(reaches(&mgr, person, &employee, group), (true, true));
        assert_eq!(reaches(&mgr, person, &employee, other), (false, false));
        assert_eq!(
            reaches(&mgr, mgr.person_id, &employee, group),
            (false, false)
        );
        assert_eq!(reaches(&mgr, person, &[], group), (false, false));
        for role in [Role::Manager, Role::Hr, Role::Admin] {
            assert_eq!(reaches(&mgr, person, &at(role), group), (false, false));
        }
        let admin = StaffScope {
            kind: ScopeKind::Admin,
            ..mgr.clone()
        };
        assert_eq!(reaches(&admin, person, &employee, group), (false, false));
    }
}
