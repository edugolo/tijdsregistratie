//! The e-mail channel: plain-text notices over SMTP for people Web Push does not reach.
//!
//! The configuration is the admin's (`organisation_settings`, see `email_settings`). A notice of
//! the push channel ([`push::Notice`]) becomes a short mail: its title is the subject, its text
//! and a link to the app the body. No HTML, no images, no tracking. An address, the text of a mail
//! or a credential is never logged: only person ids and the outcome.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use crypto::DataKeys;
use domain::{SmtpSecurity, is_blocked_smtp_ip, is_local_host};
use i18n_embed_fl::fl;
use lettre::Address;
use lettre::message::header::ContentType;
use lettre::message::{Mailbox, Message};
use lettre::transport::smtp::authentication::{Credentials, DEFAULT_MECHANISMS};
use lettre::transport::smtp::client::{AsyncSmtpConnection, Tls, TlsParameters};
use lettre::transport::smtp::commands::{Data, Mail as MailFrom, Rcpt};
use lettre::transport::smtp::extension::ClientId;
use lettre::transport::smtp::response::Severity;
use push::Notice;
use sqlx::PgPool;
use store::repo::email_verification::CODE_TTL_MINUTES;
use store::repo::person;
use store::repo::settings::{self, SmtpSettings};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::client::i18n::LANGUAGE_LOADER;

/// How long getting a usable connection to one address of the SMTP server may take (TCP, greeting,
/// TLS or STARTTLS, EHLO). Running out of time counts as a failure to connect.
const SMTP_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one whole mail may take (connect, TLS, login, send), whatever the server does. With
/// at most [`MAX_ADDRESSES`] addresses at [`SMTP_TIMEOUT`] each, the last address still has time
/// to send.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// How many addresses of the server are tried at most.
const MAX_ADDRESSES: usize = 4;
/// How long the goodbye (QUIT) after a mail may take. It runs on its own and never changes the
/// outcome of the mail.
const GOODBYE_TIMEOUT: Duration = Duration::from_secs(2);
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
    /// The server was unreachable, too slow or answered with a temporary error to the greeting,
    /// the login or MAIL FROM: try again later, and skip the rest of the run.
    Failed,
    /// A temporary answer about this mail or recipient (4xx to RCPT TO, DATA or the end of the
    /// message, for example a mailbox that is full for now): try this person again later. The
    /// server and the settings are fine, so the rest of the run goes on.
    Deferred,
    /// The configuration is unusable for everybody: login refused, sender refused (MAIL FROM),
    /// a policy refusal (5.7.x), a server that does not offer the encryption asked for, a
    /// certificate the server is refused for, a server name that is not allowed. Fix the
    /// settings; until then every mail fails the same way, so nothing is dropped.
    Config,
}

pub type MailFuture<'a> = Pin<Box<dyn Future<Output = Result<(), MailError>> + Send + 'a>>;

/// Sends one mail with the given SMTP configuration. A trait so tests record instead of connecting.
pub trait Mailer: Send + Sync {
    fn send<'a>(&'a self, smtp: &'a SmtpSettings, mail: &'a Mail) -> MailFuture<'a>;
}

/// The real mailer: one connection per mail, rustls, at most [`SEND_TIMEOUT`] per mail.
pub struct SmtpMailer;

impl Mailer for SmtpMailer {
    fn send<'a>(&'a self, smtp: &'a SmtpSettings, mail: &'a Mail) -> MailFuture<'a> {
        Box::pin(smtp_send(smtp, mail))
    }
}

/// One to three ASCII digits (RFC 3463 allows no more), no sign.
fn status_part(part: &str) -> Option<u16> {
    if (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()) {
        part.parse().ok()
    } else {
        None
    }
}

/// The enhanced status code of RFC 3463 (`5.1.1`) as (subject, detail), when the reply text starts
/// with one of class 5.
fn enhanced_status(message: &str) -> Option<(u16, u16)> {
    let word = message.split_whitespace().next()?;
    let mut parts = word.split('.');
    let class = status_part(parts.next()?)?;
    let subject = status_part(parts.next()?)?;
    let detail = status_part(parts.next()?)?;
    (class == 5 && parts.next().is_none()).then_some((subject, detail))
}

