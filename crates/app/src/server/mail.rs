//! The e-mail channel: plain-text notices over SMTP for people Web Push does not reach.
//!
//! The configuration is the admin's (`organisation_settings`, see `email_settings`). A notice of
//! the push channel ([`push::Notice`]) becomes a short mail: its title is the subject, its text
//! and a link to the app the body. No HTML, no images, no tracking. An address, the text of a mail
//! or a credential is never logged: only person ids and the outcome.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crypto::DataKeys;
use domain::{SmtpSecurity, is_local_host};
use i18n_embed_fl::fl;
use lettre::message::header::ContentType;
use lettre::message::{Mailbox, Message};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use push::Notice;
use sqlx::PgPool;
use store::repo::person;
use store::repo::settings::{self, SmtpSettings};
use uuid::Uuid;

use crate::client::i18n::LANGUAGE_LOADER;

/// How long the SMTP server gets to answer each command.
const SMTP_TIMEOUT: Duration = Duration::from_secs(10);

/// One mail to one address. Never log it.
#[derive(Clone, PartialEq, Eq)]
pub struct Mail {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// Why a mail did not go out. Carries no address or text, so it may be logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailError {
    /// The configuration or an address is unusable: sending again will not help.
    Invalid,
    /// The server was unreachable, too slow or refused the mail.
    Failed,
}

pub type MailFuture<'a> = Pin<Box<dyn Future<Output = Result<(), MailError>> + Send + 'a>>;

/// Sends one mail with the given SMTP configuration. A trait so tests record instead of connecting.
pub trait Mailer: Send + Sync {
    fn send<'a>(&'a self, smtp: &'a SmtpSettings, mail: &'a Mail) -> MailFuture<'a>;
}

/// The real mailer: one connection per mail, rustls, 10 seconds per command.
pub struct SmtpMailer;

impl Mailer for SmtpMailer {
    fn send<'a>(&'a self, smtp: &'a SmtpSettings, mail: &'a Mail) -> MailFuture<'a> {
        Box::pin(smtp_send(smtp, mail))
    }
}

async fn smtp_send(smtp: &SmtpSettings, mail: &Mail) -> Result<(), MailError> {
    let from: Address = smtp.from_address.parse().map_err(|_| MailError::Invalid)?;
    let to: Address = mail.to.parse().map_err(|_| MailError::Invalid)?;
    let from_name = (!smtp.from_name.is_empty()).then(|| smtp.from_name.clone());
    let message = Message::builder()
        .from(Mailbox::new(from_name, from))
        .to(Mailbox::new(None, to))
        .subject(mail.subject.clone())
        .header(ContentType::TEXT_PLAIN)
        .body(mail.body.clone())
        .map_err(|_| MailError::Invalid)?;
    let builder = match smtp.security {
        SmtpSecurity::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&smtp.host),
        SmtpSecurity::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&smtp.host),
        // Never over a network: credentials and mail would travel in the clear.
        SmtpSecurity::None if is_local_host(&smtp.host) => Ok(
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(smtp.host.as_str()),
        ),
        SmtpSecurity::None => return Err(MailError::Invalid),
    }
    .map_err(|_| MailError::Invalid)?;
    let mut builder = builder.port(smtp.port).timeout(Some(SMTP_TIMEOUT));
    if let Some(username) = &smtp.username {
        builder = builder.credentials(Credentials::new(
            username.clone(),
            smtp.password.clone().unwrap_or_default(),
        ));
    }
    let transport: AsyncSmtpTransport<Tokio1Executor> = builder.build();
    transport
        .send(message)
        .await
        .map(|_| ())
        .map_err(|_| MailError::Failed)
}

/// The mailer with the address of the app, for the link in every mail. Cheap to clone.
#[derive(Clone)]
pub struct MailChannel {
    mailer: Arc<dyn Mailer>,
    app_origin: Arc<str>,
}

impl MailChannel {
    pub fn new(mailer: Arc<dyn Mailer>, app_origin: &str) -> Self {
        Self {
            mailer,
            app_origin: app_origin.into(),
        }
    }

    /// The real SMTP mailer.
    pub fn smtp(app_origin: &str) -> Self {
        Self::new(Arc::new(SmtpMailer), app_origin)
    }

    pub async fn send(&self, smtp: &SmtpSettings, mail: &Mail) -> Result<(), MailError> {
        self.mailer.send(smtp, mail).await
    }

    /// The mail for a notice of the push channel: the title is the subject; the text and the link
    /// to the page the notice opens are the body.
    pub fn notice_mail(&self, to: String, notice: &Notice) -> Mail {
        let url = format!("{}{}", self.app_origin, notice.url);
        Mail {
            to,
            subject: notice.title.clone(),
            body: format!(
                "{}\n\n{}\n",
                notice.body,
                fl!(LANGUAGE_LOADER, "mail-open-app", url = url)
            ),
        }
    }

