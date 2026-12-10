//! Impersonation: an admin looks along as an employee or manager, to help them. View-only.
//!
//! The session keeps the admin's own login and gets an [`session::ImpersonationMark`]; from then
//! on [`session::effective`] (and so `auth::current_user`) is the target, with `impersonated_by`
//! set to the admin. Time events are legal records, so nothing may be changed as someone else:
//! the HTTP guard in `auth::http` lets only the read-only server functions of
//! [`VIEW_ONLY_ALLOWED`] through while a session is in impersonation mode, and refuses the rest
//! with a 403 `view-only`. A new server function is therefore refused until it is added here.
//!
//! Audit: `impersonation` (one row per session, the reason encrypted) and `audit_log` rows for
//! the start, the end, every request made meanwhile (`impersonation.request`, with the function
//! path in the changed fields) and every refused one (`impersonation.refused`). Ids and function
//! names only, never a payload.

use axum::http::Method;
use chrono::{DateTime, Duration, Utc};
use domain::check_look_along_reason;
use sqlx::PgPool;
use store::repo::impersonation::{self as repo, EndReason, NewImpersonation};
use store::repo::role::StaffScope;
use store::repo::{audit, person};
use tower_sessions::Session;
use uuid::Uuid;

use super::session::{self, IMPERSONATION_MAX_MINUTES, ImpersonationMark, Reauth};
use super::staff::{Result, StaffEnv, StaffError, require_reauth};
use crate::api::impersonation::ImpersonationDto;

/// The server functions that stay available while an admin looks along: reads only, plus ending
/// the impersonation and signing out. Everything else is refused, also functions that do not
/// exist yet.
pub const VIEW_ONLY_ALLOWED: &[&str] = &[
    "/api/health",
    "/api/version",
    "/api/auth/me",
    "/api/auth/logout",
    "/api/impersonation/end",
    "/api/impersonation/status",
    "/api/branding",
    "/api/setup/required",
    "/api/geocode/enabled",
    "/api/clock/today",
    "/api/hours/my",
    "/api/push/config",
    "/api/push/status",
    "/api/messages/inbox",
    "/api/messages/sent",
    "/api/days-off",
    "/api/follow-up",
    "/api/staff/context",
    "/api/staff/today",
    "/api/staff/today/group",
    "/api/staff/today/signal-count",
    "/api/staff/people",
    "/api/staff/people/managed-steering-groups",
    "/api/staff/people/steering-groups",
    "/api/staff/devices",
    "/api/hours/overview",
    "/api/hours/overview/group",
    "/api/hours/overview/steering-group",
    "/api/hours/day",
    "/api/hours/contract-types",
    "/api/hours/contract/get",
    "/api/hours/period-status",
    "/api/catalogues/time-kinds",
    "/api/catalogues/activities",
];

/// Every other server function: refused while looking along. Only so that the audit row names
/// a known function; a test keeps this list and [`VIEW_ONLY_ALLOWED`] equal to the declared routes.
pub const KNOWN_REFUSED: &[&str] = &[
    "/api/admin/catalogues/activity",
    "/api/admin/catalogues/activity/active",
    "/api/admin/catalogues/activity/update",
    "/api/admin/catalogues/time-kind",
    "/api/admin/catalogues/time-kind/active",
    "/api/admin/catalogues/time-kind/update",
    "/api/admin/email",
    "/api/admin/email/test",
    "/api/admin/location-purge",
    "/api/admin/org-config/export",
    "/api/admin/org-config/import",
    "/api/admin/organisation",
    "/api/admin/signals",
    "/api/admin/site-groups",
    "/api/admin/site-groups/delete",
    "/api/admin/site-groups/save",
    "/api/admin/steering-groups",
    "/api/admin/steering-groups/active",
    "/api/admin/steering-groups/delete",
    "/api/admin/steering-groups/save",
    "/api/admin/sites",
    "/api/admin/sites/group",
    "/api/admin/sites/active",
    "/api/admin/sites/save",
    "/api/auth/code/info",
    "/api/auth/code/register/begin",
    "/api/auth/enrollment-info",
    "/api/auth/login/begin",
    "/api/auth/login/finish",
    "/api/auth/reauth/begin",
    "/api/auth/reauth/finish",
    "/api/auth/register/begin",
    "/api/auth/register/finish",
    "/api/clock",
    "/api/clock/note",
    "/api/days-off/add",
    "/api/days-off/delete",
    "/api/email/me",
    "/api/email/me/confirm",
    "/api/export/file",
    "/api/export/history",
    "/api/export/preview",
    "/api/export/profiles",
    "/api/export/profiles/deactivate",
    "/api/export/profiles/save",
    "/api/export/steering-groups",
    "/api/export/verify",
    "/api/geocode",
    "/api/hours/contract",
    "/api/hours/contract-type",
    "/api/hours/contract-type/active",
    "/api/hours/contract-type/person",
    "/api/hours/contract-type/update",
    "/api/hours/correct",
    "/api/hours/cost-centre",
    "/api/hours/payroll-number",
    "/api/hours/reopen",
    "/api/hours/reopen-exported",
    "/api/hours/validate",
    "/api/impersonation/start",
    "/api/integrations/keys",
    "/api/integrations/keys/create",
    "/api/integrations/keys/revoke",
    "/api/messages/read",
    "/api/messages/send",
    "/api/messages/withdraw",
    "/api/push/subscribe",
    "/api/push/unsubscribe",
    "/api/setup/check-code",
    "/api/setup/complete",
    "/api/staff/devices/revoke",
    "/api/staff/devices/revoke-one",
    "/api/staff/enrollment/start",
    "/api/staff/enrollment/start-own",
    "/api/staff/enrollment/status",
    "/api/staff/members/add",
    "/api/staff/people/active",
    "/api/staff/people/delete",
    "/api/staff/people/managed-steering-groups/set",
    "/api/staff/people/role",
    "/api/staff/people/sites",
    "/api/staff/people/steering-groups/set",
];

