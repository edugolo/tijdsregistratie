//! Confirming a self-service e-mail address with a code that is mailed to it.
//!
//! A new address waits in `person.email_pending_enc` (the confirmed one is cleared at once). The
//! 6-digit code is never stored: only an HMAC with the blind-index key, bound to the person. It
//! expires after [`CODE_TTL_MINUTES`], allows [`MAX_ATTEMPTS`] tries (a try is counted before the
//! code is compared, so parallel guesses do not help) and at most [`MAX_CODES_PER_DAY`] codes are
//! issued per person per day. Only after a correct code does the address move to `email_enc` with
//! `email_verified_at` filled in; nothing uses an address before that. The HMAC is cleared as soon
//! as the code is used up (confirmed, locked out, removed) and the row is purged a day after it
//! expired ([`purge_expired`]).

use chrono::{DateTime, Duration, Utc};
use crypto::{BlindIndexKey, DataKeys};
use rand::TryRng;
use rand::rngs::SysRng;
use sqlx::PgExecutor;
use sqlx::PgPool;
use uuid::Uuid;

use super::person;
use super::{RepoError, Result};

pub const CODE_DIGITS: usize = 6;
pub const CODE_TTL_MINUTES: i32 = 30;
pub const MAX_ATTEMPTS: i32 = 5;
pub const MAX_CODES_PER_DAY: i32 = 3;

/// A fresh uniformly random code of [`CODE_DIGITS`] digits (with leading zeros).
pub fn generate_code() -> Result<String> {
    let mut bytes = [0u8; 4];
    loop {
        SysRng
            .try_fill_bytes(&mut bytes)
            .map_err(|_| RepoError::InvalidValue("random source"))?;
        let value = u32::from_be_bytes(bytes);
        // 4_294_000_000 = 4294 * 10^6: the largest multiple of 10^6 in a u32, so no bias.
        if value < 4_294_000_000 {
            return Ok(format!("{:06}", value % 1_000_000));
        }
    }
}

/// Whether `text` has the shape of a code: [`CODE_DIGITS`] ASCII digits.
pub fn looks_like_code(text: &str) -> bool {
    text.len() == CODE_DIGITS && text.bytes().all(|b| b.is_ascii_digit())
}

/// The HMAC that is stored instead of the code, bound to the person.
pub fn code_hmac(blind: &BlindIndexKey, person_id: Uuid, code: &str) -> Vec<u8> {
    blind
        .index(&format!("email-code\u{1f}{person_id}\u{1f}{code}"))
        .to_vec()
}

/// Compares without stopping at the first difference.
fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What a person's address is.
#[derive(Clone, PartialEq, Eq)]
pub enum Address {
    None,
    /// Waiting for its code.
    Pending(String),
    Verified(String),
}

impl std::fmt::Debug for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::None => "Address::None",
            Self::Pending(_) => "Address::Pending(..)",
            Self::Verified(_) => "Address::Verified(..)",
        })
    }
}

/// The person's address and whether it is confirmed. Never log it.
pub async fn address_of(pool: &PgPool, keys: &DataKeys, person_id: Uuid) -> Result<Address> {
    if let Some(address) = person::email_of(pool, keys, person_id).await? {
        return Ok(Address::Verified(address));
    }
    Ok(
        match person::pending_email_of(pool, keys, person_id).await? {
            Some(address) => Address::Pending(address),
            None => Address::None,
        },
    )
}

/// How starting a verification went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Started,
    /// [`MAX_CODES_PER_DAY`] codes were issued today already.
    LimitReached,
}

