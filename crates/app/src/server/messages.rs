//! Internal messages behind the `api::messages` server functions. Staff functions take an
//! explicit [`StaffScope`] and check the audience against it themselves; a mutation and its audit
//! row run in one transaction. The body is personal data: it is validated here, stored encrypted
//! by the repository and never logged and never audited. Errors are generic towards the client.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use crypto::DataKeys;
use dioxus::prelude::ServerFnError;
use domain::check_message;
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};
use store::repo::RepoError;
use store::repo::message::{self, Audience, SentScope};
use store::repo::role::{self, StaffScope};
use store::repo::site;
use store::repo::{audit, person};
use uuid::Uuid;

use super::staff::StaffEnv;
use crate::api::messages::{AudienceDto, InboxMessageDto, SentMessageDto};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum MessageError {
    #[error("forbidden")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("invalid input: {0}")]
    Invalid(&'static str),
    #[error("internal error")]
    Internal,
}

pub type Result<T> = std::result::Result<T, MessageError>;

impl From<RepoError> for MessageError {
    fn from(e: RepoError) -> Self {
        match e {
            RepoError::NotFound => Self::NotFound,
            // Repository errors carry no personal data, so they may be logged.
            e => {
                tracing::error!(error = %e, "message operation failed");
                Self::Internal
            }
        }
    }
}

impl From<sqlx::Error> for MessageError {
    fn from(e: sqlx::Error) -> Self {
        RepoError::from(e).into()
    }
}

impl From<MessageError> for ServerFnError {
    fn from(e: MessageError) -> Self {
        let (code, message) = match e {
            MessageError::Forbidden => (403, "forbidden"),
            MessageError::NotFound => (404, "not found"),
            MessageError::Invalid(_) => (400, "invalid input"),
            MessageError::Internal => (500, "internal error"),
        };
        ServerFnError::ServerError {
            message: message.to_string(),
            code,
            details: None,
        }
    }
}

/// The most messages one [`mark_read`] call takes; more is refused before anything is written.
const MARK_READ_MAX: usize = 100;

/// The body of a message: 1 to [`domain::MESSAGE_MAX_CHARS`] characters, trimmed.
pub fn validate_body(body: &str) -> Result<String> {
    check_message(body)
        .map(str::to_string)
        .map_err(|_| MessageError::Invalid("body"))
}

/// Sends `body` to `audience` in the name of `scope`. Managers reach their own sites and the
/// people with a role there; HR and admins also every other person, every active site and the
/// whole organisation. Nobody reaches an inactive person or site, or themselves.
pub async fn send(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    audience: AudienceDto,
    body: &str,
) -> Result<Uuid> {
    let body = validate_body(body)?;
    let mut tx = begin(env).await?;
    let addressee = check_audience(&mut tx, env, scope, audience).await?;
    let id = message::insert(&mut *tx, env.keys, scope.person_id, addressee, &body).await?;
    audit(
        &mut *tx,
        scope,
        "message.sent",
        id,
        &[&format!("audience:{}", addressee.kind())],
    )
    .await?;
    commit(tx).await?;
    Ok(id)
}

/// The audience as the repository stores it, once the scope checks pass. Managers reach their
/// own sites and the people with a role there; HR and admins everyone and everything. Nobody
/// reaches an inactive person or site, or themselves. For a manager, anyone else looks the same
/// as an unknown person or site.
async fn check_audience(
    conn: &mut PgConnection,
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    audience: AudienceDto,
) -> Result<Audience> {
    let everywhere = scope.can_view_all_sites();
    match audience {
        AudienceDto::Organisation if !everywhere => Err(MessageError::Forbidden),
        AudienceDto::Organisation => Ok(Audience::Organisation),
        AudienceDto::Site { site_id } => {
            if !everywhere && !scope.site_ids.contains(&site_id) {
                return Err(MessageError::Forbidden);
            }
            // Under a share lock, so the site cannot be deactivated before this transaction ends.
            let site = site::get_site_for_share(conn, env.keys, site_id)
                .await?
                .ok_or(MessageError::NotFound)?;
            if !site.active {
                return Err(MessageError::Invalid("site"));
            }
            Ok(Audience::Site(site_id))
        }
        AudienceDto::Person { person_id } => {
            if person_id == scope.person_id {
                return Err(MessageError::Invalid("person"));
            }
            if everywhere {
                person::get_person(&mut *conn, env.keys, person_id)
                    .await?
                    .ok_or(MessageError::NotFound)?;
            } else {
                let sites: Vec<Uuid> = role::roles_of(&mut *conn, person_id)
                    .await?
                    .iter()
                    .filter_map(|r| r.site_id)
                    .collect();
                if !sites.iter().any(|s| scope.site_ids.contains(s)) {
                    return Err(MessageError::Forbidden);
                }
            }
            if !person::is_active(&mut *conn, person_id).await? {
                return Err(MessageError::Invalid("person"));
            }
            Ok(Audience::Person(person_id))
        }
    }
}

/// The unread messages of `person_id` (any role), oldest first.
pub async fn inbox(
    pool: &PgPool,
    keys: &DataKeys,
    person_id: Uuid,
) -> Result<Vec<InboxMessageDto>> {
    let rows = message::inbox_for(pool, keys, person_id).await?;
    let authors: Vec<Uuid> = rows.iter().map(|m| m.author_id).collect();
    let names = person::display_names(pool, keys, &authors).await?;
    Ok(rows
        .into_iter()
        .map(|m| InboxMessageDto {
            id: m.id,
            author_first_name: names
                .get(&m.author_id)
                .map_or_else(unknown_name, |name| first_name(name).to_string()),
            created_at: ms(m.created_at),
            body: m.body,
        })
        .collect())
}

/// Marks the messages in `ids` that are in `person_id`'s inbox as read. Other ids change
/// nothing; a message that was read stays read. More than [`MARK_READ_MAX`] ids is refused.
pub async fn mark_read(pool: &PgPool, person_id: Uuid, ids: &[Uuid]) -> Result<()> {
    if ids.len() > MARK_READ_MAX {
        return Err(MessageError::Invalid("ids"));
    }
    message::mark_read(pool, person_id, ids).await?;
    Ok(())
}

/// The sent messages the caller may see, newest first: a manager the site messages to their
/// sites (of any author) and the person messages they wrote themselves; HR and admins all. A
/// person message of HR, an admin or another manager is never on a manager's list. `site_id`
/// limits the list to one site of the scope.
pub async fn sent(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    site_id: Option<Uuid>,
) -> Result<Vec<SentMessageDto>> {
    let everywhere = scope.can_view_all_sites();
    if let Some(s) = site_id
        && !everywhere
        && !scope.site_ids.contains(&s)
    {
        return Err(MessageError::Forbidden);
    }
    let list = match site_id {
        // One site of the caller; a manager also sees only their own person messages there.
        Some(site) => SentScope::Site {
            site,
            author: (!everywhere).then_some(scope.person_id),
        },
        None if everywhere => SentScope::All,
        None => SentScope::Own {
            sites: &scope.site_ids,
            author: scope.person_id,
        },
    };
    let rows = message::sent_for(env.pool, env.keys, list).await?;
    let mut people: Vec<Uuid> = rows.iter().map(|m| m.author_id).collect();
    people.extend(rows.iter().filter_map(|m| match m.audience {
        Audience::Person(id) => Some(id),
        _ => None,
    }));
    let names = person::display_names(env.pool, env.keys, &people).await?;
    let site_names: HashMap<Uuid, String> =
        if rows.iter().any(|m| matches!(m.audience, Audience::Site(_))) {
            site::list_sites(env.pool, env.keys, false)
                .await?
                .into_iter()
                .map(|s| (s.id, s.name))
                .collect()
        } else {
            HashMap::new()
        };
    Ok(rows
        .into_iter()
        .map(|m| {
            let (audience, person_id, site_id) = match m.audience {
                Audience::Person(id) => (AudienceDto::Person { person_id: id }, Some(id), None),
                Audience::Site(id) => (AudienceDto::Site { site_id: id }, None, Some(id)),
                Audience::Organisation => (AudienceDto::Organisation, None, None),
            };
            SentMessageDto {
                id: m.id,
                audience,
                person_name: person_id
                    .map(|id| names.get(&id).cloned().unwrap_or_else(unknown_name)),
                site_name: site_id.and_then(|id| site_names.get(&id).cloned()),
                author_id: m.author_id,
                author_name: names
                    .get(&m.author_id)
                    .cloned()
                    .unwrap_or_else(unknown_name),
                created_at: ms(m.created_at),
                withdrawn_at: m.withdrawn_at.map(ms),
                recipient_count: u32::try_from(m.recipient_count).unwrap_or(u32::MAX),
                read_count: u32::try_from(m.read_count).unwrap_or(u32::MAX),
                body: m.body,
            }
        })
        .collect())
}

/// Withdraws the message `id` at `now`: the author, HR and admins may. A message that is already
/// withdrawn stays as it is.
pub async fn withdraw(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<()> {
    let mut tx = begin(env).await?;
    let Some(state) = message::locked_state(&mut tx, id).await? else {
        return Err(MessageError::NotFound);
    };
    // The author always, whether or not they still manage the site; HR and admins any message.
    // Another manager cannot, whether or not the message is on their list.
    if state.author_id != scope.person_id && !scope.can_view_all_sites() {
        return Err(MessageError::NotFound);
    }
    if state.withdrawn_at.is_some() {
        return Ok(());
    }
    if !message::withdraw(&mut *tx, id, scope.person_id, now).await? {
        return Err(MessageError::Internal);
    }
    audit(
        &mut *tx,
        scope,
        "message.withdrawn",
        id,
        &["withdrawn_at", "withdrawn_by"],
    )
    .await?;
    commit(tx).await?;
    Ok(())
}

/// The first word of a display name: "Jan Peeters" is "Jan" on a card.
/// Shown where a name cannot be read (it could not be decrypted), instead of a blank.
fn unknown_name() -> String {
    fl!(LANGUAGE_LOADER, "person-unknown")
}

fn first_name(display_name: &str) -> &str {
    display_name.split_whitespace().next().unwrap_or_default()
}

fn ms(t: DateTime<Utc>) -> i64 {
    t.timestamp_millis()
}

/// Starts the transaction in which a mutation and its audit row are committed together.
async fn begin(env: &StaffEnv<'_>) -> Result<Transaction<'static, Postgres>> {
    Ok(env.pool.begin().await.map_err(RepoError::from)?)
}

async fn commit(tx: Transaction<'static, Postgres>) -> Result<()> {
    tx.commit().await.map_err(RepoError::from)?;
    Ok(())
}

/// Writes the audit row of a message mutation on `executor` (the mutation's transaction).
async fn audit<'e>(
    executor: impl PgExecutor<'e>,
    scope: &StaffScope,
    action: &str,
    entity_id: Uuid,
    fields: &[&str],
) -> Result<()> {
    audit::record(
        executor,
        Some(scope.person_id),
        action,
        "message",
        Some(entity_id),
        fields,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};
    use crypto::{BlindIndexKey, DataKeys, generate_key_line};
    use sqlx::PgPool;
    use store::repo::location_purge;
    use store::repo::role::Role;
    use store::repo::site::{SiteInput, ZonePolicy};

    use super::*;

    const BODY: &str = "Morgen speelpleinwerking om 9 uur.";
    const AT: fn() -> DateTime<Utc> = || Utc.with_ymd_and_hms(2026, 3, 10, 8, 0, 0).unwrap();
    const ORG: AudienceDto = AudienceDto::Organisation;

    /// An audit row as the test reads it: actor, action, entity, entity id, changed fields.
    type AuditRow = (Option<Uuid>, String, String, Option<Uuid>, Vec<String>);

    struct Keys(DataKeys, BlindIndexKey);

    fn keys() -> Keys {
        Keys(
            DataKeys::parse(&generate_key_line(1)).unwrap(),
            BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        )
    }

    fn env<'a>(pool: &'a PgPool, k: &'a Keys) -> StaffEnv<'a> {
        StaffEnv {
            pool,
            keys: &k.0,
            blind: &k.1,
            app_origin: "https://tijd.example.org",
        }
    }

    fn person(person_id: Uuid) -> AudienceDto {
        AudienceDto::Person { person_id }
    }

    fn site(site_id: Uuid) -> AudienceDto {
        AudienceDto::Site { site_id }
    }

    struct Seed {
        site_a: Uuid,
        site_b: Uuid,
        site_closed: Uuid,
        admin: StaffScope,
        hr: StaffScope,
        mgr_a: StaffScope,
        mgr_b: StaffScope,
        mgr_closed: StaffScope,
        colleague: StaffScope,
        emp_a: Uuid,
        emp_b: Uuid,
        both: Uuid,
        inactive: Uuid,
        nowhere: Uuid,
    }

    async fn mk_person(pool: &PgPool, k: &Keys, name: &str) -> Uuid {
        person::create_person(pool, &k.0, &k.1, name, None)
            .await
            .unwrap()
            .id
    }

    async fn staff(
        pool: &PgPool,
        k: &Keys,
        name: &str,
        role: Role,
        site: Option<Uuid>,
    ) -> StaffScope {
        let id = mk_person(pool, k, name).await;
        role::assign(pool, id, role, site, None).await.unwrap();
        scope(pool, id).await
    }

    async fn scope(pool: &PgPool, id: Uuid) -> StaffScope {
        role::scope_from_roles(id, &role::roles_of(pool, id).await.unwrap()).unwrap()
    }

    /// An employee of `site`: no staff scope, so no [`StaffScope`] either.
    async fn employee(pool: &PgPool, k: &Keys, name: &str, site: Uuid) -> Uuid {
        let id = mk_person(pool, k, name).await;
        role::assign(pool, id, Role::Employee, Some(site), None)
            .await
            .unwrap();
        id
    }

    async fn mk_site(pool: &PgPool, k: &Keys, name: &str, active: bool) -> Uuid {
        site::create_site(
            pool,
            &k.0,
            &SiteInput {
                name: name.to_string(),
                address: None,
                lat: Some(51.0),
                lng: Some(4.0),
                radius_m: 120.0,
                break_minutes: 30,
                break_after_minutes: 360,
                zone_policy: ZonePolicy::Flag,
                active,
            },
        )
        .await
        .unwrap()
        .id
    }

    /// Two active sites and a closed one; ten active people (an admin, HR, the managers of the
    /// sites, a second manager of site A, two employees, one employee of both sites and one
    /// person without any role) and one deactivated employee of site A.
    async fn seed(pool: &PgPool, k: &Keys) -> Seed {
        let site_a = mk_site(pool, k, "School A", true).await;
        let site_b = mk_site(pool, k, "School B", true).await;
        let site_closed = mk_site(pool, k, "Gesloten school", false).await;
        let admin = staff(pool, k, "Ada Admin", Role::Admin, None).await;
        let hr = staff(pool, k, "Hanna Hr", Role::Hr, None).await;
        let mgr_a = staff(pool, k, "Mia Manager", Role::Manager, Some(site_a)).await;
        let mgr_b = staff(pool, k, "Max Manager", Role::Manager, Some(site_b)).await;
        let mgr_closed = staff(pool, k, "Mo Manager", Role::Manager, Some(site_closed)).await;
        let colleague = staff(pool, k, "Coco Collega", Role::Manager, Some(site_a)).await;
        let emp_a = employee(pool, k, "Eva Employee", site_a).await;
        let emp_b = employee(pool, k, "Bob Employee", site_b).await;
        let both = employee(pool, k, "Bea Both", site_a).await;
        role::assign(pool, both, Role::Employee, Some(site_b), None)
            .await
            .unwrap();
        let inactive = employee(pool, k, "Ian Inactive", site_a).await;
        person::set_active(pool, inactive, false).await.unwrap();
        let nowhere = mk_person(pool, k, "Nora NoRole").await;
        Seed {
            site_a,
            site_b,
            site_closed,
            admin,
            hr,
            mgr_a,
            mgr_b,
            mgr_closed,
            colleague,
            emp_a,
            emp_b,
            both,
            inactive,
            nowhere,
        }
    }

    async fn count(pool: &PgPool, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
    }

    async fn receipts(pool: &PgPool, message_id: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM message_receipt WHERE message_id = $1")
            .bind(message_id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn inbox_of(pool: &PgPool, k: &Keys, p: Uuid) -> Vec<InboxMessageDto> {
        inbox(pool, &k.0, p).await.unwrap()
    }

    async fn sent_of(
        env: &StaffEnv<'_>,
        scope: &StaffScope,
        site_id: Option<Uuid>,
    ) -> Vec<SentMessageDto> {
        sent(env, scope, site_id).await.unwrap()
    }

    fn inbox_ids(list: &[InboxMessageDto]) -> Vec<Uuid> {
        list.iter().map(|m| m.id).collect()
    }

    fn sent_ids(list: &[SentMessageDto]) -> Vec<Uuid> {
        list.iter().map(|m| m.id).collect()
    }

    fn bodies(list: &[InboxMessageDto]) -> Vec<&str> {
        list.iter().map(|m| m.body.as_str()).collect()
    }

    fn first_names(list: &[InboxMessageDto]) -> Vec<&str> {
        list.iter().map(|m| m.author_first_name.as_str()).collect()
    }

    fn sent_row(list: &[SentMessageDto], id: Uuid) -> &SentMessageDto {
        list.iter().find(|m| m.id == id).unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manager_sends_only_to_their_own_sites_and_their_people(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        for (audience, what) in [
            (site(s.site_b), "another site"),
            (site(s.site_closed), "a site they do not manage"),
            (site(Uuid::new_v4()), "an unknown site"),
            (person(s.emp_b), "someone of another site"),
            (person(s.nowhere), "someone without roles"),
            (person(Uuid::new_v4()), "an unknown person"),
            (ORG, "the organisation"),
        ] {
            assert_eq!(
                send(&env, &s.mgr_a, audience, BODY).await,
                Err(MessageError::Forbidden),
                "{what}"
            );
        }
        // Nobody sends to an inactive person or site, or to themselves.
        assert_eq!(
            send(&env, &s.mgr_a, person(s.inactive), BODY).await,
            Err(MessageError::Invalid("person"))
        );
        assert_eq!(
            send(&env, &s.mgr_a, person(s.mgr_a.person_id), BODY).await,
            Err(MessageError::Invalid("person"))
        );
        assert_eq!(
            send(&env, &s.mgr_closed, site(s.site_closed), BODY).await,
            Err(MessageError::Invalid("site"))
        );
        assert_eq!(count(&pool, "SELECT count(*) FROM message").await, 0);

        // Their own site, its employees (also one who works elsewhere too) and its other managers.
        send(&env, &s.mgr_a, person(s.emp_a), BODY).await.unwrap();
        send(&env, &s.mgr_a, person(s.both), BODY).await.unwrap();
        send(&env, &s.mgr_a, person(s.colleague.person_id), BODY)
            .await
            .unwrap();
        send(&env, &s.mgr_a, site(s.site_a), BODY).await.unwrap();
        let rows: Vec<AuditRow> = sqlx::query_as(
            "SELECT actor_id, action, entity, entity_id, changed_fields FROM audit_log \
             WHERE entity = 'message' ORDER BY at, id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 4);
        for (row, kind) in rows.iter().zip(["person", "person", "person", "site"]) {
            assert_eq!(row.0, Some(s.mgr_a.person_id));
            assert_eq!(row.1, "message.sent");
            assert!(row.3.is_some());
            assert_eq!(row.4, [format!("audience:{kind}")]);
        }
        // The audit rows name the audience kind, never the text.
        assert!(!format!("{rows:?}").contains("speelplein"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hr_and_admin_reach_every_active_person_site_and_the_organisation(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        for scope in [&s.hr, &s.admin] {
            send(&env, scope, site(s.site_b), BODY).await.unwrap();
            send(&env, scope, person(s.emp_b), BODY).await.unwrap();
            send(&env, scope, ORG, BODY).await.unwrap();
            assert_eq!(
                send(&env, scope, site(s.site_closed), BODY).await,
                Err(MessageError::Invalid("site"))
            );
            assert_eq!(
                send(&env, scope, person(s.inactive), BODY).await,
                Err(MessageError::Invalid("person"))
            );
            assert_eq!(
                send(&env, scope, person(Uuid::new_v4()), BODY).await,
                Err(MessageError::NotFound)
            );
            assert_eq!(
                send(&env, scope, site(Uuid::new_v4()), BODY).await,
                Err(MessageError::NotFound)
            );
        }
        assert_eq!(count(&pool, "SELECT count(*) FROM message").await, 6);
        // An employee has no staff scope at all: the server function refuses them before this
        // logic runs.
        assert!(
            role::scope_from_roles(s.emp_a, &role::roles_of(&pool, s.emp_a).await.unwrap())
                .is_none()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn bodies_are_trimmed_and_checked_before_storing(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        let too_long = "x".repeat(1001);
        for body in [
            "",
            "   ",
            "\n",
            too_long.as_str(),
            "abc\u{200B}",
            "abc\tdef",
        ] {
            assert_eq!(
                send(&env, &s.hr, person(s.emp_a), body).await,
                Err(MessageError::Invalid("body")),
                "{body:?}"
            );
        }
        assert_eq!(count(&pool, "SELECT count(*) FROM message").await, 0);
        let longest = "x".repeat(1000);
        send(&env, &s.hr, person(s.emp_a), &longest).await.unwrap();
        send(&env, &s.hr, person(s.emp_a), &format!("  {BODY}  "))
            .await
            .unwrap();
        let inbox = inbox_of(&pool, &k, s.emp_a).await;
        assert_eq!(bodies(&inbox), [longest.as_str(), BODY]);
        // Errors are generic towards the client.
        for (e, code) in [
            (MessageError::Forbidden, 403),
            (MessageError::NotFound, 404),
            (MessageError::Invalid("body"), 400),
            (MessageError::Internal, 500),
        ] {
            assert!(
                matches!(
                    ServerFnError::from(e),
                    ServerFnError::ServerError { code: c, details: None, .. } if c == code
                ),
                "{code}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_inbox_is_resolved_when_it_is_read_and_never_holds_own_messages(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        let to_a = send(&env, &s.hr, person(s.emp_a), "aan Eva").await.unwrap();
        let to_site = send(&env, &s.hr, site(s.site_a), "aan school A")
            .await
            .unwrap();
        let to_org = send(&env, &s.admin, ORG, "aan iedereen").await.unwrap();
        let to_b = send(&env, &s.hr, person(s.emp_b), "aan Bob").await.unwrap();

        // Oldest first, with the author's first name.
        let eva = inbox_of(&pool, &k, s.emp_a).await;
        assert_eq!(inbox_ids(&eva), [to_a, to_site, to_org]);
        assert_eq!(first_names(&eva), ["Hanna", "Hanna", "Ada"]);
        assert_eq!(bodies(&eva), ["aan Eva", "aan school A", "aan iedereen"]);
        let created: DateTime<Utc> =
            sqlx::query_scalar("SELECT created_at FROM message WHERE id = $1")
                .bind(to_a)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(eva[0].created_at, created.timestamp_millis());
        assert_eq!(
            inbox_ids(&inbox_of(&pool, &k, s.emp_b).await),
            [to_org, to_b]
        );
        // A site message reaches the managers of the site too.
        assert_eq!(
            inbox_ids(&inbox_of(&pool, &k, s.mgr_a.person_id).await),
            [to_site, to_org]
        );
        assert_eq!(
            inbox_ids(&inbox_of(&pool, &k, s.colleague.person_id).await),
            [to_site, to_org]
        );
        // An organisation message reaches every active person, also one without roles.
        assert_eq!(inbox_ids(&inbox_of(&pool, &k, s.nowhere).await), [to_org]);
        // The author never receives their own message: the admin gets nothing at all, HR only
        // the message of the admin.
        assert!(inbox_of(&pool, &k, s.admin.person_id).await.is_empty());
        assert_eq!(
            inbox_ids(&inbox_of(&pool, &k, s.hr.person_id).await),
            [to_org]
        );

        // Recipients are resolved at read time: Eva joins site B later.
        role::assign(&pool, s.emp_a, Role::Employee, Some(s.site_b), None)
            .await
            .unwrap();
        let to_site_b = send(&env, &s.mgr_b, site(s.site_b), "aan school B")
            .await
            .unwrap();
        assert_eq!(
            inbox_ids(&inbox_of(&pool, &k, s.emp_a).await),
            [to_a, to_site, to_org, to_site_b]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn marking_read_is_idempotent_scoped_and_feeds_the_read_counts(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        let to_a = send(&env, &s.hr, person(s.emp_a), "aan Eva").await.unwrap();
        let to_site = send(&env, &s.hr, site(s.site_a), "aan school A")
            .await
            .unwrap();
        let to_org = send(&env, &s.admin, ORG, "aan iedereen").await.unwrap();
        let to_b = send(&env, &s.hr, person(s.emp_b), "aan Bob").await.unwrap();

        // Only messages of the own inbox are marked; unknown and foreign ids change nothing.
        mark_read(&pool, s.emp_a, &[to_a, to_org, to_b, Uuid::new_v4()])
            .await
            .unwrap();
        assert_eq!(inbox_ids(&inbox_of(&pool, &k, s.emp_a).await), [to_site]);
        mark_read(&pool, s.emp_a, &[to_a, to_org]).await.unwrap();
        assert_eq!(receipts(&pool, to_a).await, 1);
        assert_eq!(receipts(&pool, to_org).await, 1);
        assert_eq!(receipts(&pool, to_b).await, 0);

        // Recipients: a site message everyone with a role at the site who is active, an
        // organisation message every active person but the author.
        let all = sent_of(&env, &s.admin, None).await;
        let counts = |list: &[SentMessageDto], id: Uuid| {
            let m = sent_row(list, id);
            (m.recipient_count, m.read_count)
        };
        assert_eq!(counts(&all, to_a), (1, 1));
        assert_eq!(counts(&all, to_site), (4, 0));
        assert_eq!(counts(&all, to_org), (9, 1));
        assert_eq!(counts(&all, to_b), (1, 0));
        mark_read(&pool, s.emp_a, &[to_site]).await.unwrap();
        assert_eq!(
            counts(&sent_of(&env, &s.admin, None).await, to_site),
            (4, 1)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn marking_more_than_a_hundred_messages_read_is_refused(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        let to_a = send(&env, &s.hr, person(s.emp_a), "aan Eva").await.unwrap();
        let mut too_many: Vec<Uuid> = (0..100).map(|_| Uuid::new_v4()).collect();
        too_many.push(to_a);
        assert_eq!(
            mark_read(&pool, s.emp_a, &too_many).await,
            Err(MessageError::Invalid("ids"))
        );
        assert_eq!(receipts(&pool, to_a).await, 0);
        assert_eq!(
            inbox_ids(&inbox_of(&pool, &k, s.emp_a).await),
            [to_a],
            "nothing was marked"
        );
        // A hundred is fine.
        mark_read(&pool, s.emp_a, &too_many[..100]).await.unwrap();
        mark_read(&pool, s.emp_a, &[to_a]).await.unwrap();
        assert_eq!(receipts(&pool, to_a).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_the_author_hr_or_an_admin_withdraws_and_only_once(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        let to_a = send(&env, &s.mgr_a, person(s.emp_a), "aan Eva")
            .await
            .unwrap();
        let to_site = send(&env, &s.hr, site(s.site_a), "aan school A")
            .await
            .unwrap();
        // Another manager cannot, not even for a message they can see.
        assert_eq!(
            withdraw(&env, &s.mgr_b, to_a, AT()).await,
            Err(MessageError::NotFound)
        );
        assert_eq!(
            withdraw(&env, &s.mgr_a, to_site, AT()).await,
            Err(MessageError::NotFound)
        );
        assert_eq!(
            withdraw(&env, &s.admin, Uuid::new_v4(), AT()).await,
            Err(MessageError::NotFound)
        );

        // HR withdraws the manager's message; it leaves the inbox at once.
        withdraw(&env, &s.hr, to_a, AT()).await.unwrap();
        let row: (Option<DateTime<Utc>>, Option<Uuid>) =
            sqlx::query_as("SELECT withdrawn_at, withdrawn_by FROM message WHERE id = $1")
                .bind(to_a)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row, (Some(AT()), Some(s.hr.person_id)));
        assert!(!inbox_ids(&inbox_of(&pool, &k, s.emp_a).await).contains(&to_a));

        // Again changes nothing: same time, one audit row.
        withdraw(&env, &s.mgr_a, to_a, AT() + Duration::hours(1))
            .await
            .unwrap();
        withdraw(&env, &s.hr, to_a, AT() + Duration::hours(2))
            .await
            .unwrap();
        let at: Option<DateTime<Utc>> =
            sqlx::query_scalar("SELECT withdrawn_at FROM message WHERE id = $1")
                .bind(to_a)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(at, Some(AT()));
        let audit: Vec<(String, Vec<String>)> = sqlx::query_as(
            "SELECT action, changed_fields FROM audit_log WHERE entity = 'message' AND entity_id = $1 \
             ORDER BY at, id",
        )
        .bind(to_a)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            audit,
            [
                (
                    "message.sent".to_string(),
                    vec!["audience:person".to_string()]
                ),
                (
                    "message.withdrawn".to_string(),
                    vec!["withdrawn_at".to_string(), "withdrawn_by".to_string()]
                ),
            ]
        );
        // The admin withdraws HR's; the author himself could not (checked above).
        withdraw(&env, &s.admin, to_site, AT()).await.unwrap();
        assert_eq!(
            sent_row(&sent_of(&env, &s.hr, None).await, to_site).withdrawn_at,
            Some(AT().timestamp_millis())
        );
        // A withdrawn message can no longer be read.
        mark_read(&pool, s.emp_a, &[to_a]).await.unwrap();
        assert_eq!(receipts(&pool, to_a).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_promotion_at_the_same_site_keeps_the_older_site_messages(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        let to_site = send(&env, &s.hr, site(s.site_a), "aan school A")
            .await
            .unwrap();
        assert_eq!(inbox_ids(&inbox_of(&pool, &k, s.emp_a).await), [to_site]);

        // Eva becomes manager of her own site. She joined it as an employee before the message,
        // so the message stays in her inbox and she can still read it.
        crate::server::staff::set_person_role(
            &env,
            &s.admin,
            s.emp_a,
            crate::api::staff::RoleDto::Manager,
            Vec::new(),
        )
        .await
        .unwrap();
        assert_eq!(inbox_ids(&inbox_of(&pool, &k, s.emp_a).await), [to_site]);
        mark_read(&pool, s.emp_a, &[to_site]).await.unwrap();
        let all = sent_of(&env, &s.admin, None).await;
        let m = sent_row(&all, to_site);
        assert_eq!((m.recipient_count, m.read_count), (4, 1));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_sent_list_follows_the_scope_and_the_site_filter(pool: PgPool) {
        let k = keys();
        let s = seed(&pool, &k).await;
        let env = env(&pool, &k);
        let m1 = send(&env, &s.mgr_a, site(s.site_a), "1 aan school A")
            .await
            .unwrap();
        let m2 = send(&env, &s.hr, person(s.emp_a), "2 aan Eva")
            .await
            .unwrap();
        let m3 = send(&env, &s.mgr_b, site(s.site_b), "3 aan school B")
            .await
            .unwrap();
        let m4 = send(&env, &s.hr, person(s.emp_b), "4 aan Bob")
            .await
            .unwrap();
        let m5 = send(&env, &s.admin, ORG, "5 aan iedereen").await.unwrap();
        let m6 = send(&env, &s.mgr_a, person(s.both), "6 aan Bea")
            .await
            .unwrap();
        let m7 = send(
            &env,
            &s.hr,
            person(s.colleague.person_id),
            "7 aan de collega",
        )
        .await
        .unwrap();

        // A manager: the site messages to their sites of any author, and the person messages
        // they wrote themselves. HR's person messages (2, 7) are not on their list; their own (6)
        // is. Newest first.
        assert_eq!(sent_ids(&sent_of(&env, &s.mgr_a, None).await), [m6, m1]);
        assert_eq!(
            sent_ids(&sent_of(&env, &s.mgr_a, Some(s.site_a)).await),
            [m6, m1]
        );
        assert_eq!(
            sent(&env, &s.mgr_a, Some(s.site_b)).await,
            Err(MessageError::Forbidden)
        );
        // The second manager of site A wrote nothing: only the site messages.
        assert_eq!(sent_ids(&sent_of(&env, &s.colleague, None).await), [m1]);
        assert_eq!(sent_ids(&sent_of(&env, &s.mgr_b, None).await), [m3]);
        // HR and admins see everything; a site filter keeps the site and its people.
        assert_eq!(
            sent_ids(&sent_of(&env, &s.hr, None).await),
            [m7, m6, m5, m4, m3, m2, m1]
        );
        assert_eq!(
            sent_ids(&sent_of(&env, &s.hr, Some(s.site_b)).await),
            [m6, m4, m3]
        );
        assert_eq!(
            sent_ids(&sent_of(&env, &s.admin, Some(s.site_a)).await),
            [m7, m6, m2, m1]
        );
        assert!(
            sent_of(&env, &s.admin, Some(Uuid::new_v4()))
                .await
                .is_empty()
        );

        // Labels: who, which site, by whom, and the text.
        let all = sent_of(&env, &s.hr, None).await;
        let eva = sent_row(&all, m2);
        assert_eq!(
            (
                eva.audience,
                eva.person_name.as_deref(),
                eva.site_name.as_deref(),
                eva.author_id,
                eva.author_name.as_str(),
                eva.body.as_deref(),
                eva.withdrawn_at,
            ),
            (
                person(s.emp_a),
                Some("Eva Employee"),
                None,
                s.hr.person_id,
                "Hanna Hr",
                Some("2 aan Eva"),
                None,
            )
        );
        let a = sent_row(&all, m1);
        assert_eq!(a.audience, site(s.site_a));
        assert_eq!(
            (a.audience, a.site_name.as_deref()),
            (site(s.site_a), Some("School A"))
        );
        assert_eq!(a.person_name, None);
        assert_eq!(a.author_name, "Mia Manager");
        let org = sent_row(&all, m5);
        assert_eq!(
            (
                org.audience,
                org.person_name.as_deref(),
                org.site_name.as_deref()
            ),
            (ORG, None, None)
        );
        let created: DateTime<Utc> =
            sqlx::query_scalar("SELECT created_at FROM message WHERE id = $1")
                .bind(m1)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(a.created_at, created.timestamp_millis());

        // A purged message stays listed, without its text.
        sqlx::query("UPDATE organisation_settings SET message_retention_days = 0")
            .execute(&pool)
            .await
            .unwrap();
        location_purge::run_location_purge(&pool, Utc::now() + Duration::days(1), None)
            .await
            .unwrap();
        let all = sent_of(&env, &s.admin, None).await;
        assert_eq!(all.len(), 7);
        assert!(all.iter().all(|m| m.body.is_none()));
    }
}