/// The banner polls this one; it is not audited per request.
pub const STATUS_PATH: &str = "/api/impersonation/status";

/// Whether a request may run while the session is in impersonation mode: a function of
/// [`VIEW_ONLY_ALLOWED`], or a page or asset (a GET or HEAD outside `/api/`).
pub fn view_only_allows(method: &Method, path: &str) -> bool {
    VIEW_ONLY_ALLOWED.contains(&path)
        || (!path.starts_with("/api/") && matches!(*method, Method::GET | Method::HEAD))
}

/// The function name stored in the audit row of a request: the path when it is a declared server
/// function, else a constant (the path is chosen by the sender, so never stored as it comes).
pub fn audited_path(path: &str) -> &'static str {
    VIEW_ONLY_ALLOWED
        .iter()
        .chain(KNOWN_REFUSED)
        .find(|known| **known == path)
        .copied()
        .unwrap_or(UNKNOWN_PATH)
}

/// Audit name of a request to something that is no declared server function.
pub const UNKNOWN_PATH: &str = "/api/<unknown>";

/// A reason of 5 to 500 characters, trimmed, by the free text rules.
pub fn validate_reason(reason: &str) -> Result<String> {
    check_look_along_reason(reason)
        .map(str::to_string)
        .map_err(|_| StaffError::Invalid("reason"))
}

