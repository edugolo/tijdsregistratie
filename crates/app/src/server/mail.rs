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
use lettre::transport::smtp::client::{Tls, TlsParameters};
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
    /// This recipient cannot get mail (the address is wrong or the server rejected it as a
    /// recipient): sending to them again will not help, other people are not affected.
    Invalid,
    /// The server was unreachable, too slow or answered with a temporary error: try again later.
    Failed,
    /// The configuration is unusable for everybody: login refused, sender refused, TLS or
    /// certificate error, a server name that is not allowed. Fix the settings; until then every
    /// mail fails the same way, so nothing is dropped.
    Config,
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

/// The enhanced status code of RFC 3463 (`5.1.1`) as (subject, detail), when the reply text starts
/// with one of class 5. The class must be 5: a permanent reply never carries another.
fn enhanced_status(message: &str) -> Option<(u16, u16)> {
    let word = message.split_whitespace().next()?;
    let mut parts = word.split('.');
    let class: u16 = parts.next()?.parse().ok()?;
    let subject: u16 = parts.next()?.parse().ok()?;
    let detail: u16 = parts.next()?.parse().ok()?;
    (class == 5 && parts.next().is_none()).then_some((subject, detail))
}

/// What an SMTP reply means for the notice, from the reply code and the enhanced status code (if
/// the server sent one). The enhanced code says what was refused, the reply code alone cannot:
///
/// | Reply | Enhanced | Outcome |
/// | --- | --- | --- |
/// | 4xx | any | `Failed` (temporary, try again later) |
/// | 5xx | 5.1.7, 5.1.8 (bad sender address) | `Config` |
/// | 5xx | 5.1.x (bad destination), 5.2.2 (mailbox full) | `Invalid` |
/// | 5xx | 5.7.x (security or policy) | `Config` |
/// | 550, 551, 552, 553 | none of the above | `Invalid` |
/// | other 5xx | none of the above | `Config` |
fn classify_reply(code: u16, enhanced: Option<(u16, u16)>) -> MailError {
    if code < 500 {
        return MailError::Failed;
    }
    match enhanced {
        Some((1, 7 | 8) | (7, _)) => MailError::Config,
        Some((1, _) | (2, 2)) => MailError::Invalid,
        _ if matches!(code, 550..=553) => MailError::Invalid,
        _ => MailError::Config,
    }
}

/// What an SMTP error means for the notice: a thin adapter from the library's error to
/// [`classify_reply`]. Network problems retry, TLS problems are the configuration.
fn classify(error: &lettre::transport::smtp::Error) -> MailError {
    let code = error
        .status()
        .and_then(|c| c.to_string().parse::<u16>().ok());
    match code {
        Some(code) => {
            // The library keeps the text of the reply as the source of the error. It is only
            // parsed for the status code, never logged.
            let enhanced = std::error::Error::source(error)
                .and_then(|text| enhanced_status(&text.to_string()));
            classify_reply(code, enhanced)
        }
        None if error.is_permanent() || error.is_tls() => MailError::Config,
        None => MailError::Failed,
    }
}

/// How a failure to get an SMTP connection ready came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    /// The server answered with a negative reply (login, sender, policy, ...).
    Reply,
    /// The library gave up by itself (no usable login mechanism, bad input).
    Local,
    /// No working connection: refused, timeout, network error, TLS handshake failure.
    Connection,
}

fn failure_of(error: &lettre::transport::smtp::Error) -> Failure {
    if error.status().is_some() || error.is_response() {
        Failure::Reply
    } else if error.is_client() {
        Failure::Local
    } else {
        Failure::Connection
    }
}

/// Only a connection that could not be made says nothing about the other addresses of the server:
/// a reply from the server would be the same on every one of them.
fn tries_next_address(failure: Failure) -> bool {
    failure == Failure::Connection
}

/// The addresses a server name resolved to that the server may connect to, in the order DNS
/// returned them. A blocked address (loopback, private, metadata, ...) is never used.
fn allowed_addresses(
    addresses: Vec<std::net::SocketAddr>,
) -> Result<Vec<std::net::SocketAddr>, MailError> {
    if addresses.is_empty() {
        return Err(MailError::Failed);
    }
    let allowed: Vec<_> = addresses
        .into_iter()
        .filter(|a| !is_blocked_smtp_ip(a.ip()))
        .collect();
    if allowed.is_empty() {
        Err(MailError::Config)
    } else {
        Ok(allowed)
    }
}

