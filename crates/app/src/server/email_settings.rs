//! The e-mail channel's settings (admin only) and a person's own address for notices.
//!
//! The SMTP password is stored encrypted and never read back by the browser: the settings DTO only
//! says that one is set. Saving writes an `audit_log` row naming the fields that changed, never a
//! value. The test mail goes to the admin's own address with the saved settings.

use domain::{SmtpCheck, check_smtp, is_valid_email, is_valid_smtp_password};
use store::repo::role::StaffScope;
use store::repo::settings::{self, PasswordChange, SmtpSettings, SmtpUpdate};
use store::repo::{audit, person};
use uuid::Uuid;

use super::mail::MailChannel;
use super::staff::{Result, StaffEnv, StaffError, begin, commit, require_admin};
use crate::api::email::{
    EmailSettingsDto, EmailSettingsInput, MailTestOutcome, MyEmailDto, PasswordInput,
};

/// Checks the input the same way the form does ([`check_smtp`]); the first wrong field is
/// reported. The password is only checked when a new one is set.
pub fn validate(input: &EmailSettingsInput) -> Result<SmtpUpdate> {
    let host = input.host.trim().to_lowercase();
    let from_address = input.from_address.trim().to_string();
    let from_name = input.from_name.trim().to_string();
    let username = input.username.trim().to_string();
    let wrong = check_smtp(&SmtpCheck {
        enabled: input.enabled,
        host: &host,
        port: input.port,
        security: input.security,
        from_address: &from_address,
        from_name: &from_name,
        username: &username,
    });
    if let Some(field) = wrong.first() {
        return Err(StaffError::Invalid(field.as_str()));
    }
    let password = match &input.password {
        PasswordInput::Keep => PasswordChange::Keep,
        PasswordInput::Clear => PasswordChange::Clear,
        PasswordInput::Set(p) if is_valid_smtp_password(p) => PasswordChange::Set(p.clone()),
        PasswordInput::Set(_) => return Err(StaffError::Invalid("password")),
    };
    Ok(SmtpUpdate {
        enabled: input.enabled,
        host,
        port: input.port,
        security: input.security,
        username: (!username.is_empty()).then_some(username),
        password,
        from_address,
        from_name,
    })
}

fn dto(smtp: SmtpSettings) -> EmailSettingsDto {
    EmailSettingsDto {
        enabled: smtp.enabled,
        host: smtp.host,
        port: smtp.port,
        security: smtp.security,
        username: smtp.username.unwrap_or_default(),
        has_password: smtp.password.is_some(),
        from_address: smtp.from_address,
        from_name: smtp.from_name,
    }
}

/// The e-mail settings without the password, admin only.
pub async fn settings(env: &StaffEnv<'_>, scope: &StaffScope) -> Result<EmailSettingsDto> {
    require_admin(scope)?;
    Ok(dto(settings::get_smtp(env.pool, env.keys).await?))
}

/// The names of the fields `update` changes in `current`. The password counts when it is set, or
/// removed while one is stored.
fn changed_fields(current: &SmtpSettings, update: &SmtpUpdate) -> Vec<&'static str> {
    let password_changes = match update.password {
        PasswordChange::Keep => false,
        PasswordChange::Set(_) => true,
        PasswordChange::Clear => current.password.is_some(),
    };
    [
        (current.enabled != update.enabled, "smtp_enabled"),
        (current.host != update.host, "smtp_host"),
        (current.port != update.port, "smtp_port"),
        (current.security != update.security, "smtp_security"),
        (current.username != update.username, "smtp_username"),
        (password_changes, "smtp_password"),
        (
            current.from_address != update.from_address,
            "smtp_from_address",
        ),
        (current.from_name != update.from_name, "smtp_from_name"),
    ]
    .into_iter()
    .filter_map(|(differs, field)| differs.then_some(field))
    .collect()
}