fn first_name(display_name: &str) -> String {
    display_name
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

async fn dto(
    env: &StaffEnv<'_>,
    admin_id: Uuid,
    mark: &ImpersonationMark,
    manager: bool,
) -> Result<ImpersonationDto> {
    let target = person::get_person(env.pool, env.keys, mark.target_id)
        .await?
        .ok_or(StaffError::NotFound)?;
    let admin = person::get_person(env.pool, env.keys, admin_id)
        .await?
        .ok_or(StaffError::NotFound)?;
    Ok(ImpersonationDto {
        target_id: target.id,
        target_name: target.display_name,
        target_is_manager: manager,
        admin_first_name: first_name(&admin.display_name),
        expires_at: mark.expires_at,
    })
}

/// Starts looking along as `target_id`. `scope` is the admin's. Refused for anyone who is not an
/// admin, for themselves and for people who are not active employees or managers (HR and admins
/// never), without a passkey check from the last five minutes, with an invalid reason and while
/// the session already looks along as someone.
pub async fn start(
    env: &StaffEnv<'_>,
    session: &Session,
    scope: &StaffScope,
    target_id: Uuid,
    reason: &str,
    reauth: Reauth,
    now: DateTime<Utc>,
) -> Result<ImpersonationDto> {
    if !scope.is_admin() || target_id == scope.person_id {
        return Err(StaffError::Forbidden);
    }
    if let Some(mark) = session::impersonation_mark(session)
        .await
        .map_err(|_| StaffError::Internal)?
    {
        // Only one that is really in force blocks a new start; a leftover mark is replaced.
        let in_force = repo::get(env.pool, mark.id).await?.is_some_and(|r| {
            r.ended_at.is_none() && r.expires_at > now && r.admin_id == scope.person_id
        });
        if in_force {
            return Err(StaffError::Forbidden);
        }
    }
    let kind = repo::target_kind(env.pool, target_id)
        .await?
        .ok_or(StaffError::Forbidden)?;
    require_reauth(reauth)?;
    let reason = validate_reason(reason)?;
    let expires_at = now + Duration::minutes(IMPERSONATION_MAX_MINUTES);
    let mut tx = env
        .pool
        .begin()
        .await
        .map_err(store::repo::RepoError::from)?;
    // One open row per admin: whatever an earlier session left open is closed first.
    for (closed_target, how) in repo::close_open_of_admin(&mut *tx, scope.person_id, now).await? {
        audit::record(
            &mut *tx,
            Some(scope.person_id),
            "impersonation.end",
            "person",
            Some(closed_target),
            &[how.as_str()],
        )
        .await?;
    }
    let id = match repo::start(
        &mut *tx,
        env.keys,
        NewImpersonation {
            admin_id: scope.person_id,
            target_id,
            reason: &reason,
            started_at: now,
            expires_at,
        },
    )
    .await
    {
        Ok(id) => id,
        // A concurrent start of the same admin won.
        Err(store::repo::RepoError::Taken(_)) => return Err(StaffError::Forbidden),
        Err(e) => return Err(e.into()),
    };
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "impersonation.start",
        "person",
        Some(target_id),
        &["reason"],
    )
    .await?;
    tx.commit().await.map_err(store::repo::RepoError::from)?;
    let mark = ImpersonationMark {
        id,
        target_id,
        started_at: now,
        expires_at,
    };
    session::set_impersonation(session, mark.clone())
        .await
        .map_err(|_| StaffError::Internal)?;
    // One passkey check allows one start.
    session::clear_reauth(session)
        .await
        .map_err(|_| StaffError::Internal)?;
    dto(
        env,
        scope.person_id,
        &mark,
        kind == repo::TargetKind::Manager,
    )
    .await
}

/// Stops looking along. Returns the person that was looked along as, `None` when the session did
/// not (any more).
pub async fn end(env: &StaffEnv<'_>, session: &Session) -> Result<Option<Uuid>> {
    session::end_impersonation(env.pool, session, EndReason::Ended)
        .await
        .map(|mark| mark.map(|m| m.target_id))
        .map_err(|e| {
            tracing::error!(error = %e, "ending the impersonation failed");
            StaffError::Internal
        })
}

/// The impersonation in force in this session at `now`, `None` without one. One that ran out is
/// ended here.
pub async fn status(
    env: &StaffEnv<'_>,
    session: &Session,
    now: DateTime<Utc>,
) -> Result<Option<ImpersonationDto>> {
    let internal = |e: session::SessionError| {
        tracing::error!(error = %e, "impersonation status failed");
        StaffError::Internal
    };
    let Some(real) = session::current(env.pool, session)
        .await
        .map_err(internal)?
    else {
        return Ok(None);
    };
    match session::active_impersonation(env.pool, session, &real, now)
        .await
        .map_err(internal)?
    {
        Some((mark, kind)) => Ok(Some(
            dto(
                env,
                real.person_id,
                &mark,
                kind == repo::TargetKind::Manager,
            )
            .await?,
        )),
        None => Ok(None),
    }
}

/// Writes the audit row of a request made while looking along: ids and the function path only.
pub async fn record_request(
    pool: &PgPool,
    admin_id: Uuid,
    target_id: Uuid,
    path: &str,
    refused: bool,
) -> std::result::Result<(), store::repo::RepoError> {
    audit::record(
        pool,
        Some(admin_id),
        if refused {
            "impersonation.refused"
        } else {
            "impersonation.request"
        },
        "person",
        Some(target_id),
        &[audited_path(path)],
    )
    .await
}

