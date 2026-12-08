//! Key rotation: re-encrypts blobs that are not on the current key version, in batches.
//!
//! `time_event.location_enc`, `clock_note.note_enc`, `message.body_enc` and
//! `correction.reason_enc`, `export_batch_supersession.reason_enc` and `impersonation.reason_enc` are deliberately not rotated: those tables are append-only (triggers
//! only allow nulling a location, a note or a message text). Locations, notes and message texts
//! are purged after their retention period; correction, supersession and impersonation reasons are kept.

use anyhow::Result;
use crypto::{Aad, DataKeys};
use sqlx::PgPool;
use store::repo::settings;
use uuid::Uuid;

/// (table, column, aad column name) of every rotatable encrypted field.
const FIELDS: [(&str, &str, &str); 6] = [
    ("person", "display_name_enc", "display_name"),
    ("person", "email_enc", "email"),
    ("site", "address_enc", "address"),
    ("push_subscription", "endpoint_enc", "endpoint"),
    ("push_subscription", "keys_enc", "keys"),
    ("person", "email_pending_enc", "email_pending"),
];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RotateReport {
    pub person_display_name: u64,
    pub person_email: u64,
    pub site_address: u64,
    /// Endpoints and keys of push subscriptions together.
    pub push_subscription: u64,
    /// The SMTP user name and password of the e-mail settings.
    pub smtp_secrets: u64,
}

pub async fn rotate(pool: &PgPool, keys: &DataKeys, batch: i64) -> Result<RotateReport> {
    let mut counts = [0u64; 6];
    for (i, (table, column, aad_column)) in FIELDS.into_iter().enumerate() {
        counts[i] = rotate_field(pool, keys, table, column, aad_column, batch).await?;
    }
    Ok(RotateReport {
        person_display_name: counts[0],
        person_email: counts[1] + counts[5],
        site_address: counts[2],
        push_subscription: counts[3] + counts[4],
        smtp_secrets: rotate_smtp_secrets(pool, keys).await?,
    })
}

/// Re-seals the SMTP user name and password of the settings row (id 1, not a uuid, so it cannot go
/// through [`rotate_field`]) with the associated data the server uses (`smtp_secret_aad`).
async fn rotate_smtp_secrets(pool: &PgPool, keys: &DataKeys) -> Result<u64> {
    let current = keys.current_version();
    let mut tx = pool.begin().await?;
    let mut total = 0;
    for (column, aad_column) in settings::SMTP_SECRET_COLUMNS {
        // column comes from the constant list, never from input
        let blob: Option<Option<Vec<u8>>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT {column} FROM organisation_settings WHERE id = 1 FOR UPDATE"
        )))
        .fetch_optional(&mut *tx)
        .await?;
        let Some(blob) = blob.flatten().filter(|b| b.first() != Some(&current)) else {
            continue;
        };
        let fresh = keys.reencrypt(&blob, &settings::smtp_secret_aad(aad_column)?)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE organisation_settings SET {column} = $1 WHERE id = 1"
        )))
        .bind(fresh)
        .execute(&mut *tx)
        .await?;
        total += 1;
    }
    tx.commit().await?;
    Ok(total)
}