/// What a permanent or temporary reply means, from the reply code and the enhanced status code
/// (if the server sent one). When there is an enhanced code only that decides, the reply code
/// alone cannot say what was refused:
///
/// | Reply | Enhanced | Outcome |
/// | --- | --- | --- |
/// | 4xx | any | `Failed` (temporary, try again later) |
/// | 5xx | 5.1.7, 5.1.8 (bad sender address), 5.2.3 (message too long) | `Config` |
/// | 5xx | other 5.1.x (bad destination), other 5.2.x (mailbox status) | `Invalid` |
/// | 5xx | any other (5.3.x message too big, 5.4.x, 5.5.x, 5.7.x policy) | `Config` |
/// | 550 to 553 | none | `Invalid` |
/// | other 5xx | none | `Config` |
fn classify_reply(code: u16, enhanced: Option<(u16, u16)>) -> MailError {
    if code < 500 {
        return MailError::Failed;
    }
    match enhanced {
        Some((1, 7 | 8) | (2, 3)) => MailError::Config,
        Some((1 | 2, _)) => MailError::Invalid,
        Some(_) => MailError::Config,
        None if matches!(code, 550..=553) => MailError::Invalid,
        None => MailError::Config,
    }
}

/// The step of the SMTP conversation a reply answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Connect, greeting, EHLO, STARTTLS.
    Connect,
    /// AUTH.
    Auth,
    /// MAIL FROM: a refusal is about the sender or the policy, never the recipient.
    MailFrom,
    /// RCPT TO: a refusal is about this recipient, whatever the enhanced code says.
    Rcpt,
    /// DATA and the end of the message: [`classify_reply`] decides.
    Data,
}

/// What a reply to `stage` means for the notice:
///
/// | Stage | 4xx | 5xx |
/// | --- | --- | --- |
/// | connect, STARTTLS | `Failed` | `Config` |
/// | AUTH | `Failed` | `Config` |
/// | MAIL FROM | `Failed` | `Config` |
/// | RCPT TO | `Deferred` | `Invalid` |
/// | DATA, end of data | `Deferred` | [`classify_reply`] |
fn classify_at(stage: Stage, code: u16, enhanced: Option<(u16, u16)>) -> MailError {
    if code < 500 {
        return match stage {
            Stage::Rcpt | Stage::Data => MailError::Deferred,
            Stage::Connect | Stage::Auth | Stage::MailFrom => MailError::Failed,
        };
    }
    match stage {
        Stage::Connect | Stage::Auth | Stage::MailFrom => MailError::Config,
        Stage::Rcpt => MailError::Invalid,
        Stage::Data => classify_reply(code, enhanced),
    }
}

/// The reply code of an error that came from a reply of the server.
fn reply_code(error: &lettre::transport::smtp::Error) -> Option<u16> {
    error
        .status()
        .and_then(|c| c.to_string().parse::<u16>().ok())
}

/// The TLS handshake was refused by the library (certificate not valid for the name, no common
/// protocol): the library reports it as an I/O error of kind `InvalidData` in the source chain.
fn tls_rejected(error: &lettre::transport::smtp::Error) -> bool {
    let mut source = std::error::Error::source(error);
    while let Some(e) = source {
        if e.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::InvalidData)
        {
            return true;
        }
        source = e.source();
    }
    false
}

/// What an SMTP error at `stage` means for the notice: a thin adapter from the library's error to
/// [`classify_at`]. The text of the reply (the source of the error) is only parsed for the
/// enhanced status code, never logged. No reply: a refused certificate or a library that cannot
/// do what the settings ask (no login mechanism, no STARTTLS) is the configuration; a refused,
/// reset or slow connection is [`MailError::Failed`]. Only the connect stage can fail the TLS
/// handshake.
fn classify(stage: Stage, error: &lettre::transport::smtp::Error) -> MailError {
    if let Some(code) = reply_code(error) {
        let enhanced =
            std::error::Error::source(error).and_then(|text| enhanced_status(&text.to_string()));
        classify_at(stage, code, enhanced)
    } else if error.is_client()
        || error.is_tls()
        || (stage == Stage::Connect && tls_rejected(error))
    {
        MailError::Config
    } else {
        MailError::Failed
    }
}