/// People and sessions for the tests of this module and of the HTTP guard.
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Arc;

    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use store::repo::role::{self, Role, scope_from_roles};
    use tower_sessions::MemoryStore;

    use super::*;
    use crate::server::session::{SessionKind, SessionUser};

    pub struct Fx {
        pub keys: DataKeys,
        pub blind: BlindIndexKey,
        pub admin: Uuid,
        pub employee: Uuid,
        pub manager: Uuid,
        pub hr: Uuid,
    }

    impl Fx {
        pub async fn new(pool: &PgPool) -> Self {
            let keys = DataKeys::parse(&generate_key_line(1)).unwrap();
            let blind = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
            let site = Uuid::new_v4();
            sqlx::query("INSERT INTO site (id, name, radius_m) VALUES ($1, 'School', 100)")
                .bind(site)
                .execute(pool)
                .await
                .unwrap();
            let mut fx = Self {
                keys,
                blind,
                admin: Uuid::nil(),
                employee: Uuid::nil(),
                manager: Uuid::nil(),
                hr: Uuid::nil(),
            };
            fx.admin = fx.person(pool, "Ada Beheerder", Role::Admin, None).await;
            fx.employee = fx
                .person(pool, "Eva Medewerker", Role::Employee, Some(site))
                .await;
            fx.manager = fx
                .person(pool, "Mia Verantwoordelijke", Role::Manager, Some(site))
                .await;
            fx.hr = fx.person(pool, "Hanne Personeel", Role::Hr, None).await;
            fx
        }

        async fn person(&self, pool: &PgPool, name: &str, role: Role, site: Option<Uuid>) -> Uuid {
            let id = person::create_person(pool, &self.keys, &self.blind, name, None)
                .await
                .unwrap()
                .id;
            role::assign(pool, id, role, site, None).await.unwrap();
            id
        }

        pub fn env<'a>(&'a self, pool: &'a PgPool) -> StaffEnv<'a> {
            StaffEnv {
                pool,
                keys: &self.keys,
                blind: &self.blind,
                app_origin: "https://tijd.example.org",
            }
        }

        pub async fn scope(&self, pool: &PgPool, person_id: Uuid) -> StaffScope {
            let roles = role::roles_of(pool, person_id).await.unwrap();
            scope_from_roles(person_id, &roles).unwrap()
        }

        /// A session of `person_id` (with a passkey row) in `store`, saved so a request can
        /// carry its cookie.
        pub async fn sign_in(
            &self,
            pool: &PgPool,
            store: &MemoryStore,
            person_id: Uuid,
        ) -> Session {
            let passkey_id: Uuid = sqlx::query_scalar(
                "INSERT INTO passkey (person_id, credential_id, credential) \
                 VALUES ($1, $2, '{}'::jsonb) RETURNING id",
            )
            .bind(person_id)
            .bind(Uuid::new_v4().as_bytes().to_vec())
            .fetch_one(pool)
            .await
            .unwrap();
            let session = Session::new(None, Arc::new(store.clone()), None);
            session::set_user(
                &session,
                SessionUser {
                    person_id,
                    kind: SessionKind::Staff,
                    authenticated_at: Utc::now(),
                    passkey_id,
                    impersonated_by: None,
                },
            )
            .await
            .unwrap();
            session.save().await.unwrap();
            session
        }

        /// A passkey check done right now.
        pub fn fresh_reauth(now: DateTime<Utc>) -> Reauth {
            Reauth::new(Some(now), now)
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;
    use store::repo::role::{self, Role};
    use tower_sessions::MemoryStore;

    use super::test_support::Fx;
    use super::*;
    use crate::server::auth;
    use crate::server::session::SessionKind;

    const REASON: &str = "hulp bij het aanmelden";

    async fn admin_session(pool: &PgPool, fx: &Fx) -> (Session, StaffScope) {
        let session = fx.sign_in(pool, &MemoryStore::default(), fx.admin).await;
        (session, fx.scope(pool, fx.admin).await)
    }

    async fn rows(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM impersonation")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn actions(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT action FROM audit_log ORDER BY at, id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    async fn start_now(
        fx: &Fx,
        pool: &PgPool,
        session: &Session,
        scope: &StaffScope,
        target: Uuid,
    ) -> Result<ImpersonationDto> {
        let now = Utc::now();
        start(
            &fx.env(pool),
            session,
            scope,
            target,
            REASON,
            Fx::fresh_reauth(now),
            now,
        )
        .await
    }

    #[test]
    fn reasons_need_five_to_five_hundred_characters_of_plain_text() {
        assert_eq!(validate_reason("  hulp nodig  ").unwrap(), "hulp nodig");
        assert_eq!(validate_reason(&"x".repeat(500)).unwrap().len(), 500);
        let too_long = "x".repeat(501);
        let bad: [&str; 6] = [
            "",
            "    ",
            "abcd",
            &too_long,
            "hulp\u{0007}nodig",
            "hulp\u{202E}nodig",
        ];
        for bad in bad {
            assert_eq!(
                validate_reason(bad),
                Err(StaffError::Invalid("reason")),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn only_listed_reads_and_pages_run_while_looking_along() {
        let post = Method::POST;
        let get = Method::GET;
        for path in [
            "/api/clock/today",
            "/api/hours/my",
            "/api/staff/today",
            "/api/hours/overview",
            "/api/impersonation/end",
            "/api/auth/logout",
        ] {
            assert!(view_only_allows(&post, path), "{path}");
            assert!(view_only_allows(&get, path), "{path}");
        }
        for path in [
            "/api/clock",
            "/api/clock/note",
            "/api/days-off/add",
            "/api/admin/organisation",
            "/api/admin/signals",
            "/api/push/subscribe",
            "/api/push/unsubscribe",
            "/api/staff/enrollment/start",
            "/api/staff/devices/revoke",
            "/api/staff/people/role",
            "/api/hours/correct",
            "/api/messages/send",
            "/api/auth/reauth/finish",
            "/api/impersonation/start",
            "/api/not-a-function-yet",
        ] {
            assert!(!view_only_allows(&post, path), "{path}");
            assert!(!view_only_allows(&get, path), "{path}");
        }
        assert!(view_only_allows(&get, "/"));
        assert!(view_only_allows(&get, "/beheer/mensen"));
        assert!(view_only_allows(&Method::HEAD, "/assets/app.wasm"));
        assert!(!view_only_allows(&post, "/"));
        assert!(!view_only_allows(&Method::DELETE, "/beheer"));
    }

    /// The source of every `src/api` module and its name, from one list.
    macro_rules! api_modules {
        ($($name:literal),* $(,)?) => {
            (
                &[$(include_str!(concat!("../api/", $name, ".rs"))),*],
                &[$($name),*],
            )
        };
    }

    const API_MODULES: (&[&str], &[&str]) = api_modules!(
        "auth",
        "catalogues",
        "clock",
        "days_off",
        "email",
        "export",
        "follow_up",
        "geocode",
        "hours",
        "impersonation",
        "integrations",
        "messages",
        "my_hours",
        "org_config",
        "push",
        "setup",
        "staff",
        "steering_groups",
    );

    /// Every server function route declared under `src/api`.
    fn declared_routes() -> Vec<String> {
        API_MODULES
            .0
            .iter()
            .chain([&include_str!("../api/mod.rs")])
            .flat_map(|source| source.lines())
            .filter_map(|line| {
                let rest = line
                    .strip_prefix("#[post(\"")
                    .or_else(|| line.strip_prefix("#[get(\""))?;
                rest.split('"').next().map(str::to_string)
            })
            .collect()
    }

    #[test]
    fn every_api_module_is_scanned_for_routes() {
        let declared = include_str!("../api/mod.rs");
        let modules: Vec<&str> = declared
            .lines()
            .filter_map(|l| l.strip_prefix("pub mod ")?.strip_suffix(';'))
            .collect();
        assert!(modules.len() > 10);
        for module in modules {
            assert!(
                API_MODULES.1.contains(&module),
                "api/{module}.rs is not in declared_routes"
            );
        }
    }

    #[test]
    fn the_allowlist_names_only_server_functions_that_exist() {
        let routes = declared_routes();
        assert!(routes.len() > 60, "found {} routes", routes.len());
        for allowed in VIEW_ONLY_ALLOWED {
            assert!(routes.iter().any(|r| r == allowed), "{allowed}");
        }
        // Allowed plus refused is exactly what is declared: a new server function must be added
        // to one of the two lists on purpose.
        for route in &routes {
            let listed = VIEW_ONLY_ALLOWED.contains(&route.as_str())
                != KNOWN_REFUSED.contains(&route.as_str());
            assert!(listed, "{route} must be in exactly one of the two lists");
        }
        for known in KNOWN_REFUSED {
            assert!(routes.iter().any(|r| r == known), "{known}");
        }
    }

    #[test]
    fn known_mutations_are_declared_and_refused_and_no_allowed_name_looks_like_one() {
        let routes = declared_routes();
        for route in [
            "/api/clock",
            "/api/clock/note",
            "/api/days-off/add",
            "/api/push/subscribe",
            "/api/push/unsubscribe",
            "/api/staff/enrollment/start",
            "/api/staff/devices/revoke",
            "/api/staff/people/role",
            "/api/hours/correct",
            "/api/messages/send",
            "/api/admin/organisation",
            "/api/auth/reauth/finish",
            "/api/impersonation/start",
        ] {
            assert!(routes.iter().any(|r| r == route), "{route} is declared");
            assert!(!view_only_allows(&Method::POST, route), "{route}");
        }
        let looks_like_a_change = |route: &str| {
            [
                "/save",
                "/add",
                "/delete",
                "/revoke",
                "/create",
                "/send",
                "/withdraw",
                "/correct",
                "/validate",
                "/reopen",
                "/start",
                "/finish",
                "/subscribe",
                "/role",
                "/active",
                "/note",
            ]
            .iter()
            .any(|word| route.contains(word))
        };
        for allowed in VIEW_ONLY_ALLOWED {
            assert!(!looks_like_a_change(allowed), "{allowed}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admins_start(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let session = fx.sign_in(&pool, &MemoryStore::default(), fx.manager).await;
        for who in [fx.manager, fx.hr] {
            let scope = fx.scope(&pool, who).await;
            assert_eq!(
                start_now(&fx, &pool, &session, &scope, fx.employee).await,
                Err(StaffError::Forbidden)
            );
        }
        assert_eq!(rows(&pool).await, 0);
        assert_eq!(session::impersonation_mark(&session).await.unwrap(), None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_admin_self_inactive_and_unknown_targets_are_refused(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        let inactive = fx.employee;
        sqlx::query("UPDATE person SET active = false WHERE id = $1")
            .bind(inactive)
            .execute(&pool)
            .await
            .unwrap();
        for target in [fx.hr, fx.admin, inactive, Uuid::new_v4()] {
            assert_eq!(
                start_now(&fx, &pool, &session, &scope, target).await,
                Err(StaffError::Forbidden),
                "{target}"
            );
        }
        assert_eq!(rows(&pool).await, 0);
        assert!(actions(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_second_admin_is_not_a_target(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        let second = person::create_person(&pool, &fx.keys, &fx.blind, "Tweede Beheerder", None)
            .await
            .unwrap()
            .id;
        role::assign(&pool, second, Role::Admin, None, None)
            .await
            .unwrap();
        assert_eq!(
            start_now(&fx, &pool, &session, &scope, second).await,
            Err(StaffError::Forbidden)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn starting_needs_a_recent_passkey_check_and_a_valid_reason(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        let env = fx.env(&pool);
        let now = Utc::now();
        let run = |reason: &'static str, reauth: Reauth| {
            start(&env, &session, &scope, fx.employee, reason, reauth, now)
        };
        assert_eq!(
            run(REASON, Reauth::new(None, now)).await,
            Err(StaffError::ReauthRequired)
        );
        assert_eq!(
            run(REASON, Reauth::new(Some(now - Duration::minutes(6)), now)).await,
            Err(StaffError::ReauthRequired)
        );
        assert_eq!(
            run("abc", Fx::fresh_reauth(now)).await,
            Err(StaffError::Invalid("reason"))
        );
        assert_eq!(rows(&pool).await, 0);
        assert_eq!(session::impersonation_mark(&session).await.unwrap(), None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_started_impersonation_acts_as_the_target_and_is_audited_without_plaintext(
        pool: PgPool,
    ) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        let info = start_now(&fx, &pool, &session, &scope, fx.employee)
            .await
            .unwrap();
        assert_eq!(info.target_id, fx.employee);
        assert_eq!(info.target_name, "Eva Medewerker");
        assert_eq!(info.admin_first_name, "Ada");
        assert!(!info.target_is_manager);
        assert!(info.expires_at > Utc::now() + Duration::minutes(29));
        assert!(info.expires_at <= Utc::now() + Duration::minutes(30));

        // Reads run as the target; the session's own login stays the admin's.
        let user = session::effective(&pool, &session).await.unwrap().unwrap();
        assert_eq!(user.person_id, fx.employee);
        assert_eq!(user.impersonated_by, Some(fx.admin));
        assert_eq!(user.kind, SessionKind::Employee);
        let real = session::current(&pool, &session).await.unwrap().unwrap();
        assert_eq!((real.person_id, real.impersonated_by), (fx.admin, None));
        // The admin is not an admin as the target: admin-only functions refuse.
        assert!(auth::admin_scope(&pool, &session).await.is_err());

        // A second start while looking along is refused.
        assert_eq!(
            start_now(&fx, &pool, &session, &scope, fx.manager).await,
            Err(StaffError::Forbidden)
        );

        let id: Uuid = sqlx::query_scalar("SELECT id FROM impersonation")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(repo::reason(&pool, &fx.keys, id).await.unwrap(), REASON);
        let dump: String = sqlx::query_scalar(
            "SELECT (SELECT string_agg(i::text, ' ') FROM impersonation i) || ' ' || \
             (SELECT string_agg(a::text, ' ') FROM audit_log a)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!dump.contains("aanmelden"), "plaintext reason in {dump}");
        assert!(!dump.contains("Eva") && !dump.contains("Ada"));
        assert_eq!(actions(&pool).await, vec!["impersonation.start"]);
        let (actor, entity_id): (Option<Uuid>, Option<Uuid>) =
            sqlx::query_as("SELECT actor_id, entity_id FROM audit_log")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((actor, entity_id), (Some(fx.admin), Some(fx.employee)));

        // The status for the banner.
        let status = status(&fx.env(&pool), &session, Utc::now()).await.unwrap();
        assert_eq!(status, Some(info));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_target_gets_a_staff_session(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        let info = start_now(&fx, &pool, &session, &scope, fx.manager)
            .await
            .unwrap();
        assert!(info.target_is_manager);
        let user = session::effective(&pool, &session).await.unwrap().unwrap();
        assert_eq!(user.kind, SessionKind::Staff);
        assert_eq!(user.person_id, fx.manager);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn it_expires_after_thirty_minutes_and_the_admin_is_back(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        let past = Utc::now() - Duration::minutes(31);
        start(
            &fx.env(&pool),
            &session,
            &scope,
            fx.employee,
            REASON,
            Fx::fresh_reauth(past),
            past,
        )
        .await
        .unwrap();
        let user = session::effective(&pool, &session).await.unwrap().unwrap();
        assert_eq!((user.person_id, user.impersonated_by), (fx.admin, None));
        assert_eq!(session::impersonation_mark(&session).await.unwrap(), None);
        let (ended, reason): (Option<DateTime<Utc>>, Option<String>) =
            sqlx::query_as("SELECT ended_at, end_reason FROM impersonation")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(ended.is_some());
        assert_eq!(reason.as_deref(), Some("expired"));
        assert_eq!(
            actions(&pool).await,
            vec!["impersonation.start", "impersonation.end"]
        );
        // Still signed in as the admin, and the status is gone.
        assert_eq!(
            status(&fx.env(&pool), &session, Utc::now()).await.unwrap(),
            None
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn ending_and_signing_out_record_how_it_ended(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        start_now(&fx, &pool, &session, &scope, fx.employee)
            .await
            .unwrap();
        assert_eq!(
            end(&fx.env(&pool), &session).await.unwrap(),
            Some(fx.employee)
        );
        assert_eq!(end(&fx.env(&pool), &session).await.unwrap(), None);
        let user = session::effective(&pool, &session).await.unwrap().unwrap();
        assert_eq!(user.person_id, fx.admin);

        start_now(&fx, &pool, &session, &scope, fx.manager)
            .await
            .unwrap();
        session::end_impersonation(&pool, &session, EndReason::Logout)
            .await
            .unwrap();
        let ended: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            "SELECT target_id, end_reason FROM impersonation WHERE ended_at IS NOT NULL \
             ORDER BY started_at",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            ended,
            vec![
                (fx.employee, Some("ended".to_string())),
                (fx.manager, Some("logout".to_string()))
            ]
        );
        // One end row per impersonation, none for the second `end` call.
        assert_eq!(
            actions(&pool).await,
            vec![
                "impersonation.start",
                "impersonation.end",
                "impersonation.start",
                "impersonation.end"
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn it_ends_when_the_target_is_no_longer_eligible(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        start_now(&fx, &pool, &session, &scope, fx.employee)
            .await
            .unwrap();
        sqlx::query("UPDATE person SET active = false WHERE id = $1")
            .bind(fx.employee)
            .execute(&pool)
            .await
            .unwrap();
        let user = session::effective(&pool, &session).await.unwrap().unwrap();
        assert_eq!(user.person_id, fx.admin);
        let reason: Option<String> = sqlx::query_scalar("SELECT end_reason FROM impersonation")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(reason.as_deref(), Some("revoked"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn it_ends_as_revoked_when_the_admin_loses_the_role(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        start_now(&fx, &pool, &session, &scope, fx.employee)
            .await
            .unwrap();
        sqlx::query("DELETE FROM role_assignment WHERE person_id = $1")
            .bind(fx.admin)
            .execute(&pool)
            .await
            .unwrap();
        let user = session::effective(&pool, &session).await.unwrap().unwrap();
        assert_eq!((user.person_id, user.impersonated_by), (fx.admin, None));
        let reason: Option<String> = sqlx::query_scalar("SELECT end_reason FROM impersonation")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(reason.as_deref(), Some("revoked"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_mark_restored_after_the_end_is_not_trusted(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let (session, scope) = admin_session(&pool, &fx).await;
        start_now(&fx, &pool, &session, &scope, fx.employee)
            .await
            .unwrap();
        let mark = session::impersonation_mark(&session)
            .await
            .unwrap()
            .unwrap();
        end(&fx.env(&pool), &session).await.unwrap();
        // A concurrent request saved an older copy of the session: the mark is back.
        session::set_impersonation(&session, mark).await.unwrap();
        let user = session::effective(&pool, &session).await.unwrap().unwrap();
        assert_eq!((user.person_id, user.impersonated_by), (fx.admin, None));
        assert_eq!(session::impersonation_mark(&session).await.unwrap(), None);
        // A mark of another admin's row does not count either.
        let other = fx.sign_in(&pool, &MemoryStore::default(), fx.admin).await;
        let (_, scope) = admin_session(&pool, &fx).await;
        start_now(&fx, &pool, &other, &scope, fx.employee)
            .await
            .unwrap();
        let stolen = session::impersonation_mark(&other).await.unwrap().unwrap();
        let third = fx.sign_in(&pool, &MemoryStore::default(), fx.manager).await;
        session::set_impersonation(&third, stolen).await.unwrap();
        let user = session::effective(&pool, &third).await.unwrap().unwrap();
        assert_eq!((user.person_id, user.impersonated_by), (fx.manager, None));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_new_start_closes_what_the_admin_left_open_and_one_check_allows_one_start(
        pool: PgPool,
    ) {
        let fx = Fx::new(&pool).await;
        let store = MemoryStore::default();
        let first = fx.sign_in(&pool, &store, fx.admin).await;
        let second = fx.sign_in(&pool, &store, fx.admin).await;
        let scope = fx.scope(&pool, fx.admin).await;
        start_now(&fx, &pool, &first, &scope, fx.employee)
            .await
            .unwrap();
        // The first session lapses without signing out; a start in another session goes on.
        let now = Utc::now();
        session::mark_reauth(&second, fx.admin, now).await.unwrap();
        start_now(&fx, &pool, &second, &scope, fx.manager)
            .await
            .unwrap();
        let open: Vec<Uuid> =
            sqlx::query_scalar("SELECT target_id FROM impersonation WHERE ended_at IS NULL")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(open, vec![fx.manager]);
        let closed: Option<String> =
            sqlx::query_scalar("SELECT end_reason FROM impersonation WHERE target_id = $1")
                .bind(fx.employee)
                .fetch_one(&pool)
                .await
                .unwrap();
        // Closed before its time limit: replaced, and audited like every other end.
        assert_eq!(closed.as_deref(), Some("replaced"));
        let ends: Vec<(Option<Uuid>, Option<Uuid>, Vec<String>)> = sqlx::query_as(
            "SELECT actor_id, entity_id, changed_fields FROM audit_log \
             WHERE action = 'impersonation.end'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            ends,
            vec![(
                Some(fx.admin),
                Some(fx.employee),
                vec!["replaced".to_string()]
            )]
        );
        // The database allows only one open row per admin.
        let again = sqlx::query(
            "INSERT INTO impersonation (id, admin_id, target_id, reason_enc, expires_at) \
             VALUES (gen_random_uuid(), $1, $2, '\\x00', now() + interval '1 hour')",
        )
        .bind(fx.admin)
        .bind(fx.employee)
        .execute(&pool)
        .await;
        assert!(again.is_err());
        // The passkey check was used up by the start.
        assert!(
            !session::reauth_of(&second, fx.admin, now)
                .await
                .unwrap()
                .is_fresh()
        );
    }

    #[test]
    fn the_audit_names_only_declared_functions() {
        assert_eq!(audited_path("/api/clock"), "/api/clock");
        assert_eq!(audited_path("/api/hours/my"), "/api/hours/my");
        assert_eq!(audited_path("/api/clock/"), UNKNOWN_PATH);
        assert_eq!(
            audited_path(&format!("/api/{}", "x".repeat(10_000))),
            UNKNOWN_PATH
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn anonymous_sessions_have_no_impersonation(pool: PgPool) {
        let fx = Fx::new(&pool).await;
        let anonymous = Session::new(None, std::sync::Arc::new(MemoryStore::default()), None);
        assert_eq!(
            status(&fx.env(&pool), &anonymous, Utc::now())
                .await
                .unwrap(),
            None
        );
    }
}
