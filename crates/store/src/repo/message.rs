//! Internal messages: a short text a staff member sends to one person, one site or the whole
//! organisation. The body is personal free text, so it is encrypted and only decrypted here.
//! Recipients are resolved when they read their inbox ([`inbox_for`], SQL function
//! `message_reaches`): only active people, and nobody gets a message from before they joined. The
//! author never receives their own message. Rows are never deleted: the database only allows
//! withdrawing a message once ([`withdraw`]) and the retention purge ([`purge_bodies`]).

use std::slice;

use chrono::{DateTime, Utc};
use crypto::DataKeys;
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::{RepoError, Result, role};
use crate::crypto_ext::{open_str, seal_str};

const TABLE: &str = "message";
const BODY_COLUMN: &str = "body";
/// The most messages an inbox returns (the oldest unread ones).
pub const INBOX_MAX: i64 = 20;
/// The most messages a "sent" list returns (the newest ones).
pub const SENT_MAX: i64 = 100;

/// Who a message is for. The database checks that `person_id` and `site_id` match the kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Person(Uuid),
    Site(Uuid),
    Organisation,
}

impl Audience {
    /// The `audience` column: `person`, `site` or `organisation`.
    pub fn kind(self) -> &'static str {
        match self {
            Audience::Person(_) => "person",
            Audience::Site(_) => "site",
            Audience::Organisation => "organisation",
        }
    }

    /// The `audience` column and the `person_id` and `site_id` columns.
    fn columns(self) -> (&'static str, Option<Uuid>, Option<Uuid>) {
        match self {
            Audience::Person(id) => ("person", Some(id), None),
            Audience::Site(id) => ("site", None, Some(id)),
            Audience::Organisation => ("organisation", None, None),
        }
    }

    fn from_row(kind: &str, person_id: Option<Uuid>, site_id: Option<Uuid>) -> Result<Self> {
        match (kind, person_id, site_id) {
            ("person", Some(id), None) => Ok(Audience::Person(id)),
            ("site", None, Some(id)) => Ok(Audience::Site(id)),
            ("organisation", None, None) => Ok(Audience::Organisation),
            _ => Err(RepoError::InvalidValue("audience")),
        }
    }
}

/// An unread message of one person's inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxMessage {
    pub id: Uuid,
    pub author_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub body: String,
}

/// One row of a staff member's "sent" list. `recipient_count` and `read_count` are resolved now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    pub id: Uuid,
    pub author_id: Uuid,
    pub audience: Audience,
    pub created_at: DateTime<Utc>,
    pub withdrawn_at: Option<DateTime<Utc>>,
    pub recipient_count: i64,
    pub read_count: i64,
    /// The decrypted body; `None` when it was purged or cannot be decrypted.
    pub body: Option<String>,
}

/// A row of the "sent" list as the database returns it: id, author, audience kind, person, site,
/// created, withdrawn, recipients, read, body.
type SentRow = (
    Uuid,
    Uuid,
    String,
    Option<Uuid>,
    Option<Uuid>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    i64,
    i64,
    Option<Vec<u8>>,
);

/// Who wrote a message and whether it is withdrawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageState {
    pub author_id: Uuid,
    pub withdrawn_at: Option<DateTime<Utc>>,
}

/// Whose messages a "sent" list holds. Person messages of other authors (HR, admins, other
/// managers) are never on a manager's list; HR and admin see everything.
#[derive(Debug, Clone, Copy)]
pub enum SentScope<'a> {
    /// Every message: HR and admin without a site filter.
    All,
    /// A manager: the site messages to `sites` of any author, and every person message `author`
    /// wrote.
    Own { sites: &'a [Uuid], author: Uuid },
    /// One site of the caller: its site messages of any author, and the person messages to people
    /// with a role there; with `author` only the person messages that author wrote (a manager).
    Site { site: Uuid, author: Option<Uuid> },
}

/// Stores a message of `author_id` and returns its id. The caller has checked the audience
/// against the author's scope and the body; it is stored exactly as given.
pub async fn insert<'e>(
    executor: impl PgExecutor<'e>,
    keys: &DataKeys,
    author_id: Uuid,
    audience: Audience,
    body: &str,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let body_enc = seal_str(keys, TABLE, BODY_COLUMN, id, body)?;
    let (kind, person_id, site_id) = audience.columns();
    sqlx::query(
        "INSERT INTO message (id, author_id, audience, person_id, site_id, body_enc) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(author_id)
    .bind(kind)
    .bind(person_id)
    .bind(site_id)
    .bind(body_enc)
    .execute(executor)
    .await?;
    Ok(id)
}