/// Stores `address` as pending (clearing the confirmed one) and `code_hmac` with its expiry,
/// unless the person got [`MAX_CODES_PER_DAY`] codes today already. One transaction, one person
/// at a time.
pub async fn start(
    pool: &PgPool,
    keys: &DataKeys,
    person_id: Uuid,
    address: &str,
    code_hmac: &[u8],
) -> Result<Start> {
    let mut tx = pool.begin().await?;
    // Serialises the codes of one person.
    sqlx::query("SELECT 1 FROM person WHERE id = $1 FOR UPDATE")
        .bind(person_id)
        .fetch_optional(&mut *tx)
        .await?
        .map(|_| ())
        .ok_or(RepoError::NotFound)?;
    let today: Option<i32> = sqlx::query_scalar(
        "SELECT issued_today FROM email_verification \
         WHERE person_id = $1 AND issued_on = current_date",
    )
    .bind(person_id)
    .fetch_optional(&mut *tx)
    .await?;
    let issued = today.unwrap_or(0);
    if issued >= MAX_CODES_PER_DAY {
        tx.rollback().await?;
        return Ok(Start::LimitReached);
    }
    person::set_pending_email(&mut *tx, keys, person_id, address).await?;
    sqlx::query(
        "INSERT INTO email_verification (person_id, code_hmac, expires_at, attempts, issued_on, \
         issued_today) \
         VALUES ($1, $2, now() + make_interval(mins => $3), 0, current_date, $4) \
         ON CONFLICT (person_id) DO UPDATE SET code_hmac = EXCLUDED.code_hmac, \
         expires_at = EXCLUDED.expires_at, attempts = 0, issued_on = EXCLUDED.issued_on, \
         issued_today = EXCLUDED.issued_today",
    )
    .bind(person_id)
    .bind(code_hmac)
    .bind(CODE_TTL_MINUTES)
    .bind(issued + 1)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Start::Started)
}

/// What came of a code that was entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// Right: the pending address is now the confirmed one.
    Confirmed,
    Wrong,
    /// No code waits, or it is older than [`CODE_TTL_MINUTES`].
    Expired,
    /// [`MAX_ATTEMPTS`] tries are used: a new code is needed.
    Locked,
}

/// Checks `code` against the waiting one (by HMAC). The try is counted first and kept also when
/// the code is wrong. A right code moves the pending address to the confirmed one and uses the
/// code up.
pub async fn confirm(
    pool: &PgPool,
    keys: &DataKeys,
    blind: &BlindIndexKey,
    person_id: Uuid,
    code: &str,
) -> Result<Check> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM person WHERE id = $1 FOR UPDATE")
        .bind(person_id)
        .fetch_optional(&mut *tx)
        .await?
        .map(|_| ())
        .ok_or(RepoError::NotFound)?;
    let row: Option<(Option<Vec<u8>>, i32, bool)> = sqlx::query_as(
        "SELECT code_hmac, attempts, expires_at > now() FROM email_verification \
         WHERE person_id = $1",
    )
    .bind(person_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((stored, attempts, fresh)) = row else {
        return Ok(Check::Expired);
    };
    if !fresh {
        return Ok(Check::Expired);
    }
    if attempts >= MAX_ATTEMPTS {
        return Ok(Check::Locked);
    }
    let Some(stored) = stored else {
        return Ok(Check::Expired);
    };
    // The last try also clears the code, right or wrong.
    sqlx::query(
        "UPDATE email_verification SET attempts = attempts + 1, \
         code_hmac = CASE WHEN attempts + 1 >= $2 THEN NULL ELSE code_hmac END \
         WHERE person_id = $1",
    )
    .bind(person_id)
    .bind(MAX_ATTEMPTS)
    .execute(&mut *tx)
    .await?;
    if !same_bytes(&stored, &code_hmac(blind, person_id, code)) {
        tx.commit().await?;
        return Ok(Check::Wrong);
    }
    let Some(address) = person::pending_email_of(&mut *tx, keys, person_id).await? else {
        tx.commit().await?;
        return Ok(Check::Expired);
    };
    person::set_email(&mut *tx, keys, person_id, Some(&address)).await?;
    // Used up: no HMAC left (the count of codes issued today stays).
    sqlx::query(
        "UPDATE email_verification SET code_hmac = NULL, expires_at = now() WHERE person_id = $1",
    )
    .bind(person_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Check::Confirmed)
}

