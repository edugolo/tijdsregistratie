//! Session layer (PostgreSQL store) and typed helpers.
//!
//! Lifetimes: a session that only carries WebAuthn ceremony state (anonymous) lives 10 minutes.
//! Login upgrades it: employees stay signed in for 30 days of inactivity, staff for 12 hours
//! absolute. The expiry is not remembered by tower-sessions between requests, so
//! [`refresh_expiry`] re-applies it on every request. Beyond expiry, a session is only
//! honoured while [`current`] confirms against the database that the person is active, the
//! passkey it signed in with is not revoked and nothing ended the person's sessions since.
//!
//! An admin can look along as an employee or manager (impersonation, view-only). The session
//! keeps the admin's own login ([`current`]); [`effective`] is the person a request acts as.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::PgPool;
use tower_sessions::session_store::ExpiredDeletion;
use tower_sessions::{Expiry, Session, SessionManagerLayer, cookie::SameSite, cookie::time};
use tower_sessions_sqlx_store::PostgresStore;
use uuid::Uuid;

use super::config::AppConfig;
use store::repo::impersonation::{self, EndReason, TargetKind};
use store::repo::{RepoError, audit, person, role};

const USER_KEY: &str = "user";
/// Set once this session entered a valid setup code; lets the wizard use admin-only helpers.
const SETUP_CODE_KEY: &str = "setup_code_ok";
/// Time of the last successful step-up passkey check, bound to the person who did it.
const REAUTH_KEY: &str = "reauth";
/// Impersonation (looking along as someone else) of this session, see [`ImpersonationMark`].
const IMPERSONATION_KEY: &str = "impersonation";
const ANONYMOUS_MINUTES: i64 = 10;
const EMPLOYEE_INACTIVITY_DAYS: i64 = 30;
const STAFF_MAX_HOURS: i64 = 12;
/// A step-up passkey check (re-authentication) stays good for this long.
pub const REAUTH_MAX_MINUTES: i64 = 5;
/// An impersonation ends this long after it started, whatever the admin does.
pub const IMPERSONATION_MAX_MINUTES: i64 = 30;
/// A WebAuthn ceremony must be finished within this time of being started.
const CEREMONY_MAX_AGE_MINUTES: i64 = 5;
const DELETE_EXPIRED_EVERY: StdDuration = StdDuration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionKind {
    Employee,
    Staff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUser {
    pub person_id: Uuid,
    pub kind: SessionKind,
    pub authenticated_at: DateTime<Utc>,
    /// Row id of the passkey this session signed in (or registered) with.
    pub passkey_id: Uuid,
    /// Only set on the effective user of an impersonation (see [`effective`]): the admin who is
    /// looking along as `person_id`. Never stored with the session's own user.
    #[serde(default)]
    pub impersonated_by: Option<Uuid>,
}

/// Failure while checking a session.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session store: {0}")]
    Session(#[from] tower_sessions::session::Error),
    #[error("repository: {0}")]
    Repo(#[from] RepoError),
}

/// Runs the store migration, starts the hourly cleanup of expired sessions and builds the
/// session layer. Must be called inside the tokio runtime.
pub async fn layer(
    pool: PgPool,
    config: &AppConfig,
) -> Result<SessionManagerLayer<PostgresStore>, sqlx::Error> {
    let store = PostgresStore::new(pool);
    store.migrate().await?;
    tokio::spawn(delete_expired_periodically(store.clone()));
    Ok(base_layer(
        store,
        config.cookie_name(),
        config.cookie_secure,
    ))
}

/// The session layer settings shared by the server and its tests.
pub fn base_layer<S: tower_sessions::SessionStore>(
    store: S,
    cookie_name: &'static str,
    secure: bool,
) -> SessionManagerLayer<S> {
    SessionManagerLayer::new(store)
        .with_name(cookie_name)
        .with_path("/")
        .with_http_only(true)
        .with_same_site(SameSite::Lax)
        .with_secure(secure)
        // Slide the expiry on every request; `refresh_expiry` picks the right one per request.
        .with_always_save(true)
        .with_expiry(anonymous_expiry())
}

async fn delete_expired_periodically(store: PostgresStore) {
    let mut interval = tokio::time::interval(DELETE_EXPIRED_EVERY);
    loop {
        interval.tick().await;
        if let Err(e) = store.delete_expired().await {
            tracing::error!(error = %e, "deleting expired sessions failed");
        }
    }
}

fn anonymous_expiry() -> Expiry {
    Expiry::OnInactivity(time::Duration::minutes(ANONYMOUS_MINUTES))
}

/// The expiry a session of `user` (or an anonymous one) gets.
fn expiry_for(user: Option<&SessionUser>) -> Expiry {
    match user {
        None => anonymous_expiry(),
        Some(u) if u.kind == SessionKind::Employee => {
            Expiry::OnInactivity(time::Duration::days(EMPLOYEE_INACTIVITY_DAYS))
        }
        Some(u) => Expiry::AtDateTime(
            time::OffsetDateTime::from_unix_timestamp(
                (u.authenticated_at + Duration::hours(STAFF_MAX_HOURS)).timestamp(),
            )
            .unwrap_or_else(|_| time::OffsetDateTime::now_utc()),
        ),
    }
}

/// Re-applies the expiry that belongs to the session's user and returns that (unvalidated) user.
/// Called on every request.
pub async fn refresh_expiry(session: &Session) -> Option<SessionUser> {
    let user = get_user(session).await.ok().flatten();
    session.set_expiry(Some(expiry_for(user.as_ref())));
    user
}

/// The stored user without any validation; use [`current`] to authenticate a request. A user
/// record from an older format counts as signed out.
pub async fn get_user(
    session: &Session,
) -> Result<Option<SessionUser>, tower_sessions::session::Error> {
    match session.get(USER_KEY).await {
        Err(tower_sessions::session::Error::SerdeJson(_)) => {
            session.flush().await?;
            Ok(None)
        }
        other => other,
    }
}

/// The signed-in user of this session, if the session is still good. A session that fails any
/// check (staff 12 hour limit, person inactive, sessions ended after sign-in, passkey revoked)
/// is cleared.
pub async fn current(
    pool: &PgPool,
    session: &Session,
) -> Result<Option<SessionUser>, SessionError> {
    let Some(user) = get_user(session).await? else {
        return Ok(None);
    };
    let staff_expired = user.kind == SessionKind::Staff
        && Utc::now() - user.authenticated_at > Duration::hours(STAFF_MAX_HOURS);
    if staff_expired
        || !person::session_is_valid(pool, user.person_id, user.passkey_id, user.authenticated_at)
            .await?
    {
        session.flush().await?;
        return Ok(None);
    }
    Ok(Some(user))
}

/// The impersonation a session is in, as stored in the session next to the admin's own login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpersonationMark {
    /// Row id in `impersonation`.
    pub id: Uuid,
    pub target_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// The raw impersonation state of the session. An unreadable record is an error, never "none":
/// the callers that restrict a session in impersonation mode must fail closed.
pub async fn impersonation_mark(
    session: &Session,
) -> Result<Option<ImpersonationMark>, tower_sessions::session::Error> {
    session.get(IMPERSONATION_KEY).await
}

/// Puts the session in impersonation mode.
pub async fn set_impersonation(
    session: &Session,
    mark: ImpersonationMark,
) -> Result<(), tower_sessions::session::Error> {
    session.insert(IMPERSONATION_KEY, mark).await
}

/// Ends the session's impersonation, if any: marks the row ended (once, with an `audit_log`
/// row in the same transaction) and takes the session out of impersonation mode. Returns the
/// mark it ended.
pub async fn end_impersonation(
    pool: &PgPool,
    session: &Session,
    reason: EndReason,
) -> Result<Option<ImpersonationMark>, SessionError> {
    let Some(mark) = impersonation_mark(session).await? else {
        return Ok(None);
    };
    let admin = get_user(session).await?.map(|u| u.person_id);
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| SessionError::Repo(e.into()))?;
    if impersonation::end(&mut *tx, mark.id, Utc::now(), reason).await? {
        audit::record(
            &mut *tx,
            admin,
            "impersonation.end",
            "person",
            Some(mark.target_id),
            &[reason.as_str()],
        )
        .await?;
    }
    tx.commit()
        .await
        .map_err(|e| SessionError::Repo(e.into()))?;
    session
        .remove::<serde_json::Value>(IMPERSONATION_KEY)
        .await?;
    Ok(Some(mark))
}

/// The impersonation of `session` that is still in force at `now`, with the kind of its target.
/// The `impersonation` row is the source of truth: a mark without an open row of this admin for
/// this target is dropped. One that ran out is ended as `expired`; one whose admin lost the admin
/// role or whose target stopped being eligible (deactivated, became HR or admin) as `revoked`.
/// The session is then back to the admin.
pub async fn active_impersonation(
    pool: &PgPool,
    session: &Session,
    real: &SessionUser,
    now: DateTime<Utc>,
) -> Result<Option<(ImpersonationMark, TargetKind)>, SessionError> {
    let Some(mark) = impersonation_mark(session).await? else {
        return Ok(None);
    };
    // The database row decides, not the session: a concurrent request may save an older copy of
    // the session with the mark after it was ended.
    let row = impersonation::get(pool, mark.id).await?.filter(|r| {
        r.ended_at.is_none() && r.admin_id == real.person_id && r.target_id == mark.target_id
    });
    let Some(row) = row else {
        session
            .remove::<serde_json::Value>(IMPERSONATION_KEY)
            .await?;
        return Ok(None);
    };
    if now >= row.expires_at {
        end_impersonation(pool, session, EndReason::Expired).await?;
        return Ok(None);
    }
    let kind = if role::is_admin(pool, real.person_id).await? {
        impersonation::target_kind(pool, mark.target_id).await?
    } else {
        None
    };
    match kind {
        Some(kind) => Ok(Some((mark, kind))),
        None => {
            end_impersonation(pool, session, EndReason::Revoked).await?;
            Ok(None)
        }
    }
}

/// The person this request acts as: the session's own user, or while an admin is looking along
/// the person they look along as (with `impersonated_by` set to the admin). Reads of the app run
/// as this person; step-up checks, signing out and ending the impersonation use [`current`].
pub async fn effective(
    pool: &PgPool,
    session: &Session,
) -> Result<Option<SessionUser>, SessionError> {
    let Some(real) = current(pool, session).await? else {
        return Ok(None);
    };
    Ok(Some(
        match active_impersonation(pool, session, &real, Utc::now()).await? {
            None => real,
            Some((mark, kind)) => SessionUser {
                person_id: mark.target_id,
                kind: match kind {
                    TargetKind::Manager => SessionKind::Staff,
                    TargetKind::Employee => SessionKind::Employee,
                },
                authenticated_at: real.authenticated_at,
                passkey_id: real.passkey_id,
                impersonated_by: Some(real.person_id),
            },
        },
    ))
}

/// Stores the user, cycling the session id (prevents fixation), and upgrades the expiry from
/// the short anonymous one to the one for the user's kind.
pub async fn set_user(
    session: &Session,
    user: SessionUser,
) -> Result<(), tower_sessions::session::Error> {
    session.cycle_id().await?;
    // A step-up check never carries over to another sign-in.
    session.remove::<serde_json::Value>(REAUTH_KEY).await?;
    session
        .remove::<serde_json::Value>(IMPERSONATION_KEY)
        .await?;
    session.set_expiry(Some(expiry_for(Some(&user))));
    session.insert(USER_KEY, user).await
}

#[derive(Serialize, Deserialize)]
struct ReauthMark {
    person_id: Uuid,
    at: DateTime<Utc>,
}

/// Whether the session's person recently proved presence with a passkey again (step-up). The
/// current time is passed in, so tests control the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reauth {
    at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
}