/// Saves the e-mail settings and audits which fields changed (names only) in one transaction. An
/// unchanged save writes nothing and no audit row. Admin only.
pub async fn save(env: &StaffEnv<'_>, scope: &StaffScope, input: EmailSettingsInput) -> Result<()> {
    require_admin(scope)?;
    let update = validate(&input)?;
    let current = settings::get_smtp(env.pool, env.keys).await?;
    let changed = changed_fields(&current, &update);
    if changed.is_empty() {
        return Ok(());
    }
    let mut tx = begin(env).await?;
    settings::update_smtp(&mut *tx, env.keys, &update).await?;
    audit::record(
        &mut *tx,
        Some(scope.person_id),
        "settings.updated",
        "organisation_settings",
        None,
        &changed,
    )
    .await?;
    commit(tx).await
}

/// Sends a test mail to the admin's own address with the saved settings (also while the channel
/// is still off, so it can be checked before it is switched on). Admin only; the audit row only
/// says that a test was made.
pub async fn send_test(
    env: &StaffEnv<'_>,
    scope: &StaffScope,
    channel: &MailChannel,
) -> Result<MailTestOutcome> {
    require_admin(scope)?;
    let smtp = settings::get_smtp(env.pool, env.keys).await?;
    let outcome = if !smtp.is_configured() {
        MailTestOutcome::NotConfigured
    } else if let Some(to) = person::email_of(env.pool, env.keys, scope.person_id).await? {
        match channel.send(&smtp, &channel.test_mail(to)).await {
            Ok(()) => MailTestOutcome::Sent,
            Err(outcome) => {
                tracing::warn!(?outcome, "test mail not sent");
                MailTestOutcome::Failed
            }
        }
    } else {
        MailTestOutcome::NoAddress
    };
    audit::record(
        env.pool,
        Some(scope.person_id),
        "settings.email_tested",
        "organisation_settings",
        None,
        &[],
    )
    .await?;
    Ok(outcome)
}

/// The person's own address, and whether the e-mail channel is on at all.
pub async fn my_email(env: &StaffEnv<'_>, person_id: Uuid) -> Result<MyEmailDto> {
    let available = settings::get_smtp(env.pool, env.keys).await?.enabled;
    let address = person::email_of(env.pool, env.keys, person_id).await?;
    Ok(MyEmailDto { available, address })
}