/// Whether getting a connection failed before the server answered anything that could differ per
/// address: refused, timed out, reset, handshake failure. Only then the next address is tried; a
/// reply of the server (greeting, STARTTLS) would be the same on every address.
fn is_connection_failure(error: &lettre::transport::smtp::Error) -> bool {
    reply_code(error).is_none() && !error.is_response() && !error.is_client()
}

static BLOCKED_SKIPPED_LOGGED: AtomicBool = AtomicBool::new(false);

/// The addresses a server name resolved to that the server may connect to, in the order DNS
/// returned them. A blocked address (loopback, link-local, metadata, ...) is never used.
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
/// and the connection (DNS rebinding). Skipped blocked addresses are logged once per process
/// (the host name is configuration; no address is logged).
async fn resolve_allowed(host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, MailError> {
    let addresses: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| MailError::Failed)?
        .collect();
    let resolved = addresses.len();
    let allowed = allowed_addresses(addresses)?;
    if allowed.len() < resolved && !BLOCKED_SKIPPED_LOGGED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            host,
            "the e-mail server name also resolves to blocked addresses; they are skipped"
        );
    }
    Ok(allowed)
}

/// The TLS setting of the connection: none (a server on this machine), STARTTLS (required) or TLS
/// from the first byte. The certificate is verified, and the SNI sent, for the configured host name.
fn tls_for(smtp: &SmtpSettings) -> Result<Tls, MailError> {
    if smtp.security == SmtpSecurity::None {
        return Ok(Tls::None);
    }
    let tls = TlsParameters::new(smtp.host.clone()).map_err(|_| MailError::Config)?;
    Ok(if smtp.security == SmtpSecurity::Tls {
        Tls::Wrapper(tls)
    } else {
        Tls::Required(tls)
    })
}

/// Connects to `target` (a checked address, or the local host) and, for STARTTLS, upgrades.
async fn open(
    target: std::net::SocketAddr,
    tls: &Tls,
) -> Result<AsyncSmtpConnection, lettre::transport::smtp::Error> {
    let hello = ClientId::default();
    let wrapper = match tls {
        Tls::Wrapper(parameters) => Some(parameters.clone()),
        _ => None,
    };
    let mut connection =
        AsyncSmtpConnection::connect_tokio1(target, Some(SMTP_TIMEOUT), &hello, wrapper, None)
            .await?;
    if let Tls::Required(parameters) = tls {
        connection.starttls(parameters.clone(), &hello).await?;
    }
    Ok(connection)
}

/// What to do with the connection after the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Close {
    /// Say goodbye (QUIT) and close.
    Quit,
    /// Close without a word: the server answered something that does not belong to the command,
    /// so the conversation is out of step and anything more would be misread.
    Drop,
}

/// One mail over an open connection: login (once), MAIL FROM, RCPT TO, DATA, the message. Each
/// refusal is classified by the step that was refused. `close` says how to end the connection.
async fn converse(
    connection: &mut AsyncSmtpConnection,
    smtp: &SmtpSettings,
    from: &Address,
    to: &Address,
    message: &[u8],
    close: &mut Close,
) -> Result<(), MailError> {
    if let Some(username) = &smtp.username {
        let credentials =
            Credentials::new(username.clone(), smtp.password.clone().unwrap_or_default());
        connection
            .auth(DEFAULT_MECHANISMS, &credentials)
            .await
            .map_err(|e| classify(Stage::Auth, &e))?;
    }
    connection
        .command(MailFrom::new(Some(from.clone()), vec![]))
        .await
        .map_err(|e| classify(Stage::MailFrom, &e))?;
    connection
        .command(Rcpt::new(to.clone(), vec![]))
        .await
        .map_err(|e| classify(Stage::Rcpt, &e))?;
    let go_ahead = connection
        .command(Data)
        .await
        .map_err(|e| classify(Stage::Data, &e))?;
    if !go_ahead.has_code(354) {
        *close = Close::Drop;
        return Err(MailError::Failed);
    }
    let accepted = connection
        .message(message)
        .await
        .map_err(|e| classify(Stage::Data, &e))?;
    if accepted.code().severity == Severity::PositiveCompletion {
        Ok(())
    } else {
        *close = Close::Drop;
        Err(MailError::Failed)
    }
}

