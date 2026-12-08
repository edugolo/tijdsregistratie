//! The e-mail channel's pure rules: how an SMTP server is secured, and what counts as a usable
//! host name, port and address. The server checks every input with these; the mailer's parser
//! still has the last word on an address.

use std::net::IpAddr;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ParseEnumError;

/// The longest e-mail address (RFC 5321: 254 octets).
pub const MAX_EMAIL_CHARS: usize = 254;
/// The longest host name (RFC 1035: 253 characters).
pub const MAX_HOST_CHARS: usize = 253;
/// The longest sender name, user name or password.
pub const MAX_SMTP_TEXT_CHARS: usize = 200;

/// How the connection to the SMTP server is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmtpSecurity {
    /// Plain connection upgraded with STARTTLS (usually port 587).
    #[default]
    StartTls,
    /// TLS from the first byte (usually port 465).
    Tls,
    /// No encryption: only allowed for a server on this machine.
    None,
}

impl SmtpSecurity {
    pub const ALL: [SmtpSecurity; 3] = [Self::StartTls, Self::Tls, Self::None];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::StartTls => "starttls",
            Self::Tls => "tls",
            Self::None => "none",
        }
    }

    /// The port that goes with the security, as the form suggests it.
    pub fn default_port(self) -> u16 {
        match self {
            Self::StartTls => 587,
            Self::Tls => 465,
            Self::None => 25,
        }
    }
}

impl FromStr for SmtpSecurity {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "starttls" => Ok(Self::StartTls),
            "tls" => Ok(Self::Tls),
            "none" => Ok(Self::None),
            other => Err(ParseEnumError {
                kind: "smtp_security",
                value: other.to_string(),
            }),
        }
    }
}

/// Whether `host` names this machine, the only server that may be used without encryption.
pub fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1")
}

/// Whether the mail server must never be this address: this machine, link-local (which includes
/// the cloud metadata address 169.254.169.254), unspecified, broadcast or multicast. The one
/// exception, `localhost` or `127.0.0.1` without encryption, is decided by the caller with
/// [`is_local_host`]. Private ranges (10/8, 192.168/16 ...) stay allowed: an internal relay is
/// a normal choice.
pub fn is_blocked_smtp_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| is_blocked_smtp_ip(IpAddr::V4(v4)))
        }
    }
}

/// A plausible host name or IPv4 address: letters, digits, dots and hyphens, no empty label.
pub fn is_valid_smtp_host(host: &str) -> bool {
    !host.is_empty()
        && host.chars().count() <= MAX_HOST_CHARS
        && host
            .split('.')
            .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// A plausible address: one `@`, a local part and a host name with a dot (or `localhost`), no
/// spaces, control characters, quotes or angle brackets.
pub fn is_valid_email(address: &str) -> bool {
    if address.chars().count() > MAX_EMAIL_CHARS {
        return false;
    }
    let Some((local, host)) = address.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.chars().count() <= 64
        && local.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || "!#$%&'*+/=?^_`{|}~.-".contains(c)
                || (!c.is_ascii() && !c.is_control() && !c.is_whitespace())
        })
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && !host.contains('@')
        && is_valid_smtp_host(host)
        && (host.contains('.') || host == "localhost")
}

/// Whether `text` fits [`MAX_SMTP_TEXT_CHARS`] and has no control characters (a line break would
/// let a value inject headers or commands).
pub fn is_plain_smtp_text(text: &str) -> bool {
    text.chars().count() <= MAX_SMTP_TEXT_CHARS && !text.chars().any(char::is_control)
}

/// A new SMTP password: not empty, and plain text in the sense of [`is_plain_smtp_text`].
pub fn is_valid_smtp_password(password: &str) -> bool {
    !password.is_empty() && is_plain_smtp_text(password)
}

/// A field of the e-mail settings that failed [`check_smtp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpField {
    Host,
    Port,
    Security,
    FromAddress,
    FromName,
    Username,
}

impl SmtpField {
    /// The name the server reports an invalid field by.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Port => "port",
            Self::Security => "security",
            Self::FromAddress => "from_address",
            Self::FromName => "from_name",
            Self::Username => "username",
        }
    }
}

/// The e-mail settings to check. Text is expected trimmed, the host lowercased.
#[derive(Debug, Clone, Copy)]
pub struct SmtpCheck<'a> {
    pub enabled: bool,
    pub host: &'a str,
    pub port: u16,
    pub security: SmtpSecurity,
    pub from_address: &'a str,
    pub from_name: &'a str,
    pub username: &'a str,
}

