//! The e-mail channel: plain-text notices over SMTP for people Web Push does not reach.
//!
//! The configuration is the admin's (`organisation_settings`, see `email_settings`). A notice of
//! the push channel ([`push::Notice`]) becomes a short mail: its title is the subject, its text
//! and a link to the app the body. No HTML, no images, no tracking. An address, the text of a mail
//! or a credential is never logged: only person ids and the outcome.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crypto::DataKeys;
use domain::{SmtpSecurity, is_blocked_smtp_ip, is_local_host};
use i18n_embed_fl::fl;
use lettre::message::header::ContentType;
use lettre::message::{Mailbox, Message};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use push::Notice;
use sqlx::PgPool;
use store::repo::email_verification::CODE_TTL_MINUTES;
use store::repo::person;
use store::repo::settings::{self, SmtpSettings};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::client::i18n::LANGUAGE_LOADER;

/// How long the SMTP server gets to answer each command.
const SMTP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one whole mail may take (connect, TLS, login, send), whatever the server does.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// Mails sent at the same time, by all schedulers together. Separate from the permits that limit
/// people at a time, so a slow SMTP server never holds up Web Push.
const CONCURRENT_MAILS: usize = 2;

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
    // The name must not lead to this machine, the link-local range or the metadata address, also
    // not through DNS. (Only the explicit local server without encryption skips the check.)
    if !(smtp.security == SmtpSecurity::None && is_local_host(&smtp.host)) {
        let addresses = tokio::net::lookup_host((smtp.host.as_str(), smtp.port))
            .await
            .map_err(|_| MailError::Failed)?;
        for address in addresses {
            if is_blocked_smtp_ip(address.ip()) {
                return Err(MailError::Invalid);
            }
        }
    }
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
        // A 5xx answer will not change by trying again; anything else may.
        .map_err(|e| {
            if e.is_permanent() {
                MailError::Invalid
            } else {
                MailError::Failed
            }
        })
}

/// What became of a notice for one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// It reached the person.
    Delivered,
    /// It cannot be delivered and trying again will not help (the mail server refused it for good):
    /// the claim stays, so it is not tried every run.
    Dropped,
    /// Not delivered now: the claim is given back and the next run tries again.
    Retry,
}

/// Opens after the first mail of a run that failed to reach the server (an error or a timeout):
/// the rest of the run skips mail, so a dead server costs one wait, not one per person.
#[derive(Clone, Default)]
pub struct MailBreaker(Arc<AtomicBool>);