async fn rotate_field(
    pool: &PgPool,
    keys: &DataKeys,
    table: &str,
    column: &str,
    aad_column: &str,
    batch: i64,
) -> Result<u64> {
    // table and column come from the constant list above, never from input
    let select = format!(
        "SELECT id, {column} FROM {table} \
         WHERE {column} IS NOT NULL AND get_byte({column}, 0) <> $1 \
         ORDER BY id LIMIT $2 FOR UPDATE"
    );
    let update = format!("UPDATE {table} SET {column} = $2 WHERE id = $1");
    let current = i32::from(keys.current_version());
    let mut total = 0;
    loop {
        let mut tx = pool.begin().await?;
        let rows: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(sqlx::AssertSqlSafe(select.as_str()))
            .bind(current)
            .bind(batch)
            .fetch_all(&mut *tx)
            .await?;
        if rows.is_empty() {
            return Ok(total);
        }
        for (id, blob) in &rows {
            let aad = Aad::new(table, aad_column, *id)?;
            let fresh = keys.reencrypt(blob, &aad)?;
            sqlx::query(sqlx::AssertSqlSafe(update.as_str()))
                .bind(id)
                .bind(fresh)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        total += rows.len() as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::{BlindIndexKey, generate_key_line};
    use store::crypto_ext::{open_str, seal_str};
    use store::repo::person;
    use store::repo::site::{self, SiteInput, ZonePolicy};

    fn site_input() -> SiteInput {
        SiteInput {
            name: "Voorbeeldschool".into(),
            address: Some("Voorbeeldstraat 1".into()),
            lat: Some(51.0),
            lng: Some(4.0),
            radius_m: 100.0,
            break_minutes: 30,
            break_after_minutes: 360,
            zone_policy: ZonePolicy::Flag,
            active: true,
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rotates_only_old_blobs_and_they_still_decrypt(pool: PgPool) {
        let line1 = generate_key_line(1);
        let line2 = generate_key_line(2);
        let k1 = DataKeys::parse(&line1).unwrap();
        let both = DataKeys::parse(&format!("{line1}\n{line2}")).unwrap();
        let k2_only = DataKeys::parse(&line2).unwrap();
        let b = BlindIndexKey::parse(&generate_key_line(1)).unwrap();

        // Old person and site (v1), a person with e-mail (v1), and one already on v2.
        let old = person::create_person(&pool, &k1, &b, "Oud Persoon", None)
            .await
            .unwrap();
        let email = seal_str(&k1, "person", "email", old.id, "oud@example.org").unwrap();
        sqlx::query("UPDATE person SET email_enc = $2 WHERE id = $1")
            .bind(old.id)
            .bind(&email)
            .execute(&pool)
            .await
            .unwrap();
        site::create_site(&pool, &k1, &site_input()).await.unwrap();
        let keys_v1 = store::repo::push::SubscriptionKeys {
            p256dh: "p256dh-example".into(),
            auth: "auth-example".into(),
        };
        store::repo::push::subscribe(
            &pool,
            &k1,
            &b,
            old.id,
            "https://push.example.org/send/abc",
            &keys_v1,
        )
        .await
        .unwrap();
        let fresh = person::create_person(&pool, &both, &b, "Nieuw Persoon", None)
            .await
            .unwrap();
        let fresh_blob: Vec<u8> =
            sqlx::query_scalar("SELECT display_name_enc FROM person WHERE id = $1")
                .bind(fresh.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(fresh_blob[0], 2);

        let report = rotate(&pool, &both, 1).await.unwrap();
        assert_eq!(
            report,
            RotateReport {
                person_display_name: 1,
                person_email: 1,
                site_address: 1,
                push_subscription: 2,
                smtp_secrets: 0
            }
        );

        // Everything is on v2: readable with the v2 key alone; the already-new blob is untouched.
        let blob: Vec<u8> = sqlx::query_scalar("SELECT display_name_enc FROM person WHERE id = $1")
            .bind(old.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(blob[0], 2);
        let got = person::get_person(&pool, &k2_only, old.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.display_name, "Oud Persoon");
        let email_blob: Vec<u8> = sqlx::query_scalar("SELECT email_enc FROM person WHERE id = $1")
            .bind(old.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            open_str(&k2_only, "person", "email", old.id, &email_blob).unwrap(),
            "oud@example.org"
        );
        let sites = site::list_sites(&pool, &k2_only, false).await.unwrap();
        assert_eq!(sites[0].address.as_deref(), Some("Voorbeeldstraat 1"));
        let after: Vec<u8> =
            sqlx::query_scalar("SELECT display_name_enc FROM person WHERE id = $1")
                .bind(fresh.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(after, fresh_blob);

        // The subscription (endpoint and keys) opens with the v2 key alone.
        let subs = store::repo::push::of_person(&pool, &k2_only, old.id)
            .await
            .unwrap();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].endpoint, "https://push.example.org/send/abc");
        assert_eq!(subs[0].keys, keys_v1);

        // Second run has nothing left to do.
        assert_eq!(
            rotate(&pool, &both, 100).await.unwrap(),
            RotateReport::default()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rotates_the_smtp_secrets_with_the_servers_associated_data(pool: PgPool) {
        use store::repo::settings::{PasswordChange, SmtpUpdate, get_smtp, update_smtp};

        let line1 = generate_key_line(1);
        let line2 = generate_key_line(2);
        let k1 = DataKeys::parse(&line1).unwrap();
        let both = DataKeys::parse(&format!("{line1}\n{line2}")).unwrap();
        let k2_only = DataKeys::parse(&line2).unwrap();
        // Sealed by the server code with the old key.
        update_smtp(
            &pool,
            &k1,
            &SmtpUpdate {
                enabled: true,
                host: "smtp.example.org".into(),
                port: 587,
                security: store::domain::SmtpSecurity::StartTls,
                username: Some("smtp-gebruiker".into()),
                password: PasswordChange::Set("geheim-wachtwoord".into()),
                from_address: "tijd@example.org".into(),
                from_name: String::new(),
            },
        )
        .await
        .unwrap();

        let report = rotate(&pool, &both, 100).await.unwrap();
        assert_eq!(report.smtp_secrets, 2);
        let stored = get_smtp(&pool, &k2_only).await.unwrap();
        assert_eq!(stored.username.as_deref(), Some("smtp-gebruiker"));
        assert_eq!(stored.password.as_deref(), Some("geheim-wachtwoord"));
        assert_eq!(rotate(&pool, &both, 100).await.unwrap().smtp_secrets, 0);
    }
}