/// Ends the connection on its own, so the goodbye can neither delay nor change the outcome of the
/// mail: an accepted mail stays accepted whatever the server does on QUIT.
fn hang_up(mut connection: AsyncSmtpConnection, close: Close) {
    if close == Close::Quit {
        tokio::spawn(async move {
            let _ = tokio::time::timeout(GOODBYE_TIMEOUT, connection.abort()).await;
        });
    }
}

/// The error to keep when several addresses failed to connect: a configuration problem (for
/// example a refused certificate) wins over a later connection failure, else the latest error.
fn worst_connect_error(earlier: Option<MailError>, latest: MailError) -> MailError {
    if earlier == Some(MailError::Config) {
        MailError::Config
    } else {
        latest
    }
}

/// Sends the mail over the first of `targets` that gives a connection. Only a failure to connect
/// (refused, timed out, TLS handshake, in [`SMTP_TIMEOUT`]) moves on to the next target. Once a
/// connection is up the conversation runs on it and its outcome is final: MAIL FROM is never sent
/// twice, so a mail the server accepted or refused is never sent to another address.
async fn send_over(
    smtp: &SmtpSettings,
    targets: &[std::net::SocketAddr],
    tls: &Tls,
    from: &Address,
    to: &Address,
    message: &[u8],
) -> Result<(), MailError> {
    let mut failed = None;
    for target in targets {
        let error = match tokio::time::timeout(SMTP_TIMEOUT, open(*target, tls)).await {
            Ok(Ok(mut connection)) => {
                let mut close = Close::Quit;
                let result = converse(&mut connection, smtp, from, to, message, &mut close).await;
                hang_up(connection, close);
                return result;
            }
            Ok(Err(e)) if is_connection_failure(&e) => classify(Stage::Connect, &e),
            Ok(Err(e)) => return Err(classify(Stage::Connect, &e)),
            Err(_) => MailError::Failed,
        };
        failed = Some(worst_connect_error(failed, error));
    }
    Err(failed.unwrap_or(MailError::Failed))
}