/// The fields that are wrong, in form order. A server and a sender are required while the channel
/// is on (a filled-in one is always checked); without encryption only a server on this machine is
/// accepted. The one check behind the form and the server.
pub fn check_smtp(input: &SmtpCheck<'_>) -> Vec<SmtpField> {
    let mut wrong = Vec::new();
    let local = is_local_host(input.host);
    let blocked_ip = input
        .host
        .parse::<IpAddr>()
        .is_ok_and(|ip| !local && is_blocked_smtp_ip(ip));
    if (input.enabled || !input.host.is_empty()) && (!is_valid_smtp_host(input.host) || blocked_ip)
    {
        wrong.push(SmtpField::Host);
    }
    if input.port == 0 {
        wrong.push(SmtpField::Port);
    }
    // Without encryption only to this machine, and this machine only without encryption.
    if !input.host.is_empty() && (input.security == SmtpSecurity::None) != local {
        wrong.push(SmtpField::Security);
    }
    if (input.enabled || !input.from_address.is_empty()) && !is_valid_email(input.from_address) {
        wrong.push(SmtpField::FromAddress);
    }
    if !is_plain_smtp_text(input.from_name) {
        wrong.push(SmtpField::FromName);
    }
    if !is_plain_smtp_text(input.username) {
        wrong.push(SmtpField::Username);
    }
    wrong
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_round_trips_through_its_stored_name() {
        for security in SmtpSecurity::ALL {
            assert_eq!(security.as_str().parse(), Ok(security));
        }
        assert!("ssl".parse::<SmtpSecurity>().is_err());
    }

    #[test]
    fn each_security_suggests_its_usual_port() {
        assert_eq!(SmtpSecurity::StartTls.default_port(), 587);
        assert_eq!(SmtpSecurity::Tls.default_port(), 465);
        assert_eq!(SmtpSecurity::None.default_port(), 25);
    }

    #[test]
    fn only_this_machine_may_go_without_encryption() {
        assert!(is_local_host("localhost") && is_local_host("127.0.0.1"));
        assert!(!is_local_host("mail.example.org") && !is_local_host("10.0.0.1"));
    }

    #[test]
    fn hosts_are_plain_names_or_addresses() {
        assert!(is_valid_smtp_host("smtp.example.org"));
        assert!(is_valid_smtp_host("127.0.0.1"));
        for bad in [
            "",
            "smtp .example.org",
            "smtp.example.org/x",
            "smtp.example.org:25",
            "-a.example.org",
            "a..example.org",
            "user@example.org",
            "smtp.example.org.",
        ] {
            assert!(!is_valid_smtp_host(bad), "{bad:?}");
        }
        assert!(!is_valid_smtp_host(&"a".repeat(254)));
    }

    fn check(change: impl FnOnce(&mut SmtpCheck<'static>)) -> Vec<SmtpField> {
        let mut input = SmtpCheck {
            enabled: true,
            host: "smtp.example.org",
            port: 587,
            security: SmtpSecurity::StartTls,
            from_address: "tijd@example.org",
            from_name: "Tijdsregistratie",
            username: "gebruiker",
        };
        change(&mut input);
        check_smtp(&input)
    }

    #[test]
    fn a_complete_form_passes_and_every_wrong_field_is_named() {
        assert!(check(|_| {}).is_empty());
        assert_eq!(check(|i| i.host = "a b"), vec![SmtpField::Host]);
        assert_eq!(check(|i| i.host = ""), vec![SmtpField::Host]);
        assert_eq!(check(|i| i.port = 0), vec![SmtpField::Port]);
        assert_eq!(
            check(|i| i.security = SmtpSecurity::None),
            vec![SmtpField::Security]
        );
        assert_eq!(
            check(|i| {
                i.security = SmtpSecurity::None;
                i.host = "localhost";
            }),
            vec![]
        );
        // This machine only without encryption.
        assert_eq!(check(|i| i.host = "localhost"), vec![SmtpField::Security]);
        assert_eq!(check(|i| i.host = "127.0.0.1"), vec![SmtpField::Security]);
        assert_eq!(
            check(|i| i.from_address = "x"),
            vec![SmtpField::FromAddress]
        );
        assert_eq!(check(|i| i.from_name = "a\nb"), vec![SmtpField::FromName]);
        assert_eq!(check(|i| i.username = "a\nb"), vec![SmtpField::Username]);
        assert_eq!(
            check(|i| {
                i.host = "x y";
                i.port = 0;
            }),
            vec![SmtpField::Host, SmtpField::Port]
        );
    }

    #[test]
    fn metadata_link_local_and_loopback_addresses_are_blocked() {
        let blocked = |ip: &str| is_blocked_smtp_ip(ip.parse().unwrap());
        for ip in [
            "169.254.169.254",
            "169.254.0.1",
            "127.0.0.2",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "::ffff:169.254.169.254",
            "224.0.0.1",
        ] {
            assert!(blocked(ip), "{ip}");
        }
        for ip in ["10.0.0.5", "192.168.1.10", "93.184.216.34", "2001:db8::1"] {
            assert!(!blocked(ip), "{ip}");
        }
        assert_eq!(check(|i| i.host = "169.254.169.254"), vec![SmtpField::Host]);
        assert_eq!(check(|i| i.host = "127.0.0.2"), vec![SmtpField::Host]);
        assert!(check(|i| i.host = "10.0.0.5").is_empty());
    }

    #[test]
    fn an_empty_form_passes_while_the_channel_is_off() {
        assert!(
            check(|i| {
                i.enabled = false;
                i.host = "";
                i.from_address = "";
            })
            .is_empty()
        );
    }

    #[test]
    fn a_password_is_plain_and_not_empty() {
        assert!(is_valid_smtp_password("geheim 123"));
        assert!(!is_valid_smtp_password(""));
        assert!(!is_valid_smtp_password("a\nb"));
        assert!(!is_valid_smtp_password(&"a".repeat(201)));
    }

    #[test]
    fn addresses_need_a_local_part_and_a_host() {
        for good in ["jan@example.org", "jan.peeters+tijd@mail.example.org"] {
            assert!(is_valid_email(good), "{good}");
        }
        for bad in [
            "",
            "jan",
            "@example.org",
            "jan@",
            "jan@example",
            "jan @example.org",
            "jan@@example.org",
            "<jan@example.org>",
            "jan..peeters@example.org",
            ".jan@example.org",
            "jan@example.org\r\nBcc: x@example.org",
        ] {
            assert!(!is_valid_email(bad), "{bad:?}");
        }
        assert!(!is_valid_email(&format!("{}@example.org", "a".repeat(65))));
    }
}