/// The unread, not withdrawn, not purged messages that reach `person_id`, oldest first, at most
/// [`INBOX_MAX`]. The candidates come from an indexable prefilter on the audience (a person
/// message to them, a site message to a site they have a role at, an organisation message); the
/// SQL function `message_reaches` is the final rule on those. Never log the result. A message
/// that cannot be decrypted is logged by id only and left out, so one bad blob cannot break a
/// page.
pub async fn inbox_for(
    pool: &PgPool,
    keys: &DataKeys,
    person_id: Uuid,
) -> Result<Vec<InboxMessage>> {
    let sites = role::role_sites(pool, person_id).await?;
    let rows: Vec<(Uuid, Uuid, DateTime<Utc>, Vec<u8>)> = sqlx::query_as(
        "SELECT m.id, m.author_id, m.created_at, m.body_enc FROM message m \
         WHERE ((m.audience = 'person' AND m.person_id = $1) \
                OR (m.audience = 'site' AND m.site_id = ANY($3)) \
                OR m.audience = 'organisation') \
           AND message_reaches(m, $1) AND m.withdrawn_at IS NULL AND m.body_enc IS NOT NULL \
           AND NOT EXISTS (SELECT 1 FROM message_receipt r \
                           WHERE r.message_id = m.id AND r.person_id = $1) \
         ORDER BY m.created_at, m.id LIMIT $2",
    )
    .bind(person_id)
    .bind(INBOX_MAX)
    .bind(&sites)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, author_id, created_at, blob)| {
            match open_str(keys, TABLE, BODY_COLUMN, id, &blob) {
                Ok(body) => Some(InboxMessage {
                    id,
                    author_id,
                    created_at,
                    body,
                }),
                Err(e) => {
                    tracing::warn!(message_id = %id, error = %e, "message cannot be decrypted; skipped");
                    None
                }
            }
        })
        .collect())
}

/// Records that `person_id` read the messages in `ids` that are in their inbox. Ids of messages
/// that do not reach them (or that are withdrawn or purged) are ignored; a message that was
/// already read stays read. Returns the number of receipts written.
pub async fn mark_read<'e>(
    executor: impl PgExecutor<'e>,
    person_id: Uuid,
    ids: &[Uuid],
) -> Result<u64> {
    if ids.is_empty() {
        return Ok(0);
    }
    let done = sqlx::query(
        "INSERT INTO message_receipt (message_id, person_id) \
         SELECT m.id, $1 FROM message m \
         WHERE m.id = ANY($2) AND message_reaches(m, $1) \
           AND m.withdrawn_at IS NULL AND m.body_enc IS NOT NULL \
         ON CONFLICT DO NOTHING",
    )
    .bind(person_id)
    .bind(ids)
    .execute(executor)
    .await?;
    Ok(done.rows_affected())
}

/// Withdraws the message `id` in the name of `by` at `at`. Returns false when it does not exist
/// or was withdrawn already.
pub async fn withdraw<'e>(
    executor: impl PgExecutor<'e>,
    id: Uuid,
    by: Uuid,
    at: DateTime<Utc>,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE message SET withdrawn_at = $3, withdrawn_by = $2 \
         WHERE id = $1 AND withdrawn_at IS NULL",
    )
    .bind(id)
    .bind(by)
    .bind(at)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// The author and withdrawal state of the message `id`, or `None` when it does not exist. The
/// row stays locked until the transaction ends, so a concurrent withdrawal waits for it.
pub async fn locked_state(conn: &mut PgConnection, id: Uuid) -> Result<Option<MessageState>> {
    let row: Option<(Uuid, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT author_id, withdrawn_at FROM message WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(conn)
            .await?;
    Ok(row.map(|(author_id, withdrawn_at)| MessageState {
        author_id,
        withdrawn_at,
    }))
}

/// Sets `body_enc` to NULL for messages older than `before`. Returns the number of messages
/// purged.
pub async fn purge_bodies<'e>(executor: impl PgExecutor<'e>, before: DateTime<Utc>) -> Result<u64> {
    let done = sqlx::query(
        "UPDATE message SET body_enc = NULL WHERE created_at < $1 AND body_enc IS NOT NULL",
    )
    .bind(before)
    .execute(executor)
    .await?;
    Ok(done.rows_affected())
}

/// The newest [`SENT_MAX`] messages of `scope`, oldest last. `recipient_count` is how many people
/// the message reaches now, `read_count` how many of them have a receipt.
pub async fn sent_for(
    pool: &PgPool,
    keys: &DataKeys,
    scope: SentScope<'_>,
) -> Result<Vec<SentMessage>> {
    // Outside the sites nothing is listed; a person message must then be by `author` when one is
    // given, and go to someone with a role at the sites when `at_sites` is set.
    let (filtered, sites, author, at_sites): (bool, &[Uuid], Option<Uuid>, bool) = match &scope {
        SentScope::All => (false, &[], None, false),
        SentScope::Own { sites, author } => (true, *sites, Some(*author), false),
        SentScope::Site { site, author } => (true, slice::from_ref(site), *author, true),
    };
    let rows: Vec<SentRow> = sqlx::query_as(
        "SELECT m.id, m.author_id, m.audience, m.person_id, m.site_id, m.created_at, \
                m.withdrawn_at, \
                (SELECT count(*) FROM person p WHERE message_reaches(m, p.id)), \
                (SELECT count(*) FROM message_receipt r \
                 WHERE r.message_id = m.id AND message_reaches(m, r.person_id)), \
                m.body_enc \
         FROM message m \
         WHERE NOT $1 OR ( \
               (m.audience = 'site' AND m.site_id = ANY($2)) \
            OR (m.audience = 'person' \
                AND ($3::uuid IS NULL OR m.author_id = $3) \
                AND (NOT $4 OR EXISTS ( \
                       SELECT 1 FROM role_assignment a \
                       WHERE a.person_id = m.person_id AND a.site_id = ANY($2))))) \
         ORDER BY m.created_at DESC, m.id DESC LIMIT $5",
    )
    .bind(filtered)
    .bind(sites)
    .bind(author)
    .bind(at_sites)
    .bind(SENT_MAX)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(
            |(
                id,
                author_id,
                kind,
                person_id,
                site_id,
                created_at,
                withdrawn_at,
                recipient_count,
                read_count,
                body_enc,
            )| {
                let audience = Audience::from_row(&kind, person_id, site_id)?;
                let body = body_enc.and_then(|blob| {
                    match open_str(keys, TABLE, BODY_COLUMN, id, &blob) {
                        Ok(body) => Some(body),
                        Err(e) => {
                            tracing::warn!(message_id = %id, error = %e, "message cannot be decrypted; skipped");
                            None
                        }
                    }
                });
                Ok(SentMessage {
                    id,
                    author_id,
                    audience,
                    created_at,
                    withdrawn_at,
                    recipient_count,
                    read_count,
                    body,
                })
            },
        )
        .collect()
}