impl MailBreaker {
    pub fn is_open(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn trip(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

static UNREADABLE_LOGGED: AtomicBool = AtomicBool::new(false);

/// Logs once per process that the e-mail settings cannot be read (a key version that is gone), not
/// every run.
pub fn log_unreadable_settings_once(error: &store::repo::RepoError) {
    if !UNREADABLE_LOGGED.swap(true, Ordering::Relaxed) {
        tracing::warn!(%error, "e-mail settings cannot be read; the e-mail channel is skipped");
    }
}

/// The mailer with the address of the app, for the link in every mail. Cheap to clone.
#[derive(Clone)]
pub struct MailChannel {
    mailer: Arc<dyn Mailer>,
    app_origin: Arc<str>,
    /// Shared by every clone: at most [`CONCURRENT_MAILS`] mails are being sent.
    permits: Arc<Semaphore>,
}

impl MailChannel {
    pub fn new(mailer: Arc<dyn Mailer>, app_origin: &str) -> Self {
        Self {
            mailer,
            app_origin: app_origin.into(),
            permits: Arc::new(Semaphore::new(CONCURRENT_MAILS)),
        }
    }

    /// The real SMTP mailer.
    pub fn smtp(app_origin: &str) -> Self {
        Self::new(Arc::new(SmtpMailer), app_origin)
    }

    /// Sends one mail, at most [`CONCURRENT_MAILS`] at a time and for at most [`SEND_TIMEOUT`]. A
    /// server that does not answer in time is a [`MailError::Failed`]. `None`: not tried, the
    /// `breaker` was open. A failure to reach the server opens the `breaker`.
    async fn send_limited(
        &self,
        smtp: &SmtpSettings,
        mail: &Mail,
        breaker: Option<&MailBreaker>,
    ) -> Option<Result<(), MailError>> {
        // Only closed when the semaphore is dropped, which never happens while sending.
        let _permit = self.permits.acquire().await.ok();
        if breaker.is_some_and(|b| b.is_open()) {
            return None;
        }
        let result = match tokio::time::timeout(SEND_TIMEOUT, self.mailer.send(smtp, mail)).await {
            Ok(result) => result,
            Err(_) => Err(MailError::Failed),
        };
        if let (Err(MailError::Failed), Some(breaker)) = (&result, breaker) {
            breaker.trip();
        }
        Some(result)
    }

    /// Sends one mail (a test mail, a code) with the limits of [`Self::send_limited`].
    pub async fn send(&self, smtp: &SmtpSettings, mail: &Mail) -> Result<(), MailError> {
        self.send_limited(smtp, mail, None)
            .await
            .unwrap_or(Err(MailError::Failed))
    }

    /// The mail for a notice of the push channel: the title is the subject; the text and the link
    /// to the page the notice opens are the body.
    pub fn notice_mail(&self, to: String, notice: &Notice) -> Mail {
        let link = format!("{}{}", self.app_origin, notice.url);
        let url: &str = &link;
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

    /// The mail with the code that confirms an address.
    pub fn code_mail(&self, to: String, code: &str) -> Mail {
        let minutes: i32 = CODE_TTL_MINUTES;
        let code: &str = code;
        Mail {
            to,
            subject: fl!(LANGUAGE_LOADER, "mail-code-subject"),
            body: format!(
                "{}\n",
                fl!(
                    LANGUAGE_LOADER,
                    "mail-code-body",
                    code = code,
                    minutes = minutes
                )
            ),
        }
    }

    /// The mail that checks the configuration.
    pub fn test_mail(&self, to: String) -> Mail {
        let url: &str = &self.app_origin;
        Mail {
            to,
            subject: fl!(LANGUAGE_LOADER, "mail-test-subject"),
            body: format!(
                "{}\n\n{}\n",
                fl!(LANGUAGE_LOADER, "mail-test-body"),
                fl!(LANGUAGE_LOADER, "mail-open-app", url = url)
            ),
        }
    }
}

/// Mails `notice` to `person` at their confirmed address. `people` is the permit that limits the
/// people handled at the same time: it is given up before the mail is sent, so a slow mail server
/// never holds up Web Push. A mail that the server refuses for good is [`Delivery::Dropped`]
/// (the claim stays); one that could not reach the server, or was skipped because the `breaker`
/// is open, is [`Delivery::Retry`].
pub async fn deliver_notice(
    pool: &PgPool,
    keys: &DataKeys,
    channel: &MailChannel,
    person_id: Uuid,
    notice: &Notice,
    people: Option<OwnedSemaphorePermit>,
    breaker: &MailBreaker,
) -> Delivery {
    let smtp = match settings::get_smtp(pool, keys).await {
        Ok(smtp) if smtp.is_usable() => smtp,
        Ok(_) => return Delivery::Retry,
        Err(e) => {
            log_unreadable_settings_once(&e);
            return Delivery::Retry;
        }
    };
    let to = match person::email_of(pool, keys, person_id).await {
        Ok(Some(to)) => to,
        Ok(None) => return Delivery::Retry,
        Err(e) => {
            tracing::warn!(person_id = %person_id, error = %e, "e-mail address not read");
            return Delivery::Retry;
        }
    };
    let mail = channel.notice_mail(to, notice);
    drop(people);
    match channel.send_limited(&smtp, &mail, Some(breaker)).await {
        Some(Ok(())) => Delivery::Delivered,
        Some(Err(MailError::Invalid)) => {
            tracing::warn!(person_id = %person_id, tag = %notice.tag, "e-mail notice refused for good");
            Delivery::Dropped
        }
        Some(Err(MailError::Failed)) => {
            tracing::warn!(person_id = %person_id, tag = %notice.tag, "e-mail notice not sent");
            Delivery::Retry
        }
        None => Delivery::Retry,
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

    /// Gives a person a confirmed e-mail address.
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