    /// The mail that checks the configuration.
    pub fn test_mail(&self, to: String) -> Mail {
        Mail {
            to,
            subject: fl!(LANGUAGE_LOADER, "mail-test-subject"),
            body: format!(
                "{}\n\n{}\n",
                fl!(LANGUAGE_LOADER, "mail-test-body"),
                fl!(LANGUAGE_LOADER, "mail-open-app", url = &*self.app_origin)
            ),
        }
    }
}

/// Mails `notice` to `person`. False when nothing was sent: the channel is off, the person has no
/// address, or the server did not take it (the caller then gives its claim back).
pub async fn deliver_notice(
    pool: &PgPool,
    keys: &DataKeys,
    channel: &MailChannel,
    person_id: Uuid,
    notice: &Notice,
) -> bool {
    let smtp = match settings::get_smtp(pool, keys).await {
        Ok(smtp) if smtp.is_usable() => smtp,
        Ok(_) => return false,
        Err(e) => {
            tracing::warn!(error = %e, "e-mail settings not read");
            return false;
        }
    };
    let to = match person::email_of(pool, keys, person_id).await {
        Ok(Some(to)) => to,
        Ok(None) => return false,
        Err(e) => {
            tracing::warn!(person_id = %person_id, error = %e, "e-mail address not read");
            return false;
        }
    };
    let mail = channel.notice_mail(to, notice);
    match channel.send(&smtp, &mail).await {
        Ok(()) => true,
        Err(outcome) => {
            tracing::warn!(person_id = %person_id, ?outcome, tag = %notice.tag, "e-mail notice not sent");
            false
        }
    }
}

#[cfg(test)]
pub(super) mod testing {
    use std::sync::{Arc, Mutex};

    use crypto::DataKeys;
    use domain::SmtpSecurity;
    use sqlx::PgPool;
    use store::repo::person;
    use store::repo::settings::{self, PasswordChange, SmtpSettings, SmtpUpdate};
    use uuid::Uuid;

    use super::{Mail, MailChannel, MailError, MailFuture, Mailer};

    /// Switches the e-mail channel on with a fictional server and sender.
    pub async fn switch_on(pool: &PgPool, keys: &DataKeys) {
        let update = SmtpUpdate {
            enabled: true,
            host: "smtp.example.org".into(),
            port: 587,
            security: SmtpSecurity::StartTls,
            username: None,
            password: PasswordChange::Keep,
            from_address: "tijd@example.org".into(),
            from_name: String::new(),
        };
        settings::update_smtp(pool, keys, &update).await.unwrap();
    }

    /// Gives a person an e-mail address.
    pub async fn give_address(pool: &PgPool, keys: &DataKeys, id: Uuid, address: &str) {
        person::set_email(pool, keys, id, Some(address))
            .await
            .unwrap();
    }

    /// Records the mails it was given and answers with a fixed result.
    pub struct RecordingMailer {
        pub result: Result<(), MailError>,
        pub sent: Mutex<Vec<Mail>>,
    }

    impl RecordingMailer {
        pub fn new(result: Result<(), MailError>) -> Arc<Self> {
            Arc::new(Self {
                result,
                sent: Mutex::new(Vec::new()),
            })
        }

        pub fn recipients(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|m| m.to.clone())
                .collect()
        }
    }

    impl Mailer for RecordingMailer {
        fn send<'a>(&'a self, _smtp: &'a SmtpSettings, mail: &'a Mail) -> MailFuture<'a> {
            self.sent.lock().unwrap().push(mail.clone());
            let result = self.result;
            Box::pin(async move { result })
        }
    }

    pub fn channel(mailer: &Arc<RecordingMailer>) -> MailChannel {
        MailChannel::new(mailer.clone(), "https://tijd.example.org")
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{RecordingMailer, channel};
    use super::*;

    #[test]
    fn a_notice_becomes_a_short_plain_mail_with_a_link_to_the_app() {
        let mailer = RecordingMailer::new(Ok(()));
        let notice = Notice {
            title: "Nog aan het werk?".into(),
            body: "Je bent om 07:42 gestart en nog niet gestopt.".into(),
            url: "/beheer/uren?tab=opvolging".into(),
            tag: "t".into(),
        };
        let mail = channel(&mailer).notice_mail("els@example.org".into(), &notice);
        assert_eq!(mail.to, "els@example.org");
        assert_eq!(mail.subject, "Nog aan het werk?");
        assert_eq!(
            mail.body,
            "Je bent om 07:42 gestart en nog niet gestopt.\n\n\
             Open de app: https://tijd.example.org/beheer/uren?tab=opvolging\n"
        );
    }

    #[test]
    fn the_test_mail_says_what_it_is() {
        let mailer = RecordingMailer::new(Ok(()));
        let mail = channel(&mailer).test_mail("admin@example.org".into());
        assert_eq!(mail.subject, "Testmail");
        assert!(mail.body.contains("https://tijd.example.org"));
    }
}