/// Saves the person's own address (trimmed; empty or `None` removes it) with an audit row of the
/// field name only.
pub async fn save_my_email(
    env: &StaffEnv<'_>,
    person_id: Uuid,
    address: Option<String>,
) -> Result<()> {
    let address = address
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty());
    if address.as_deref().is_some_and(|a| !is_valid_email(a)) {
        return Err(StaffError::Invalid("email"));
    }
    let mut tx = begin(env).await?;
    person::set_email(&mut *tx, env.keys, person_id, address.as_deref()).await?;
    audit::record(
        &mut *tx,
        Some(person_id),
        "person.email_updated",
        "person",
        Some(person_id),
        &["email"],
    )
    .await?;
    commit(tx).await
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;
    use store::repo::role::ScopeKind;

    use domain::SmtpSecurity;

    use super::*;
    use crate::server::mail::MailError;
    use crate::server::mail::testing::{RecordingMailer, channel};
    use crate::server::push::testing::{Fixture, env, fixture};

    const PASSWORD: &str = "geheim-wachtwoord-123";

    fn input() -> EmailSettingsInput {
        EmailSettingsInput {
            enabled: true,
            host: "smtp.example.org".into(),
            port: 587,
            security: SmtpSecurity::StartTls,
            username: "smtp-gebruiker".into(),
            password: PasswordInput::Set(PASSWORD.into()),
            from_address: "tijd@example.org".into(),
            from_name: "Tijdsregistratie".into(),
        }
    }

    async fn person_with_role(
        pool: &PgPool,
        f: &Fixture,
        name: &str,
        kind: ScopeKind,
    ) -> StaffScope {
        let id = person::create_person(pool, &f.keys, &f.blind, name, None)
            .await
            .unwrap()
            .id;
        StaffScope {
            person_id: id,
            kind,
            site_ids: Vec::new(),
        }
    }

    async fn admin(pool: &PgPool, f: &Fixture) -> StaffScope {
        person_with_role(pool, f, "Jan Peeters", ScopeKind::Admin).await
    }

    #[test]
    fn validation_checks_host_port_security_and_sender() {
        let ok = validate(&input()).unwrap();
        assert_eq!(ok.host, "smtp.example.org");
        assert_eq!(ok.password, PasswordChange::Set(PASSWORD.into()));
        let invalid = |change: fn(&mut EmailSettingsInput), field| {
            let mut i = input();
            change(&mut i);
            assert_eq!(validate(&i), Err(StaffError::Invalid(field)), "{field}");
        };
        invalid(|i| i.host = "smtp.example.org/x".into(), "host");
        invalid(|i| i.host = String::new(), "host");
        invalid(|i| i.port = 0, "port");
        invalid(|i| i.security = SmtpSecurity::None, "security");
        invalid(|i| i.from_address = "geen-adres".into(), "from_address");
        invalid(|i| i.from_address = String::new(), "from_address");
        invalid(
            |i| i.from_name = "Naam\r\nBcc: x@example.org".into(),
            "from_name",
        );
        invalid(|i| i.username = "a\nb".into(), "username");
        invalid(
            |i| i.password = PasswordInput::Set(String::new()),
            "password",
        );
    }

    #[test]
    fn no_encryption_is_only_for_a_server_on_this_machine() {
        let mut local = input();
        local.security = SmtpSecurity::None;
        local.host = "localhost".into();
        local.port = 25;
        assert_eq!(validate(&local).unwrap().security, SmtpSecurity::None);
    }

    #[test]
    fn an_empty_form_is_fine_while_the_channel_is_off() {
        let off = EmailSettingsInput {
            enabled: false,
            host: String::new(),
            port: 587,
            security: SmtpSecurity::StartTls,
            username: String::new(),
            password: PasswordInput::Keep,
            from_address: String::new(),
            from_name: String::new(),
        };
        let update = validate(&off).unwrap();
        assert_eq!(
            (update.username, update.password),
            (None, PasswordChange::Keep)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admins_read_and_save(pool: PgPool) {
        let f = fixture();
        let e = env(&pool, &f);
        for kind in [ScopeKind::Manager, ScopeKind::Hr] {
            let who = person_with_role(&pool, &f, "Els Janssens", kind).await;
            assert_eq!(settings(&e, &who).await, Err(StaffError::Forbidden));
            assert_eq!(save(&e, &who, input()).await, Err(StaffError::Forbidden));
            let mailer = RecordingMailer::new(Ok(()));
            assert_eq!(
                send_test(&e, &who, &channel(&mailer)).await,
                Err(StaffError::Forbidden)
            );
        }
        let stored = settings::get_smtp(&pool, &f.keys).await.unwrap();
        assert!(!stored.enabled && stored.host.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn saving_stores_the_settings_without_ever_returning_the_password(pool: PgPool) {
        let f = fixture();
        let e = env(&pool, &f);
        let a = admin(&pool, &f).await;
        save(&e, &a, input()).await.unwrap();

        let shown = settings(&e, &a).await.unwrap();
        assert!(shown.enabled && shown.has_password);
        assert_eq!(shown.host, "smtp.example.org");
        assert_eq!(shown.username, "smtp-gebruiker");
        // Neither the DTO nor its serialisation carries the password.
        assert!(!format!("{shown:?}").contains(PASSWORD));
        assert!(!serde_json::to_string(&shown).unwrap().contains(PASSWORD));

        // Saved again without a new password: it is kept.
        let mut keep = input();
        keep.password = PasswordInput::Keep;
        keep.from_name = "Andere naam".into();
        save(&e, &a, keep).await.unwrap();
        let stored = settings::get_smtp(&pool, &f.keys).await.unwrap();
        assert_eq!(stored.password.as_deref(), Some(PASSWORD));
        assert_eq!(stored.from_name, "Andere naam");

        // Removed on request.
        let mut clear = input();
        clear.password = PasswordInput::Clear;
        save(&e, &a, clear).await.unwrap();
        assert!(!settings(&e, &a).await.unwrap().has_password);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_credentials_are_encrypted_in_the_database(pool: PgPool) {
        let f = fixture();
        let a = admin(&pool, &f).await;
        save(&env(&pool, &f), &a, input()).await.unwrap();
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables \
             WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let mut dump = String::new();
        for table in tables {
            let rows: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT string_agg(t::text, ' ') FROM \"{table}\" t"
            )))
            .fetch_one(&pool)
            .await
            .unwrap();
            dump.push_str(&rows.unwrap_or_default());
        }
        assert!(
            dump.contains("smtp.example.org"),
            "the dump covers the settings"
        );
        for needle in [PASSWORD, "smtp-gebruiker"] {
            assert!(!dump.contains(needle), "plaintext {needle} in the database");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn saving_audits_the_changed_field_names_and_no_values(pool: PgPool) {
        let f = fixture();
        let e = env(&pool, &f);
        let a = admin(&pool, &f).await;
        save(&e, &a, input()).await.unwrap();
        let rows: Vec<(Option<Uuid>, Vec<String>)> = sqlx::query_as(
            "SELECT actor_id, changed_fields FROM audit_log WHERE action = 'settings.updated'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, Some(a.person_id));
        assert!(rows[0].1.contains(&"smtp_password".to_string()));
        assert!(!rows[0].1.iter().any(|f| f.contains(PASSWORD)));
        // The same save again changes nothing: no second row.
        let mut again = input();
        again.password = PasswordInput::Keep;
        save(&e, &a, again).await.unwrap();
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'settings.updated'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_test_mail_goes_to_the_callers_own_address(pool: PgPool) {
        let f = fixture();
        let e = env(&pool, &f);
        let a = admin(&pool, &f).await;
        let other = person_with_role(&pool, &f, "Els Janssens", ScopeKind::Admin).await;
        person::set_email(&pool, &f.keys, other.person_id, Some("els@example.org"))
            .await
            .unwrap();
        let mailer = RecordingMailer::new(Ok(()));
        let ch = channel(&mailer);

        // Nothing filled in yet.
        assert_eq!(
            send_test(&e, &a, &ch).await.unwrap(),
            MailTestOutcome::NotConfigured
        );
        save(&e, &a, input()).await.unwrap();
        // No address of their own yet.
        assert_eq!(
            send_test(&e, &a, &ch).await.unwrap(),
            MailTestOutcome::NoAddress
        );
        assert!(mailer.recipients().is_empty());

        person::set_email(&pool, &f.keys, a.person_id, Some("jan@example.org"))
            .await
            .unwrap();
        assert_eq!(send_test(&e, &a, &ch).await.unwrap(), MailTestOutcome::Sent);
        assert_eq!(mailer.recipients(), vec!["jan@example.org".to_string()]);

        let failing = RecordingMailer::new(Err(MailError::Failed));
        assert_eq!(
            send_test(&e, &a, &channel(&failing)).await.unwrap(),
            MailTestOutcome::Failed
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_person_keeps_their_own_address(pool: PgPool) {
        let f = fixture();
        let e = env(&pool, &f);
        let who = person_with_role(&pool, &f, "Els Janssens", ScopeKind::Manager).await;
        let id = who.person_id;
        assert_eq!(
            my_email(&e, id).await.unwrap(),
            MyEmailDto {
                available: false,
                address: None
            }
        );
        assert_eq!(
            save_my_email(&e, id, Some("geen adres".into())).await,
            Err(StaffError::Invalid("email"))
        );
        save_my_email(&e, id, Some(" els@example.org ".into()))
            .await
            .unwrap();
        assert_eq!(
            my_email(&e, id).await.unwrap().address.as_deref(),
            Some("els@example.org")
        );
        // The address is not in the database in plaintext.
        let blob: Vec<u8> = sqlx::query_scalar("SELECT email_enc FROM person WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&blob).contains("els@example.org"));
        save_my_email(&e, id, None).await.unwrap();
        assert_eq!(my_email(&e, id).await.unwrap().address, None);
        let audited: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE action = 'person.email_updated' AND actor_id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(audited, 2);
    }
}