impl Reauth {
    pub fn new(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Self {
        Self { at, now }
    }

    /// Done at most five minutes ago (and not in the future).
    pub fn is_fresh(&self) -> bool {
        self.at.is_some_and(|at| {
            (Duration::zero()..=Duration::minutes(REAUTH_MAX_MINUTES)).contains(&(self.now - at))
        })
    }
}

/// The step-up state of `person_id`'s session at `now`. A mark of another person counts as none.
pub async fn reauth_of(
    session: &Session,
    person_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Reauth, tower_sessions::session::Error> {
    let mark = match session.get::<ReauthMark>(REAUTH_KEY).await {
        Ok(mark) => mark,
        Err(tower_sessions::session::Error::SerdeJson(_)) => None,
        Err(e) => return Err(e),
    };
    Ok(Reauth::new(
        mark.filter(|m| m.person_id == person_id).map(|m| m.at),
        now,
    ))
}

/// Records a successful step-up check of `person_id` at `at`.
pub async fn mark_reauth(
    session: &Session,
    person_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), tower_sessions::session::Error> {
    session
        .insert(REAUTH_KEY, ReauthMark { person_id, at })
        .await
}

/// Forgets the step-up check: it was used up.
pub async fn clear_reauth(session: &Session) -> Result<(), tower_sessions::session::Error> {
    session.remove::<serde_json::Value>(REAUTH_KEY).await?;
    Ok(())
}

/// Remembers that this (anonymous) session entered a valid setup code. It lives and dies with
/// the short anonymous session, and only counts while setup mode lasts.
pub async fn mark_setup_code_ok(session: &Session) -> Result<(), tower_sessions::session::Error> {
    session.insert(SETUP_CODE_KEY, true).await
}

/// Whether this session entered a valid setup code earlier.
pub async fn setup_code_ok(session: &Session) -> bool {
    session
        .get::<bool>(SETUP_CODE_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

pub async fn clear(session: &Session) -> Result<(), tower_sessions::session::Error> {
    session.flush().await
}

#[derive(Serialize, Deserialize)]
struct Ceremony<T> {
    created_at: DateTime<Utc>,
    state: T,
}

/// Stashes WebAuthn ceremony state under `key`, stamped with the current time.
pub async fn put_ceremony<T: Serialize>(
    session: &Session,
    key: &str,
    state: &T,
) -> Result<(), tower_sessions::session::Error> {
    session
        .insert(
            key,
            Ceremony {
                created_at: Utc::now(),
                state,
            },
        )
        .await
}

/// Like [`put_ceremony`] with a chosen start time, to test expiry.
#[cfg(test)]
pub(crate) async fn put_ceremony_at<T: Serialize>(
    session: &Session,
    key: &str,
    state: &T,
    created_at: DateTime<Utc>,
) -> Result<(), tower_sessions::session::Error> {
    session.insert(key, Ceremony { created_at, state }).await
}

/// Takes (removes and returns) the ceremony state stored under `key`. State older than five
/// minutes (or from the future) is dropped and counts as absent.
pub async fn take_ceremony<T: DeserializeOwned>(
    session: &Session,
    key: &str,
) -> Result<Option<T>, tower_sessions::session::Error> {
    let Some(c) = session.remove::<Ceremony<T>>(key).await? else {
        return Ok(None);
    };
    let age = Utc::now() - c.created_at;
    Ok(
        (Duration::zero()..=Duration::minutes(CEREMONY_MAX_AGE_MINUTES))
            .contains(&age)
            .then_some(c.state),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tower_sessions::MemoryStore;

    use super::*;

    fn new_session() -> Session {
        Session::new(None, Arc::new(MemoryStore::default()), None)
    }

    fn user(kind: SessionKind, at: DateTime<Utc>) -> SessionUser {
        SessionUser {
            person_id: Uuid::new_v4(),
            kind,
            authenticated_at: at,
            passkey_id: Uuid::new_v4(),
            impersonated_by: None,
        }
    }

    #[tokio::test]
    async fn fresh_ceremony_is_taken_once() {
        let s = new_session();
        put_ceremony(&s, "k", &"state".to_string()).await.unwrap();
        assert_eq!(
            take_ceremony::<String>(&s, "k").await.unwrap().as_deref(),
            Some("state")
        );
        assert_eq!(take_ceremony::<String>(&s, "k").await.unwrap(), None);
    }

    #[tokio::test]
    async fn stale_and_future_ceremonies_are_rejected() {
        for age in [
            Duration::minutes(5) + Duration::seconds(5),
            Duration::days(1),
        ] {
            let s = new_session();
            put_ceremony_at(&s, "k", &"state".to_string(), Utc::now() - age)
                .await
                .unwrap();
            assert_eq!(take_ceremony::<String>(&s, "k").await.unwrap(), None);
            // Dropped, not left behind for a retry.
            assert_eq!(take_ceremony::<String>(&s, "k").await.unwrap(), None);
        }
        let s = new_session();
        put_ceremony_at(
            &s,
            "k",
            &"state".to_string(),
            Utc::now() + Duration::minutes(2),
        )
        .await
        .unwrap();
        assert_eq!(take_ceremony::<String>(&s, "k").await.unwrap(), None);
        let s = new_session();
        put_ceremony_at(
            &s,
            "k",
            &"state".to_string(),
            Utc::now() - Duration::minutes(4),
        )
        .await
        .unwrap();
        assert!(take_ceremony::<String>(&s, "k").await.unwrap().is_some());
    }

    #[test]
    fn expiry_per_session_kind() {
        assert_eq!(
            expiry_for(None),
            Expiry::OnInactivity(time::Duration::minutes(10))
        );
        let now = Utc::now();
        assert_eq!(
            expiry_for(Some(&user(SessionKind::Employee, now))),
            Expiry::OnInactivity(time::Duration::days(30))
        );
        let Expiry::AtDateTime(end) = expiry_for(Some(&user(SessionKind::Staff, now))) else {
            panic!("staff sessions end at a fixed time");
        };
        assert_eq!(
            end.unix_timestamp(),
            (now + Duration::hours(12)).timestamp()
        );
    }

    #[tokio::test]
    async fn set_user_upgrades_the_anonymous_expiry_and_refresh_keeps_it() {
        let s = new_session();
        put_ceremony(&s, "k", &1u8).await.unwrap();
        s.set_expiry(Some(expiry_for(None)));
        let u = user(SessionKind::Employee, Utc::now());
        set_user(&s, u.clone()).await.unwrap();
        assert_eq!(s.expiry(), Some(expiry_for(Some(&u))));
        // A later request starts with the layer default again; refresh restores the user's.
        s.set_expiry(Some(expiry_for(None)));
        refresh_expiry(&s).await;
        assert_eq!(s.expiry(), Some(expiry_for(Some(&u))));
    }

    #[test]
    fn reauth_is_fresh_for_five_minutes_only() {
        let now = Utc::now();
        let at = |ago: Duration| Reauth::new(Some(now - ago), now).is_fresh();
        assert!(at(Duration::zero()));
        assert!(at(Duration::minutes(5)));
        assert!(!at(Duration::minutes(5) + Duration::seconds(1)));
        assert!(!at(-Duration::seconds(1)));
        assert!(!Reauth::new(None, now).is_fresh());
    }

    #[tokio::test]
    async fn reauth_belongs_to_one_person_and_one_sign_in() {
        let s = new_session();
        let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
        let now = Utc::now();
        assert!(!reauth_of(&s, me, now).await.unwrap().is_fresh());
        mark_reauth(&s, me, now).await.unwrap();
        assert!(reauth_of(&s, me, now).await.unwrap().is_fresh());
        assert!(!reauth_of(&s, other, now).await.unwrap().is_fresh());
        set_user(&s, user(SessionKind::Staff, now)).await.unwrap();
        assert!(!reauth_of(&s, me, now).await.unwrap().is_fresh());
    }

    #[tokio::test]
    async fn unreadable_user_record_counts_as_signed_out() {
        let s = new_session();
        s.insert(USER_KEY, "old format").await.unwrap();
        assert_eq!(get_user(&s).await.unwrap(), None);
    }
}