/// Resolves the server name once and returns every address that passes the checks. The connection
/// then goes to one of these addresses, so the name cannot point somewhere else between the check
/// and the connection (DNS rebinding).
async fn resolve_allowed(host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, MailError> {
    let addresses: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| MailError::Failed)?
        .collect();
    allowed_addresses(addresses)
}

/// The transport that connects to `target` (an address that was checked, or the local host name),
/// verifying the certificate and sending the SNI for the configured host name.
fn transport_to(
    smtp: &SmtpSettings,
    target: &str,
) -> Result<AsyncSmtpTransport<Tokio1Executor>, MailError> {
    let tls = if smtp.security == SmtpSecurity::None {
        Tls::None
    } else {
        let tls = TlsParameters::new(smtp.host.clone()).map_err(|_| MailError::Config)?;
        if smtp.security == SmtpSecurity::Tls {
            Tls::Wrapper(tls)
        } else {
            Tls::Required(tls)
        }
    };
    let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(target)
        .tls(tls)
        .port(smtp.port)
        .timeout(Some(SMTP_TIMEOUT));
    if let Some(username) = &smtp.username {
        builder = builder.credentials(Credentials::new(
            username.clone(),
            smtp.password.clone().unwrap_or_default(),
        ));
    }
    Ok(builder.build())
}

/// Sends the mail over the first address that gives a working connection. Before the last address
/// each one is probed (connect, TLS, login, NOOP) and only a failed probe moves on to the next
/// address: once a connection works, the mail goes over it and its outcome is final, so a mail
/// the server accepted or refused is never sent again. The whole attempt runs inside the
/// [`SEND_TIMEOUT`] of `send_limited`.
async fn smtp_send(smtp: &SmtpSettings, mail: &Mail) -> Result<(), MailError> {
    let from: Address = smtp.from_address.parse().map_err(|_| MailError::Config)?;
    let to: Address = mail.to.parse().map_err(|_| MailError::Invalid)?;
    let from_name = (!smtp.from_name.is_empty()).then(|| smtp.from_name.clone());
    let message = Message::builder()
        .from(Mailbox::new(from_name, from))
        .to(Mailbox::new(None, to))
        .subject(mail.subject.clone())
        .header(ContentType::TEXT_PLAIN)
        .body(mail.body.clone())
        .map_err(|_| MailError::Invalid)?;
    let targets: Vec<String> = if smtp.security == SmtpSecurity::None {
        // Never over a network: credentials and mail would travel in the clear.
        if !is_local_host(&smtp.host) {
            return Err(MailError::Config);
        }
        vec![smtp.host.clone()]
    } else {
        // Connect to an address that was checked, but verify the certificate for the host name.
        resolve_allowed(&smtp.host, smtp.port)
            .await?
            .iter()
            .map(|a| a.ip().to_string())
            .collect()
    };
    let last = targets.len().saturating_sub(1);
    for (index, target) in targets.iter().enumerate() {
        let transport = transport_to(smtp, target)?;
        if index < last {
            match transport.test_connection().await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) if tries_next_address(failure_of(&e)) => continue,
                Err(e) => return Err(classify(&e)),
            }
        }
        return transport
            .send(message)
            .await
            .map(|_| ())
            .map_err(|e| classify(&e));
    }
    Err(MailError::Failed)
}

/// What became of a notice for one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// It reached the person.
    Delivered,
    /// It cannot be delivered and trying again will not help (the server rejected this recipient
    /// for good): the claim stays, so it is not tried every run.
    Dropped,
    /// Not delivered now: the claim is given back and the next run tries again.
    Retry,
}