async fn smtp_send(smtp: &SmtpSettings, mail: &Mail) -> Result<(), MailError> {
    let from: Address = smtp.from_address.parse().map_err(|_| MailError::Config)?;
    let to: Address = mail.to.parse().map_err(|_| MailError::Invalid)?;
    let from_name = (!smtp.from_name.is_empty()).then(|| smtp.from_name.clone());
    let message = Message::builder()
        .from(Mailbox::new(from_name, from.clone()))
        .to(Mailbox::new(None, to.clone()))
        .subject(mail.subject.clone())
        .header(ContentType::TEXT_PLAIN)
        .body(mail.body.clone())
        .map_err(|_| MailError::Invalid)?;
    let mut targets: Vec<std::net::SocketAddr> = if smtp.security == SmtpSecurity::None {
        // Never over a network: credentials and mail would travel in the clear.
        if !is_local_host(&smtp.host) {
            return Err(MailError::Config);
        }
        tokio::net::lookup_host((smtp.host.as_str(), smtp.port))
            .await
            .map_err(|_| MailError::Failed)?
            .collect()
    } else {
        // Connect to an address that was checked, but verify the certificate for the host name.
        resolve_allowed(&smtp.host, smtp.port).await?
    };
    targets.truncate(MAX_ADDRESSES);
    let tls = tls_for(smtp)?;
    send_over(smtp, &targets, &tls, &from, &to, &message.formatted()).await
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
/// Also counts the mails of the run, to notice a server that refuses every recipient.
#[derive(Clone, Default)]
pub struct MailBreaker {
    open: Arc<AtomicBool>,
    attempted: Arc<AtomicUsize>,
    refused: Arc<AtomicUsize>,
}

/// From this many mails on, a run in which every recipient was refused points at the settings.
const REFUSED_ALL_FROM: usize = 3;

/// Every one of at least [`REFUSED_ALL_FROM`] mails was refused as to its recipient.
fn all_refused(attempted: usize, refused: usize) -> bool {
    attempted >= REFUSED_ALL_FROM && refused == attempted
}

impl MailBreaker {
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    fn trip(&self) {
        self.open.store(true, Ordering::Relaxed);
    }

    fn record(&self, result: &Result<(), MailError>) {
        self.attempted.fetch_add(1, Ordering::Relaxed);
        if *result == Err(MailError::Invalid) {
            self.refused.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Logs one warning at the end of a run in which the server refused every recipient (no
    /// address or person is logged): a wrong setting can look like that.
    pub fn warn_if_all_refused(&self) {
        let attempted = self.attempted.load(Ordering::Relaxed);
        if all_refused(attempted, self.refused.load(Ordering::Relaxed)) {
            tracing::warn!(
                attempted,
                "the mail server refused every recipient of this run; check the e-mail settings"
            );
        }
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
        if let Some(breaker) = breaker {
            breaker.record(&result);
            if matches!(result, Err(MailError::Failed | MailError::Config)) {
                breaker.trip();
            }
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
        Some(Err(outcome @ (MailError::Failed | MailError::Deferred | MailError::Config))) => {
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
        assert_eq!(enhanced_status("5.001.1 padded to three"), Some((1, 1)));
        // Another class, no code, not a code at all, or a malformed one.
        assert_eq!(enhanced_status("4.1.1 Try later"), None);
        assert_eq!(enhanced_status("Mailbox unknown"), None);
        assert_eq!(enhanced_status("5.1 short"), None);
        assert_eq!(enhanced_status("5.1.1.1 long"), None);
        assert_eq!(enhanced_status("5.+1.1 sign"), None);
        assert_eq!(enhanced_status("5.1.0001 too wide"), None);
        assert_eq!(enhanced_status("5..1 empty"), None);
        assert_eq!(enhanced_status(""), None);
    }

    #[test]
    fn with_an_enhanced_code_only_that_decides() {
        // Bad destination and mailbox status: this recipient only.
        for (subject, detail) in [(1, 1), (1, 2), (1, 6), (2, 1), (2, 2), (2, 4)] {
            for code in [550, 552, 554] {
                assert_eq!(
                    classify_reply(code, Some((subject, detail))),
                    MailError::Invalid,
                    "{code} 5.{subject}.{detail}"
                );
            }
        }
        // Bad sender address, message too long or too big, security, policy: everybody.
        for (subject, detail) in [
            (1, 7),
            (1, 8),
            (2, 3),
            (3, 4),
            (4, 1),
            (5, 1),
            (7, 1),
            (7, 8),
        ] {
            for code in [550, 552, 553, 554] {
                assert_eq!(
                    classify_reply(code, Some((subject, detail))),
                    MailError::Config,
                    "{code} 5.{subject}.{detail}"
                );
            }
        }
    }

    #[test]
    fn without_an_enhanced_code_the_reply_code_decides() {
        for code in [550, 551, 552, 553] {
            assert_eq!(classify_reply(code, None), MailError::Invalid, "{code}");
        }
        for code in [535, 530, 534, 554, 500, 503] {
            assert_eq!(classify_reply(code, None), MailError::Config, "{code}");
        }
    }

    #[test]
    fn temporary_replies_retry_later() {
        for (code, enhanced) in [(421, None), (450, Some((1, 1))), (451, Some((7, 1)))] {
            assert_eq!(classify_reply(code, enhanced), MailError::Failed, "{code}");
            // Greeting, login and sender: the server is not usable now, skip the rest of the run.
            for stage in [Stage::Connect, Stage::Auth, Stage::MailFrom] {
                assert_eq!(classify_at(stage, code, enhanced), MailError::Failed);
            }
            // Recipient and message: only this person is tried again later.
            for stage in [Stage::Rcpt, Stage::Data] {
                assert_eq!(classify_at(stage, code, enhanced), MailError::Deferred);
            }
        }
    }

    #[test]
    fn a_configuration_problem_wins_over_a_later_connection_failure() {
        assert_eq!(
            worst_connect_error(Some(MailError::Config), MailError::Failed),
            MailError::Config
        );
        assert_eq!(
            worst_connect_error(Some(MailError::Failed), MailError::Config),
            MailError::Config
        );
        assert_eq!(
            worst_connect_error(Some(MailError::Failed), MailError::Failed),
            MailError::Failed
        );
        assert_eq!(
            worst_connect_error(None, MailError::Failed),
            MailError::Failed
        );
    }

    #[test]
    fn the_stage_of_a_permanent_refusal_says_whose_problem_it_is() {
        // Sender, login, connection: every mail would fail.
        for stage in [Stage::Connect, Stage::Auth, Stage::MailFrom] {
            for enhanced in [None, Some((1, 1)), Some((7, 1))] {
                assert_eq!(classify_at(stage, 550, enhanced), MailError::Config);
            }
        }
        // A refused recipient is that recipient's problem, whatever the enhanced code.
        for enhanced in [None, Some((1, 1)), Some((7, 1)), Some((3, 4))] {
            assert_eq!(classify_at(Stage::Rcpt, 550, enhanced), MailError::Invalid);
        }
        // After DATA the reply is classified as a whole.
        assert_eq!(classify_at(Stage::Data, 552, None), MailError::Invalid);
        assert_eq!(
            classify_at(Stage::Data, 552, Some((3, 4))),
            MailError::Config
        );
        assert_eq!(
            classify_at(Stage::Data, 554, Some((2, 2))),
            MailError::Invalid
        );
        assert_eq!(classify_at(Stage::Data, 554, None), MailError::Config);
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
    fn a_run_where_every_recipient_is_refused_points_at_the_settings() {
        assert!(!all_refused(0, 0));
        assert!(!all_refused(2, 2));
        assert!(all_refused(3, 3));
        assert!(all_refused(10, 10));
        assert!(!all_refused(10, 9));
    }

    /// The replies of a scripted SMTP server to the steps of one mail.
    #[derive(Clone, Copy)]
    struct Script {
        greeting: &'static str,
        auth: &'static str,
        mail: &'static str,
        rcpt: &'static str,
        data: &'static str,
        end: &'static str,
        /// Whether the server answers QUIT; when not, it keeps the connection open.
        answers_quit: bool,
    }

    impl Script {
        fn accepting() -> Self {
            Self {
                greeting: "220 smtp.example.org ready\r\n",
                auth: "235 2.7.0 Authentication successful\r\n",
                mail: "250 2.1.0 Ok\r\n",
                rcpt: "250 2.1.5 Ok\r\n",
                data: "354 Go ahead\r\n",
                end: "250 2.0.0 Queued\r\n",
                answers_quit: true,
            }
        }
    }

    /// A scripted SMTP server on a local port: what every connection it got said, in order.
    struct Server {
        port: u16,
        transcripts: Arc<std::sync::Mutex<Vec<Vec<String>>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Server {
        async fn start(script: Script) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let transcripts = Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = transcripts.clone();
            let task = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let index = {
                        let mut all = log.lock().unwrap();
                        all.push(Vec::new());
                        all.len() - 1
                    };
                    tokio::spawn(serve(stream, script, log.clone(), index));
                }
            });
            Self {
                port,
                transcripts,
                task,
            }
        }

        fn connections(&self) -> usize {
            self.transcripts.lock().unwrap().len()
        }

        /// How often `verb` was seen, over all connections.
        fn count(&self, verb: &str) -> usize {
            self.transcripts
                .lock()
                .unwrap()
                .iter()
                .flatten()
                .filter(|v| *v == verb)
                .count()
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// Serves one connection and records the verbs it sees in `log[index]`.
    async fn serve(
        stream: tokio::net::TcpStream,
        script: Script,
        log: Arc<std::sync::Mutex<Vec<Vec<String>>>>,
        index: usize,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        let _ = write.write_all(script.greeting.as_bytes()).await;
        let mut line = String::new();
        loop {
            line.clear();
            if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let verb = line
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            log.lock().unwrap()[index].push(verb.clone());
            let reply = match verb.as_str() {
                "EHLO" => "250-smtp.example.org\r\n250 AUTH PLAIN LOGIN\r\n",
                "AUTH" => script.auth,
                "MAIL" => script.mail,
                "RCPT" => script.rcpt,
                "DATA" => script.data,
                "QUIT" => {
                    if script.answers_quit {
                        let _ = write.write_all(b"221 Bye\r\n").await;
                        return;
                    }
                    std::future::pending::<()>().await;
                    return;
                }
                _ => "500 5.5.2 Unknown command\r\n",
            };
            let _ = write.write_all(reply.as_bytes()).await;
            if verb == "DATA" && reply.starts_with("354") {
                // The message ends with a line with a single dot.
                loop {
                    line.clear();
                    if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if line == ".\r\n" {
                        break;
                    }
                }
                let _ = write.write_all(script.end.as_bytes()).await;
            }
        }
    }

    fn local_settings(port: u16) -> SmtpSettings {
        SmtpSettings {
            enabled: true,
            host: "127.0.0.1".into(),
            port,
            security: SmtpSecurity::None,
            username: Some("robot".into()),
            password: Some("not-a-real-password".into()),
            from_address: "tijd@example.org".into(),
            from_name: String::new(),
        }
    }

    fn a_mail() -> Mail {
        Mail {
            to: "els@example.org".into(),
            subject: "Test".into(),
            body: "Hallo\r\n".into(),
        }
    }

    /// A scripted test fails instead of hanging when something waits for ever.
    async fn within<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(20), future)
            .await
            .expect("the scripted test timed out")
    }

    /// Sends one mail to a scripted server through the channel, with a breaker. Returns the
    /// result, whether the breaker opened, and the server.
    async fn send_to_script(script: Script) -> (Result<(), MailError>, bool, Server) {
        within(async {
            let server = Server::start(script).await;
            let channel = MailChannel::new(Arc::new(SmtpMailer), "https://tijd.example.org");
            let breaker = MailBreaker::default();
            let result = channel
                .send_limited(&local_settings(server.port), &a_mail(), Some(&breaker))
                .await
                .unwrap();
            (result, breaker.is_open(), server)
        })
        .await
    }

    fn addresses() -> (Address, Address) {
        (
            "tijd@example.org".parse().unwrap(),
            "els@example.org".parse().unwrap(),
        )
    }

    const BODY: &[u8] = b"Subject: Test\r\n\r\nHallo\r\n";

    #[tokio::test]
    async fn a_mail_is_sent_with_one_login_and_one_sender() {
        let (result, tripped, server) = send_to_script(Script::accepting()).await;
        assert_eq!(result, Ok(()));
        assert!(!tripped);
        assert_eq!(server.connections(), 1);
        assert_eq!(server.count("AUTH"), 1);
        assert_eq!(server.count("MAIL"), 1);
        assert_eq!(server.count("RCPT"), 1);
        assert_eq!(server.count("DATA"), 1);
    }

    #[tokio::test]
    async fn a_policy_refusal_of_the_recipient_drops_only_that_mail() {
        let script = Script {
            rcpt: "550 5.7.1 Relay denied\r\n",
            ..Script::accepting()
        };
        let (result, tripped, _) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Invalid));
        assert!(!tripped);
    }

    #[tokio::test]
    async fn a_multi_line_refusal_of_the_recipient_is_read_whole() {
        let script = Script {
            rcpt: "550-5.1.1 The mailbox\r\n550 5.1.1 does not exist\r\n",
            ..Script::accepting()
        };
        let (result, tripped, _) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Invalid));
        assert!(!tripped);
    }

    #[tokio::test]
    async fn a_refused_sender_stops_the_run() {
        let script = Script {
            mail: "553 5.7.1 Sender not allowed\r\n",
            ..Script::accepting()
        };
        let (result, tripped, server) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Config));
        assert!(tripped);
        assert_eq!(server.count("RCPT"), 0);
    }

    #[tokio::test]
    async fn a_refused_login_stops_the_run() {
        let script = Script {
            auth: "535 5.7.8 Bad credentials\r\n",
            ..Script::accepting()
        };
        let (result, tripped, server) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Config));
        assert!(tripped);
        assert_eq!(server.count("MAIL"), 0);
    }

    #[tokio::test]
    async fn a_refused_greeting_stops_the_run() {
        let script = Script {
            greeting: "554 5.3.2 No service\r\n",
            ..Script::accepting()
        };
        let (result, tripped, server) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Config));
        assert!(tripped);
        assert_eq!(server.count("AUTH"), 0);
        assert_eq!(server.count("MAIL"), 0);
    }

    #[tokio::test]
    async fn a_full_mailbox_at_the_end_of_the_message_drops_only_that_mail() {
        let script = Script {
            end: "552 Mailbox full\r\n",
            ..Script::accepting()
        };
        let (result, tripped, _) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Invalid));
        assert!(!tripped);
    }

    #[tokio::test]
    async fn a_message_that_is_too_big_at_the_end_stops_the_run() {
        let script = Script {
            end: "552 5.3.4 Message too big\r\n",
            ..Script::accepting()
        };
        let (result, tripped, _) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Config));
        assert!(tripped);
    }

    #[tokio::test]
    async fn a_temporary_refusal_of_the_recipient_tries_again_without_stopping_the_run() {
        let script = Script {
            rcpt: "452 4.2.2 Mailbox full for now\r\n",
            ..Script::accepting()
        };
        let (result, tripped, _) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Deferred));
        assert!(!tripped);
    }

    #[tokio::test]
    async fn a_temporary_answer_at_the_end_of_the_message_does_not_stop_the_run() {
        let script = Script {
            end: "451 4.7.1 Greylisted, try later\r\n",
            ..Script::accepting()
        };
        let (result, tripped, _) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Deferred));
        assert!(!tripped);
    }

    #[tokio::test]
    async fn a_temporary_answer_to_the_sender_stops_the_run() {
        let script = Script {
            mail: "451 4.3.0 Local error\r\n",
            ..Script::accepting()
        };
        let (result, tripped, _) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Failed));
        assert!(tripped);
    }

    #[tokio::test]
    async fn an_accepted_mail_stays_accepted_when_the_goodbye_hangs() {
        let script = Script {
            answers_quit: false,
            ..Script::accepting()
        };
        let (result, tripped, server) = send_to_script(script).await;
        assert_eq!(result, Ok(()));
        assert!(!tripped);
        assert_eq!(server.count("MAIL"), 1);
    }

    #[tokio::test]
    async fn an_unexpected_answer_to_data_closes_without_a_goodbye() {
        let script = Script {
            data: "250 2.0.0 Not what DATA gets\r\n",
            ..Script::accepting()
        };
        let (result, tripped, server) = send_to_script(script).await;
        assert_eq!(result, Err(MailError::Failed));
        assert!(tripped);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(server.count("QUIT"), 0);
    }

    #[tokio::test]
    async fn starttls_that_is_not_offered_is_a_configuration_problem() {
        let result = within(async {
            let server = Server::start(Script::accepting()).await;
            let (from, to) = addresses();
            let tls = Tls::Required(TlsParameters::new("smtp.example.org".into()).unwrap());
            let target = std::net::SocketAddr::from(([127, 0, 0, 1], server.port));
            let result = send_over(
                &local_settings(server.port),
                &[target],
                &tls,
                &from,
                &to,
                BODY,
            )
            .await;
            (result, server)
        })
        .await;
        assert_eq!(result.0, Err(MailError::Config));
        assert_eq!(result.1.count("AUTH"), 0);
        assert_eq!(result.1.count("MAIL"), 0);
    }

    #[tokio::test]
    async fn the_next_address_is_tried_only_when_no_connection_could_be_made() {
        within(async {
            let server = Server::start(Script::accepting()).await;
            let (from, to) = addresses();
            // Nothing listens on 127.0.0.2 at this port: the connection is refused.
            let targets = [
                std::net::SocketAddr::from(([127, 0, 0, 2], server.port)),
                std::net::SocketAddr::from(([127, 0, 0, 1], server.port)),
            ];
            let result = send_over(
                &local_settings(server.port),
                &targets,
                &Tls::None,
                &from,
                &to,
                BODY,
            )
            .await;
            assert_eq!(result, Ok(()));
            assert_eq!(server.connections(), 1);
            assert_eq!(server.count("MAIL"), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn a_refusal_by_the_server_is_not_tried_on_another_address() {
        within(async {
            let script = Script {
                rcpt: "550 5.1.1 No such user\r\n",
                ..Script::accepting()
            };
            let server = Server::start(script).await;
            let (from, to) = addresses();
            // The same server twice: a second attempt would be a second connection.
            let target = std::net::SocketAddr::from(([127, 0, 0, 1], server.port));
            let result = send_over(
                &local_settings(server.port),
                &[target, target],
                &Tls::None,
                &from,
                &to,
                BODY,
            )
            .await;
            assert_eq!(result, Err(MailError::Invalid));
            assert_eq!(server.connections(), 1);
            assert_eq!(server.count("MAIL"), 1);
        })
        .await;
    }

    #[test]
    fn the_test_mail_says_what_it_is() {
        let mailer = RecordingMailer::new(Ok(()));
        let mail = channel(&mailer).test_mail("admin@example.org".into());
        assert_eq!(mail.subject, "Testmail");
        assert!(mail.body.contains("https://tijd.example.org"));
    }
}