/// Removes the person's address, pending and confirmed, and uses up the tries of a waiting code.
/// The count of codes issued today is kept: removing and adding again gives no more codes.
pub async fn remove(pool: &PgPool, person_id: Uuid) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE person SET email_enc = NULL, email_verified_at = NULL, email_pending_enc = NULL \
         WHERE id = $1",
    )
    .bind(person_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE email_verification SET attempts = $2, code_hmac = NULL WHERE person_id = $1",
    )
    .bind(person_id)
    .bind(MAX_ATTEMPTS)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Removes the rows whose code expired more than a day before `now`: nothing is left to count
/// (the codes of today are never that old). Returns how many.
pub async fn purge_expired<'e>(db: impl PgExecutor<'e>, now: DateTime<Utc>) -> Result<u64> {
    let done = sqlx::query("DELETE FROM email_verification WHERE expires_at < $1")
        .bind(now - Duration::days(1))
        .execute(db)
        .await?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use crypto::generate_key_line;

    use super::*;

    struct Fixture {
        keys: DataKeys,
        blind: BlindIndexKey,
    }

    fn fixture() -> Fixture {
        Fixture {
            keys: DataKeys::parse(&generate_key_line(1)).unwrap(),
            blind: BlindIndexKey::parse(&generate_key_line(1)).unwrap(),
        }
    }

    async fn person_id(pool: &PgPool, f: &Fixture) -> Uuid {
        person::create_person(pool, &f.keys, &f.blind, "Jan Peeters", None)
            .await
            .unwrap()
            .id
    }

    async fn issue(pool: &PgPool, f: &Fixture, p: Uuid, address: &str, code: &str) -> Start {
        start(pool, &f.keys, p, address, &code_hmac(&f.blind, p, code))
            .await
            .unwrap()
    }

    async fn try_code(pool: &PgPool, f: &Fixture, p: Uuid, code: &str) -> Check {
        confirm(pool, &f.keys, &f.blind, p, code).await.unwrap()
    }

    async fn stored_hmacs(pool: &PgPool) -> Vec<Option<Vec<u8>>> {
        sqlx::query_scalar("SELECT code_hmac FROM email_verification")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[test]
    fn codes_are_six_digits_and_the_shape_check_agrees() {
        for _ in 0..50 {
            assert!(looks_like_code(&generate_code().unwrap()));
        }
        for bad in ["", "12345", "1234567", "12345a", " 12345"] {
            assert!(!looks_like_code(bad), "{bad:?}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_pending_address_is_not_used_until_the_right_code_confirms_it(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f).await;
        assert_eq!(address_of(&pool, &f.keys, p).await.unwrap(), Address::None);
        assert_eq!(
            issue(&pool, &f, p, "jan@example.org", "123456").await,
            Start::Started
        );
        assert_eq!(
            address_of(&pool, &f.keys, p).await.unwrap(),
            Address::Pending("jan@example.org".into())
        );
        assert_eq!(person::email_of(&pool, &f.keys, p).await.unwrap(), None);

        assert_eq!(try_code(&pool, &f, p, "000000").await, Check::Wrong);
        assert_eq!(person::email_of(&pool, &f.keys, p).await.unwrap(), None);
        assert_eq!(try_code(&pool, &f, p, "123456").await, Check::Confirmed);
        assert_eq!(stored_hmacs(&pool).await, vec![None], "the HMAC is cleared");
        assert_eq!(
            address_of(&pool, &f.keys, p).await.unwrap(),
            Address::Verified("jan@example.org".into())
        );
        // The code is used up.
        assert_eq!(try_code(&pool, &f, p, "123456").await, Check::Expired);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_code_is_stored_only_as_an_hmac_and_the_address_encrypted(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f).await;
        issue(&pool, &f, p, "jan@example.org", "482913").await;
        let dump: String = sqlx::query_scalar(
            "SELECT (SELECT string_agg(v::text, ' ') FROM email_verification v) || ' ' || \
             (SELECT string_agg(t::text, ' ') FROM person t)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(dump.contains(&p.to_string()), "the dump covers both tables");
        assert!(!dump.contains("482913"), "the code is in the database");
        assert!(!dump.contains("jan@example.org"));
        let stored: Vec<u8> = sqlx::query_scalar("SELECT code_hmac FROM email_verification")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored, code_hmac(&f.blind, p, "482913"));
        assert_ne!(stored, code_hmac(&f.blind, Uuid::new_v4(), "482913"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_code_expires_and_five_wrong_tries_lock_it(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f).await;
        issue(&pool, &f, p, "jan@example.org", "123456").await;
        sqlx::query("UPDATE email_verification SET expires_at = now() - interval '1 second'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(try_code(&pool, &f, p, "123456").await, Check::Expired);

        issue(&pool, &f, p, "jan@example.org", "123456").await;
        for _ in 0..MAX_ATTEMPTS {
            assert_eq!(try_code(&pool, &f, p, "999999").await, Check::Wrong);
        }
        // Even the right code is refused now, and none is kept.
        assert_eq!(try_code(&pool, &f, p, "123456").await, Check::Locked);
        assert_eq!(stored_hmacs(&pool).await, vec![None]);
        assert_eq!(person::email_of(&pool, &f.keys, p).await.unwrap(), None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn at_most_three_codes_a_day(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f).await;
        for n in 0..MAX_CODES_PER_DAY {
            assert_eq!(
                issue(&pool, &f, p, "jan@example.org", &format!("00000{n}")).await,
                Start::Started
            );
        }
        assert_eq!(
            issue(&pool, &f, p, "jan@example.org", "111111").await,
            Start::LimitReached
        );
        // The refused code did not replace the last good one.
        assert_eq!(try_code(&pool, &f, p, "000002").await, Check::Confirmed);
        // Tomorrow it works again.
        sqlx::query("UPDATE email_verification SET issued_on = current_date - 1")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            issue(&pool, &f, p, "els@example.org", "222222").await,
            Start::Started
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn changing_the_address_clears_the_confirmed_one_and_removing_clears_all(pool: PgPool) {
        let f = fixture();
        let p = person_id(&pool, &f).await;
        issue(&pool, &f, p, "jan@example.org", "123456").await;
        try_code(&pool, &f, p, "123456").await;
        issue(&pool, &f, p, "nieuw@example.org", "654321").await;
        assert_eq!(person::email_of(&pool, &f.keys, p).await.unwrap(), None);
        assert_eq!(
            address_of(&pool, &f.keys, p).await.unwrap(),
            Address::Pending("nieuw@example.org".into())
        );
        assert!(stored_hmacs(&pool).await[0].is_some());
        remove(&pool, p).await.unwrap();
        assert_eq!(stored_hmacs(&pool).await, vec![None]);
        assert_eq!(address_of(&pool, &f.keys, p).await.unwrap(), Address::None);
        assert_eq!(try_code(&pool, &f, p, "654321").await, Check::Locked);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rows_are_purged_a_day_after_their_code_expired(pool: PgPool) {
        let f = fixture();
        let old = person_id(&pool, &f).await;
        let recent = person_id(&pool, &f).await;
        issue(&pool, &f, old, "jan@example.org", "123456").await;
        issue(&pool, &f, recent, "els@example.org", "654321").await;
        sqlx::query(
            "UPDATE email_verification SET expires_at = now() - interval '2 days' \
             WHERE person_id = $1",
        )
        .bind(old)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE email_verification SET expires_at = now() - interval '2 hours' \
             WHERE person_id = $1",
        )
        .bind(recent)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(purge_expired(&pool, Utc::now()).await.unwrap(), 1);
        let left: Vec<Uuid> = sqlx::query_scalar("SELECT person_id FROM email_verification")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(left, vec![recent]);
    }
}