/// Opens after the first mail of a run that failed for a reason that is not the recipient (the
/// server is unreachable or slow, the login or the sender is refused, the configuration is
/// wrong): the rest of the run skips mail, so a dead server costs one wait, not one per person.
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
        if let (Err(MailError::Failed | MailError::Config), Some(breaker)) = (&result, breaker) {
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
            tracing::warn!(person_id = %person_id, tag = %notice.tag, "e-mail notice rejected for this recipient");
            Delivery::Dropped
        }
        Some(Err(outcome @ (MailError::Failed | MailError::Config))) => {
            tracing::warn!(person_id = %person_id, ?outcome, tag = %notice.tag, "e-mail notice not sent");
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
    fn the_enhanced_status_code_is_read_from_the_reply_text() {
        assert_eq!(enhanced_status("5.1.1 Mailbox unknown"), Some((1, 1)));
        assert_eq!(enhanced_status("5.7.1"), Some((7, 1)));
        assert_eq!(enhanced_status("5.2.2 Full"), Some((2, 2)));
        // Another class, no code, or not a code at all.
        assert_eq!(enhanced_status("4.1.1 Try later"), None);
        assert_eq!(enhanced_status("Mailbox unknown"), None);
        assert_eq!(enhanced_status("5.1 short"), None);
        assert_eq!(enhanced_status("5.1.1.1 long"), None);
        assert_eq!(enhanced_status(""), None);
    }

    #[test]
    fn a_refused_recipient_drops_the_notice_and_leaves_the_rest_alone() {
        assert_eq!(classify_reply(550, Some((1, 1))), MailError::Invalid);
        assert_eq!(classify_reply(550, Some((1, 2))), MailError::Invalid);
        assert_eq!(classify_reply(554, Some((1, 6))), MailError::Invalid);
        assert_eq!(classify_reply(552, Some((2, 2))), MailError::Invalid);
        assert_eq!(classify_reply(552, None), MailError::Invalid);
        assert_eq!(classify_reply(552, Some((3, 4))), MailError::Invalid);
        for code in [550, 551, 553] {
            assert_eq!(classify_reply(code, None), MailError::Invalid, "{code}");
        }
    }

    #[test]
    fn a_refused_sender_or_policy_stops_the_run() {
        // 550 with 5.7.1 is the sender or a policy, not the recipient.
        assert_eq!(classify_reply(550, Some((7, 1))), MailError::Config);
        assert_eq!(classify_reply(554, Some((7, 8))), MailError::Config);
        assert_eq!(classify_reply(535, Some((7, 8))), MailError::Config);
        assert_eq!(classify_reply(530, Some((7, 0))), MailError::Config);
        // A bad sender address (5.1.7, 5.1.8) is not a bad recipient.
        assert_eq!(classify_reply(553, Some((1, 7))), MailError::Config);
        assert_eq!(classify_reply(550, Some((1, 8))), MailError::Config);
    }

    #[test]
    fn other_permanent_replies_keep_their_behaviour() {
        for code in [535, 530, 534, 554, 500, 503] {
            assert_eq!(classify_reply(code, None), MailError::Config, "{code}");
        }
        assert_eq!(classify_reply(554, Some((3, 4))), MailError::Config);
    }

    #[test]
    fn temporary_replies_retry_later() {
        for (code, enhanced) in [(421, None), (450, Some((1, 1))), (451, Some((7, 1)))] {
            assert_eq!(classify_reply(code, enhanced), MailError::Failed, "{code}");
        }
    }

    fn socket(ip: &str) -> std::net::SocketAddr {
        std::net::SocketAddr::new(ip.parse().unwrap(), 587)
    }

    #[test]
    fn every_allowed_address_is_kept_in_dns_order() {
        let resolved = vec![
            socket("2001:db8::1"),
            socket("127.0.0.1"),
            socket("192.0.2.10"),
            socket("169.254.169.254"),
            socket("192.0.2.11"),
        ];
        let allowed = allowed_addresses(resolved).unwrap();
        assert_eq!(
            allowed,
            vec![
                socket("2001:db8::1"),
                socket("192.0.2.10"),
                socket("192.0.2.11")
            ]
        );
    }

    #[test]
    fn a_name_that_only_resolves_to_blocked_addresses_is_refused() {
        let resolved = vec![socket("127.0.0.1"), socket("169.254.169.254")];
        assert_eq!(allowed_addresses(resolved), Err(MailError::Config));
        assert_eq!(allowed_addresses(Vec::new()), Err(MailError::Failed));
    }

    #[test]
    fn only_a_missing_connection_moves_on_to_the_next_address() {
        assert!(tries_next_address(Failure::Connection));
        // The server answered, or the library gave up: the same on every address, and the mail
        // may already be accepted.
        assert!(!tries_next_address(Failure::Reply));
        assert!(!tries_next_address(Failure::Local));
    }

    #[test]
    fn the_test_mail_says_what_it_is() {
        let mailer = RecordingMailer::new(Ok(()));
        let mail = channel(&mailer).test_mail("admin@example.org".into());
        assert_eq!(mail.subject, "Testmail");
        assert!(mail.body.contains("https://tijd.example.org"));
    }
}