/// Test helper. `created_at` cannot be changed afterwards (trigger), so an old row is inserted
/// with its time, the way only time can make it.
#[cfg(test)]
pub(super) async fn insert_backdated(
    pool: &PgPool,
    k: &DataKeys,
    author: Uuid,
    audience: Audience,
    body: &str,
    at: DateTime<Utc>,
) -> Uuid {
    let id = Uuid::new_v4();
    let (kind, person_id, site_id) = audience.columns();
    sqlx::query(
        "INSERT INTO message (id, author_id, audience, person_id, site_id, body_enc, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(author)
    .bind(kind)
    .bind(person_id)
    .bind(site_id)
    .bind(seal_str(k, TABLE, BODY_COLUMN, id, body).unwrap())
    .bind(at)
    .execute(pool)
    .await
    .unwrap();
    id
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};
    use crypto::{BlindIndexKey, generate_key_line};
    use sqlx::PgPool;

    use super::*;
    use crate::repo::person;
    use crate::repo::role::{self, Role};
    use crate::repo::site::{self, SiteInput, ZonePolicy};

    const BODY: &str = "Vergeet de oudercontacten van morgen niet.";
    const AT: fn() -> DateTime<Utc> = || Utc.with_ymd_and_hms(2026, 3, 10, 8, 0, 0).unwrap();

    fn keys() -> DataKeys {
        DataKeys::parse(&generate_key_line(1)).unwrap()
    }

    async fn mk_person(pool: &PgPool, k: &DataKeys, name: &str) -> Uuid {
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();
        person::create_person(pool, k, &b, name, None)
            .await
            .unwrap()
            .id
    }

    async fn mk_site(pool: &PgPool, k: &DataKeys, name: &str) -> Uuid {
        site::create_site(
            pool,
            k,
            &SiteInput {
                name: name.to_string(),
                address: None,
                lat: Some(51.0),
                lng: Some(4.0),
                radius_m: 120.0,
                break_minutes: 30,
                break_after_minutes: 360,
                zone_policy: ZonePolicy::Flag,
                active: true,
            },
        )
        .await
        .unwrap()
        .id
    }

    async fn assign(pool: &PgPool, p: Uuid, role: Role, site: Option<Uuid>) {
        role::assign(pool, p, role, site, None).await.unwrap();
    }

    /// Gives a site role the start it would have had (nothing guards the column).
    async fn backdate(pool: &PgPool, p: Uuid, site: Uuid, role: Role, at: DateTime<Utc>) {
        sqlx::query(
            "UPDATE role_assignment SET created_at = $4 \
             WHERE person_id = $1 AND site_id = $2 AND role = $3",
        )
        .bind(p)
        .bind(site)
        .bind(role.as_str())
        .bind(at)
        .execute(pool)
        .await
        .unwrap();
    }

    /// When, and by whom, the person's one role at the site started.
    async fn started(pool: &PgPool, p: Uuid, site: Uuid) -> (DateTime<Utc>, Option<Uuid>) {
        sqlx::query_as(
            "SELECT created_at, created_by FROM role_assignment \
             WHERE person_id = $1 AND site_id = $2",
        )
        .bind(p)
        .bind(site)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn count(pool: &PgPool, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
    }

    async fn body_enc(pool: &PgPool, id: Uuid) -> Option<Vec<u8>> {
        sqlx::query_scalar("SELECT body_enc FROM message WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn ids(pool: &PgPool, k: &DataKeys, p: Uuid) -> Vec<Uuid> {
        inbox_for(pool, k, p)
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect()
    }

    /// The ids of a "sent" list, in its order.
    async fn listed(pool: &PgPool, k: &DataKeys, scope: SentScope<'_>) -> Vec<Uuid> {
        sent_for(pool, k, scope)
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn body_is_encrypted_bound_to_its_row_and_round_trips(pool: PgPool) {
        let k = keys();
        let author = mk_person(&pool, &k, "Hanna Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let id = insert(&pool, &k, author, Audience::Person(a), BODY)
            .await
            .unwrap();
        let (raw, whole): (Vec<u8>, String) =
            sqlx::query_as("SELECT body_enc, m::text FROM message m WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let needle = b"Vergeet";
        assert!(!raw.windows(needle.len()).any(|w| w == needle));
        assert!(!whole.to_lowercase().contains("oudercontacten"));
        assert!(open_str(&k, TABLE, BODY_COLUMN, id, &raw).is_ok());
        assert!(open_str(&k, TABLE, BODY_COLUMN, Uuid::new_v4(), &raw).is_err());
        let _other = insert(&pool, &k, author, Audience::Person(a), "ander bericht")
            .await
            .unwrap();
        let inbox = inbox_for(&pool, &k, a).await.unwrap();
        assert_eq!(inbox.len(), 2);
        assert_eq!(
            (inbox[0].id, inbox[0].author_id, inbox[0].body.as_str()),
            (id, author, BODY)
        );
        assert_eq!(inbox[1].body, "ander bericht");
        assert!(inbox_for(&pool, &k, author).await.unwrap().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn audience_columns_must_match_the_kind(pool: PgPool) {
        let k = keys();
        let author = mk_person(&pool, &k, "Hanna Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let s = mk_site(&pool, &k, "School A").await;
        for (audience, person_id, site_id) in [
            ("person", None, None),
            ("person", None, Some(s)),
            ("person", Some(a), Some(s)),
            ("site", None, None),
            ("site", Some(a), Some(s)),
            ("site", Some(a), None),
            ("organisation", Some(a), None),
            ("organisation", None, Some(s)),
            ("everyone", None, None),
        ] {
            let r = sqlx::query(
                "INSERT INTO message (author_id, audience, person_id, site_id, body_enc) \
                 VALUES ($1, $2, $3, $4, '\\x00'::bytea)",
            )
            .bind(author)
            .bind(audience)
            .bind(person_id)
            .bind(site_id)
            .execute(&pool)
            .await;
            assert!(r.is_err(), "{audience} {person_id:?} {site_id:?}");
        }
        // withdrawn_at and withdrawn_by go together.
        assert!(
            sqlx::query(
                "INSERT INTO message (author_id, audience, person_id, body_enc, withdrawn_by) \
                 VALUES ($1, 'person', $2, NULL, $1)"
            )
            .bind(author)
            .bind(a)
            .execute(&pool)
            .await
            .is_err()
        );
        assert_eq!(count(&pool, "SELECT count(*) FROM message").await, 0);
        // The audience of a row reads back as it was stored.
        let id = insert(&pool, &k, author, Audience::Organisation, BODY)
            .await
            .unwrap();
        let all = sent_for(&pool, &k, SentScope::All).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].id, all[0].audience), (id, Audience::Organisation));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rows_are_never_edited_or_deleted_except_by_one_withdrawal_and_the_purge(pool: PgPool) {
        let k = keys();
        let author = mk_person(&pool, &k, "Hanna Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let id = insert(&pool, &k, author, Audience::Person(a), BODY)
            .await
            .unwrap();
        for sql in [
            "UPDATE message SET body_enc = '\\x00'::bytea",
            "UPDATE message SET created_at = now()",
            "UPDATE message SET person_id = NULL",
            "UPDATE message SET withdrawn_at = now()",
            "UPDATE message SET withdrawn_by = '00000000-0000-0000-0000-000000000000'::uuid",
            "DELETE FROM message",
            "TRUNCATE message",
        ] {
            assert!(sqlx::query(sql).execute(&pool).await.is_err(), "{sql}");
        }
        // Withdrawing sets both columns, once.
        assert!(withdraw(&pool, id, author, AT()).await.unwrap());
        assert!(
            !withdraw(&pool, id, author, AT() + Duration::hours(1))
                .await
                .unwrap()
        );
        let row: (DateTime<Utc>, Uuid) =
            sqlx::query_as("SELECT withdrawn_at, withdrawn_by FROM message WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row, (AT(), author));
        for sql in [
            "UPDATE message SET withdrawn_at = now()",
            "UPDATE message SET withdrawn_by = NULL, withdrawn_at = NULL",
            "UPDATE message SET withdrawn_at = now(), withdrawn_by = (SELECT id FROM person LIMIT 1)",
        ] {
            assert!(sqlx::query(sql).execute(&pool).await.is_err(), "{sql}");
        }
        assert!(ids(&pool, &k, a).await.is_empty());
        // The purge only empties the body.
        for sql in [
            "UPDATE message SET body_enc = NULL, created_at = now()",
            "UPDATE message SET body_enc = NULL, withdrawn_at = NULL, withdrawn_by = NULL",
        ] {
            assert!(sqlx::query(sql).execute(&pool).await.is_err(), "{sql}");
        }
        sqlx::query("UPDATE message SET body_enc = NULL")
            .execute(&pool)
            .await
            .unwrap();
        assert!(body_enc(&pool, id).await.is_none());
        assert!(
            sqlx::query("UPDATE message SET body_enc = '\\x00'::bytea")
                .execute(&pool)
                .await
                .is_err()
        );
        // A fresh row is purged without being withdrawn; a purged one is not purged again.
        let fresh = insert(&pool, &k, author, Audience::Organisation, BODY)
            .await
            .unwrap();
        assert_eq!(
            purge_bodies(&pool, Utc::now() + Duration::days(1))
                .await
                .unwrap(),
            1
        );
        assert!(body_enc(&pool, fresh).await.is_none());
        assert_eq!(
            purge_bodies(&pool, Utc::now() + Duration::days(1))
                .await
                .unwrap(),
            0
        );
        assert_eq!(count(&pool, "SELECT count(*) FROM message").await, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn inbox_resolves_person_site_and_organisation_and_skips_the_author(pool: PgPool) {
        let k = keys();
        let hr = mk_person(&pool, &k, "Hanna Hr").await;
        let other = mk_person(&pool, &k, "Hugo Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let b = mk_person(&pool, &k, "Bob Employee").await;
        let mgr = mk_person(&pool, &k, "Mia Manager").await;
        let nowhere = mk_person(&pool, &k, "Nora NoRole").await;
        let site_a = mk_site(&pool, &k, "School A").await;
        let site_b = mk_site(&pool, &k, "School B").await;
        assign(&pool, a, Role::Employee, Some(site_a)).await;
        assign(&pool, b, Role::Employee, Some(site_b)).await;
        assign(&pool, mgr, Role::Manager, Some(site_a)).await;

        let to_a = insert(&pool, &k, hr, Audience::Person(a), "aan Eva")
            .await
            .unwrap();
        let to_site = insert(&pool, &k, hr, Audience::Site(site_a), "aan school A")
            .await
            .unwrap();
        let to_org = insert(&pool, &k, hr, Audience::Organisation, "aan iedereen")
            .await
            .unwrap();
        let to_b = insert(&pool, &k, other, Audience::Person(b), "aan Bob")
            .await
            .unwrap();

        assert_eq!(ids(&pool, &k, a).await, [to_a, to_site, to_org]);
        // A site message reaches managers of the site too.
        assert_eq!(ids(&pool, &k, mgr).await, [to_site, to_org]);
        assert_eq!(ids(&pool, &k, b).await, [to_org, to_b]);
        // An organisation message reaches every active person, also one without any role.
        assert_eq!(ids(&pool, &k, nowhere).await, [to_org]);
        // The author never receives their own message.
        assert!(ids(&pool, &k, hr).await.is_empty());
        assert_eq!(ids(&pool, &k, other).await, [to_org]);

        // Recipients are resolved at read time: Eva joins site B later.
        assign(&pool, a, Role::Employee, Some(site_b)).await;
        let to_site_b = insert(&pool, &k, other, Audience::Site(site_b), "aan school B")
            .await
            .unwrap();
        assert_eq!(ids(&pool, &k, a).await, [to_a, to_site, to_org, to_site_b]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn newcomers_do_not_receive_messages_from_before_they_joined(pool: PgPool) {
        let k = keys();
        let hr = mk_person(&pool, &k, "Hanna Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let site_a = mk_site(&pool, &k, "School A").await;
        assign(&pool, a, Role::Employee, Some(site_a)).await;
        // From before anyone existed: an organisation message reaches nobody who is created
        // later, a site message nobody whose role at the site started later.
        let old_org = insert_backdated(
            &pool,
            &k,
            hr,
            Audience::Organisation,
            "oud aan iedereen",
            AT(),
        )
        .await;
        let old_site = insert_backdated(
            &pool,
            &k,
            hr,
            Audience::Site(site_a),
            "oud aan school A",
            AT(),
        )
        .await;
        assert!(ids(&pool, &k, a).await.is_empty());
        // A person message from before is still for them.
        let old_person =
            insert_backdated(&pool, &k, hr, Audience::Person(a), "oud aan Eva", AT()).await;
        assert_eq!(ids(&pool, &k, a).await, [old_person]);

        // From now on: Bob is created after the old organisation message and before the new one.
        let b = mk_person(&pool, &k, "Bob Employee").await;
        let new_org = insert(&pool, &k, hr, Audience::Organisation, "nieuw aan iedereen")
            .await
            .unwrap();
        let new_site = insert(&pool, &k, hr, Audience::Site(site_a), "nieuw aan school A")
            .await
            .unwrap();
        assert_eq!(ids(&pool, &k, a).await, [old_person, new_org, new_site]);
        assert_eq!(ids(&pool, &k, b).await, [new_org]);
        // Bob joins site A after that site message: he does not get it, only the next one.
        assign(&pool, b, Role::Employee, Some(site_a)).await;
        assert_eq!(ids(&pool, &k, b).await, [new_org]);
        let newest_site = insert(
            &pool,
            &k,
            hr,
            Audience::Site(site_a),
            "nieuwst aan school A",
        )
        .await
        .unwrap();
        assert_eq!(ids(&pool, &k, b).await, [new_org, newest_site]);
        assert_eq!(
            ids(&pool, &k, a).await,
            [old_person, new_org, new_site, newest_site]
        );

        // The counts follow the same rule.
        let all = sent_for(&pool, &k, SentScope::All).await.unwrap();
        fn row(list: &[SentMessage], id: Uuid) -> &SentMessage {
            list.iter().find(|m| m.id == id).unwrap()
        }
        assert_eq!(
            (
                row(&all, old_org).recipient_count,
                row(&all, old_site).recipient_count,
                row(&all, old_person).recipient_count,
            ),
            (0, 0, 1)
        );
        assert_eq!(
            (
                row(&all, new_org).recipient_count,
                row(&all, new_site).recipient_count,
                row(&all, newest_site).recipient_count,
            ),
            (2, 1, 2)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_change_of_role_at_the_same_site_keeps_the_older_site_messages(pool: PgPool) {
        let k = keys();
        let hr = mk_person(&pool, &k, "Hanna Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let b = mk_person(&pool, &k, "Bob Employee").await;
        let site_a = mk_site(&pool, &k, "School A").await;
        assign(&pool, a, Role::Employee, Some(site_a)).await;
        let to_site = insert(&pool, &k, hr, Audience::Site(site_a), "aan school A")
            .await
            .unwrap();
        assert_eq!(ids(&pool, &k, a).await, [to_site]);

        // Eva becomes manager of the same site: the moment she joined does not move, so the
        // message from before her promotion stays in her inbox and she still counts as a reader.
        let mut conn = pool.acquire().await.unwrap();
        role::swap_role_at_site(&mut conn, a, site_a, Role::Employee, Role::Manager, None)
            .await
            .unwrap();
        drop(conn);
        let roles = role::roles_of(&pool, a).await.unwrap();
        assert_eq!(
            roles,
            [role::RoleAssignment {
                role: Role::Manager,
                site_id: Some(site_a)
            }]
        );
        assert_eq!(ids(&pool, &k, a).await, [to_site]);
        mark_read(&pool, a, &[to_site]).await.unwrap();
        let all = sent_for(&pool, &k, SentScope::All).await.unwrap();
        let m = all.iter().find(|m| m.id == to_site).unwrap();
        assert_eq!((m.recipient_count, m.read_count), (1, 1));

        // Someone who joins the site after the message still does not get it, whatever role.
        assign(&pool, b, Role::Manager, Some(site_a)).await;
        assert!(ids(&pool, &k, b).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn with_both_roles_at_the_site_the_surviving_row_keeps_the_earliest_start(pool: PgPool) {
        let k = keys();
        let noor = mk_person(&pool, &k, "Noor Hr").await;
        let hr = mk_person(&pool, &k, "Hanna Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let b = mk_person(&pool, &k, "Bob Employee").await;
        let site_a = mk_site(&pool, &k, "School A").await;
        // Eva joined as an employee, added by Noor, before the old message, and became manager,
        // added by Hanna, only after it.
        let joined = AT() - Duration::days(1);
        role::assign(&pool, a, Role::Employee, Some(site_a), Some(noor))
            .await
            .unwrap();
        backdate(&pool, a, site_a, Role::Employee, joined).await;
        let old = insert_backdated(
            &pool,
            &k,
            hr,
            Audience::Site(site_a),
            "oud aan school A",
            AT(),
        )
        .await;
        role::assign(&pool, a, Role::Manager, Some(site_a), Some(hr))
            .await
            .unwrap();
        assert_eq!(ids(&pool, &k, a).await, [old]);

        // Employee becomes manager while both rows exist: the manager row that stays takes the
        // earlier start and with it who added Eva then, so the message from before her manager
        // row stays in her inbox.
        let mut conn = pool.acquire().await.unwrap();
        role::swap_role_at_site(
            &mut conn,
            a,
            site_a,
            Role::Employee,
            Role::Manager,
            Some(hr),
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(
            role::roles_of(&pool, a).await.unwrap(),
            [role::RoleAssignment {
                role: Role::Manager,
                site_id: Some(site_a)
            }]
        );
        assert_eq!(started(&pool, a, site_a).await, (joined, Some(noor)));
        assert_eq!(ids(&pool, &k, a).await, [old]);

        // The other way round. Bob became manager, by Hanna, after the old message; back to
        // employee the row that stays is the older one, so neither its start nor its maker moves.
        let joined_bob = AT() - Duration::days(2);
        role::assign(&pool, b, Role::Employee, Some(site_a), Some(noor))
            .await
            .unwrap();
        backdate(&pool, b, site_a, Role::Employee, joined_bob).await;
        role::assign(&pool, b, Role::Manager, Some(site_a), Some(hr))
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        role::swap_role_at_site(
            &mut conn,
            b,
            site_a,
            Role::Manager,
            Role::Employee,
            Some(noor),
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(
            role::roles_of(&pool, b).await.unwrap(),
            [role::RoleAssignment {
                role: Role::Employee,
                site_id: Some(site_a)
            }]
        );
        assert_eq!(started(&pool, b, site_a).await, (joined_bob, Some(noor)));
        assert_eq!(ids(&pool, &k, b).await, [old]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn inbox_shows_unread_visible_messages_oldest_first_up_to_twenty(pool: PgPool) {
        let k = keys();
        let hr = mk_person(&pool, &k, "Hanna Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let mut all = Vec::new();
        for i in 0..25 {
            all.push(
                insert_backdated(
                    &pool,
                    &k,
                    hr,
                    Audience::Person(a),
                    &format!("bericht {i}"),
                    AT() - Duration::minutes(30 - i),
                )
                .await,
            );
        }
        let (withdrawn, purged) = (all[3], all[7]);
        assert!(withdraw(&pool, withdrawn, hr, AT()).await.unwrap());
        sqlx::query("UPDATE message SET body_enc = NULL WHERE id = $1")
            .bind(purged)
            .execute(&pool)
            .await
            .unwrap();
        let inbox = inbox_for(&pool, &k, a).await.unwrap();
        fn bodies(list: &[InboxMessage]) -> Vec<&str> {
            list.iter().map(|m| m.body.as_str()).collect()
        }
        assert_eq!(bodies(&inbox).len(), INBOX_MAX as usize);
        assert_eq!(
            bodies(&inbox),
            (0..25)
                .filter(|i| *i != 3 && *i != 7)
                .take(20)
                .map(|i| format!("bericht {i}"))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            inbox[0].created_at,
            inbox[1].created_at - Duration::minutes(1)
        );

        // Reading removes messages from the inbox; ids that are not in it change nothing.
        assert_eq!(
            mark_read(&pool, a, &[all[0], all[1], all[24]])
                .await
                .unwrap(),
            3
        );
        assert_eq!(mark_read(&pool, a, &[all[0], all[24]]).await.unwrap(), 0);
        assert_eq!(
            mark_read(&pool, a, &[Uuid::new_v4(), withdrawn, purged])
                .await
                .unwrap(),
            0
        );
        assert_eq!(mark_read(&pool, hr, &[all[2]]).await.unwrap(), 0);
        assert_eq!(mark_read(&pool, a, &[]).await.unwrap(), 0);
        let inbox = inbox_for(&pool, &k, a).await.unwrap();
        assert_eq!(inbox.len(), INBOX_MAX as usize);
        assert_eq!(bodies(&inbox).first(), Some(&"bericht 2"));
        assert_eq!(bodies(&inbox).last(), Some(&"bericht 23"));
        let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM message_receipt")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(receipts, 3);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn receipts_are_append_only(pool: PgPool) {
        let k = keys();
        let hr = mk_person(&pool, &k, "Hanna Hr").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let id = insert(&pool, &k, hr, Audience::Person(a), BODY)
            .await
            .unwrap();
        assert_eq!(mark_read(&pool, a, &[id]).await.unwrap(), 1);
        for sql in [
            "UPDATE message_receipt SET read_at = now()",
            "DELETE FROM message_receipt",
            "TRUNCATE message_receipt",
        ] {
            assert!(sqlx::query(sql).execute(&pool).await.is_err(), "{sql}");
        }
        assert!(
            sqlx::query("INSERT INTO message_receipt (message_id, person_id) VALUES ($1, $2)")
                .bind(id)
                .bind(a)
                .execute(&pool)
                .await
                .is_err()
        );
        assert_eq!(
            count(&pool, "SELECT count(*) FROM message_receipt").await,
            1
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn sent_list_counts_recipients_and_reads_per_audience(pool: PgPool) {
        let k = keys();
        let hr = mk_person(&pool, &k, "Hanna Hr").await;
        let admin = mk_person(&pool, &k, "Ada Admin").await;
        let a = mk_person(&pool, &k, "Eva Employee").await;
        let b = mk_person(&pool, &k, "Bob Employee").await;
        let both = mk_person(&pool, &k, "Bea Both").await;
        let mgr_a = mk_person(&pool, &k, "Mia Manager").await;
        let inactive = mk_person(&pool, &k, "Ian Inactive").await;
        let site_a = mk_site(&pool, &k, "School A").await;
        let site_b = mk_site(&pool, &k, "School B").await;
        assign(&pool, a, Role::Employee, Some(site_a)).await;
        assign(&pool, b, Role::Employee, Some(site_b)).await;
        assign(&pool, both, Role::Employee, Some(site_a)).await;
        assign(&pool, both, Role::Employee, Some(site_b)).await;
        assign(&pool, mgr_a, Role::Manager, Some(site_a)).await;
        assign(&pool, inactive, Role::Employee, Some(site_a)).await;
        person::set_active(&pool, inactive, false).await.unwrap();

        let to_a = insert(&pool, &k, hr, Audience::Person(a), "aan Eva")
            .await
            .unwrap();
        let to_site = insert(&pool, &k, hr, Audience::Site(site_a), "aan school A")
            .await
            .unwrap();
        let to_org = insert(&pool, &k, hr, Audience::Organisation, "aan iedereen")
            .await
            .unwrap();
        let to_both = insert(&pool, &k, admin, Audience::Person(both), "aan Bea")
            .await
            .unwrap();

        // A site message counts everyone with a role at the site who is active, an organisation
        // message every active person but the author.
        fn row(list: &[SentMessage], id: Uuid) -> &SentMessage {
            list.iter().find(|m| m.id == id).unwrap()
        }
        let all = sent_for(&pool, &k, SentScope::All).await.unwrap();
        assert_eq!(
            all.iter().map(|m| m.id).collect::<Vec<_>>(),
            [to_both, to_org, to_site, to_a]
        );
        assert_eq!(
            (row(&all, to_a).recipient_count, row(&all, to_a).read_count),
            (1, 0)
        );
        assert_eq!(
            (
                row(&all, to_site).recipient_count,
                row(&all, to_site).read_count
            ),
            (3, 0)
        );
        assert_eq!(
            (
                row(&all, to_org).recipient_count,
                row(&all, to_org).read_count
            ),
            (5, 0)
        );
        assert_eq!(
            (
                row(&all, to_both).recipient_count,
                row(&all, to_both).read_count
            ),
            (1, 0)
        );
        assert_eq!(row(&all, to_site).audience, Audience::Site(site_a));
        assert_eq!(row(&all, to_a).author_id, hr);
        assert_eq!(row(&all, to_a).body.as_deref(), Some("aan Eva"));
        assert_eq!(row(&all, to_a).withdrawn_at, None);

        mark_read(&pool, a, &[to_a, to_site, to_org]).await.unwrap();
        mark_read(&pool, both, &[to_org, to_both]).await.unwrap();
        let all = sent_for(&pool, &k, SentScope::All).await.unwrap();
        assert_eq!(
            [
                (row(&all, to_a).recipient_count, row(&all, to_a).read_count),
                (
                    row(&all, to_site).recipient_count,
                    row(&all, to_site).read_count
                ),
                (
                    row(&all, to_org).recipient_count,
                    row(&all, to_org).read_count
                ),
                (
                    row(&all, to_both).recipient_count,
                    row(&all, to_both).read_count
                ),
            ],
            [(1, 1), (3, 1), (5, 2), (1, 1)]
        );

        // A deactivated person is no recipient of any audience: the count drops and the inbox is
        // empty, for every audience they were reached by.
        person::set_active(&pool, a, false).await.unwrap();
        let all = sent_for(&pool, &k, SentScope::All).await.unwrap();
        assert_eq!(
            [
                row(&all, to_a).recipient_count,
                row(&all, to_site).recipient_count,
                row(&all, to_org).recipient_count,
            ],
            [0, 2, 4]
        );
        assert!(ids(&pool, &k, a).await.is_empty());
        assert_eq!(mark_read(&pool, a, &[to_site]).await.unwrap(), 0);
        person::set_active(&pool, a, true).await.unwrap();
        let all = sent_for(&pool, &k, SentScope::All).await.unwrap();
        assert_eq!(
            [
                row(&all, to_a).recipient_count,
                row(&all, to_site).recipient_count,
                row(&all, to_org).recipient_count,
            ],
            [1, 3, 5]
        );

        // One site of HR or an admin: the site messages of any author and the person messages to
        // people with a role there, of any author.
        assert_eq!(
            listed(
                &pool,
                &k,
                SentScope::Site {
                    site: site_a,
                    author: None
                }
            )
            .await,
            [to_both, to_site, to_a]
        );
        assert_eq!(
            listed(
                &pool,
                &k,
                SentScope::Site {
                    site: site_b,
                    author: None
                }
            )
            .await,
            [to_both]
        );

        // A manager: the site messages to their sites of any author, and only the person messages
        // they wrote themselves (wherever those people work now).
        assert_eq!(
            listed(
                &pool,
                &k,
                SentScope::Own {
                    sites: &[site_a],
                    author: admin
                }
            )
            .await,
            [to_both, to_site]
        );
        assert_eq!(
            listed(
                &pool,
                &k,
                SentScope::Own {
                    sites: &[site_a],
                    author: hr
                }
            )
            .await,
            [to_site, to_a]
        );
        assert_eq!(
            listed(
                &pool,
                &k,
                SentScope::Own {
                    sites: &[],
                    author: admin
                }
            )
            .await,
            [to_both]
        );
        // The same manager with a site filter: the site messages, and their own person messages
        // to the people of that site.
        assert_eq!(
            listed(
                &pool,
                &k,
                SentScope::Site {
                    site: site_a,
                    author: Some(admin)
                }
            )
            .await,
            [to_both, to_site]
        );
        assert!(
            listed(
                &pool,
                &k,
                SentScope::Site {
                    site: site_b,
                    author: Some(hr)
                }
            )
            .await
            .is_empty()
        );

        // Withdrawal and purge show on the row; the row stays.
        assert!(withdraw(&pool, to_site, hr, AT()).await.unwrap());
        assert_eq!(
            purge_bodies(&pool, Utc::now() + Duration::days(1))
                .await
                .unwrap(),
            4
        );
        let all = sent_for(&pool, &k, SentScope::All).await.unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(row(&all, to_site).withdrawn_at, Some(AT()));
        assert!(all.iter().all(|m| m.body.is_none()));
    }
}
