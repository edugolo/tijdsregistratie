//! What a browser may hand us as its push subscription. The endpoint is a URL the server will
//! POST to, so it must not lead into the internal network (SSRF): https only, the default port,
//! no credentials, no local names and no IP address that is not public. The same address rule
//! also guards the connection itself (see `transport`), because a name can resolve to anything.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use web_push_native::p256::PublicKey;

/// Longest endpoint accepted; real ones are a few hundred characters.
pub const MAX_ENDPOINT_CHARS: usize = 2048;
/// An uncompressed P-256 point.
const P256DH_LEN: usize = 65;
/// The authentication secret of a subscription.
const AUTH_LEN: usize = 16;
/// Host name endings that mean "this network".
const LOCAL_SUFFIXES: [&str; 6] = [
    ".localhost",
    ".local",
    ".internal",
    ".lan",
    ".home.arpa",
    ".localdomain",
];

/// Which part of a subscription is not acceptable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SubscriptionError {
    #[error("endpoint")]
    Endpoint,
    #[error("p256dh")]
    P256dh,
    #[error("auth")]
    Auth,
}

/// Checks a subscription as the browser reports it: `endpoint` and the base64url keys `p256dh`
/// and `auth` (as in `PushSubscription.toJSON()`).
pub fn validate_subscription(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
) -> Result<(), SubscriptionError> {
    check_endpoint(endpoint)?;
    let point = decode(p256dh, P256DH_LEN).ok_or(SubscriptionError::P256dh)?;
    PublicKey::from_sec1_bytes(&point).map_err(|_| SubscriptionError::P256dh)?;
    decode(auth, AUTH_LEN).ok_or(SubscriptionError::Auth)?;
    Ok(())
}

/// base64url (padding tolerated) of exactly `len` bytes.
fn decode(text: &str, len: usize) -> Option<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(text.trim_end_matches('=')).ok()?;
    (bytes.len() == len).then_some(bytes)
}

fn check_endpoint(endpoint: &str) -> Result<(), SubscriptionError> {
    let bad = SubscriptionError::Endpoint;
    if endpoint.is_empty() || endpoint.len() > MAX_ENDPOINT_CHARS {
        return Err(bad);
    }
    let url = reqwest::Url::parse(endpoint).map_err(|_| bad)?;
    // `port()` is `None` for the default port of the scheme, so any other port is refused.
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(bad);
    }
    let host = url.host_str().ok_or(bad)?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<IpAddr>() {
        Ok(ip) if is_public_ip(ip) => Ok(()),
        Ok(_) => Err(bad),
        Err(_) if domain_allowed(bare) => Ok(()),
        Err(_) => Err(bad),
    }
}

/// A public-looking domain: at least two labels and not one of the local suffixes.
fn domain_allowed(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.contains('.')
        && !host.starts_with('.')
        && !LOCAL_SUFFIXES
            .iter()
            .any(|suffix| host.ends_with(suffix) || host == suffix[1..])
}

/// Whether an address belongs to the public internet: not loopback, private, link-local,
/// carrier-grade NAT, benchmarking, documentation, multicast, unspecified, reserved or unique
/// local, also when an IPv4 address is wrapped in IPv6.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => public_v4(v4),
            None => public_v6(v6),
        },
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        // 100.64.0.0/10 carrier-grade NAT
        || (a == 100 && (64..=127).contains(&b))
        // 192.0.0.0/24 IETF protocol assignments
        || (a == 192 && b == 0 && c == 0)
        // 198.18.0.0/15 benchmarking
        || (a == 198 && (18..=19).contains(&b))
        // 240.0.0.0/4 reserved
        || a >= 240)
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    !(ip.segments()[..6].iter().all(|s| *s == 0)
        // ::/96 holds ::, ::1 and the deprecated IPv4-compatible addresses
        || ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        // fc00::/7 unique local
        || (first & 0xfe00) == 0xfc00
        // fe80::/10 link-local and fec0::/10 site-local
        || (first & 0xffc0) == 0xfe80
        || (first & 0xffc0) == 0xfec0
        // 2001:db8::/32 documentation
        || (first == 0x2001 && ip.segments()[1] == 0x0db8)
        // 64:ff9b::/32 NAT64 (also the local-use 64:ff9b:1::/48) can reach IPv4 hosts
        || (first == 0x0064 && ip.segments()[1] == 0xff9b)
        // 2002::/16 6to4 and 2001::/32 Teredo embed IPv4 addresses
        || first == 0x2002
        || (first == 0x2001 && ip.segments()[1] == 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real P-256 point (the generator), base64url.
    const POINT: &str =
        "BGsX0fLhLEJH-Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

    fn check(endpoint: &str) -> Result<(), SubscriptionError> {
        validate_subscription(endpoint, POINT, AUTH)
    }

    #[test]
    fn a_normal_push_endpoint_is_accepted() {
        for ok in [
            "https://fcm.googleapis.com/fcm/send/abc:def-123",
            "https://updates.push.services.mozilla.com/wpush/v2/gAAAA",
            "https://web.push.apple.com/QGxyz",
            "https://8.8.8.8/push",
        ] {
            assert_eq!(check(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn only_https_on_the_default_port_without_credentials() {
        for bad in [
            "http://fcm.googleapis.com/fcm/send/abc",
            "ftp://push.example.org/x",
            "https://push.example.org:8443/x",
            "https://user@push.example.org/x",
            "https://user:pw@push.example.org/x",
            "not a url",
            "",
            "//push.example.org/x",
        ] {
            assert_eq!(check(bad), Err(SubscriptionError::Endpoint), "{bad}");
        }
        let long = format!(
            "https://push.example.org/{}",
            "a".repeat(MAX_ENDPOINT_CHARS)
        );
        assert_eq!(check(&long), Err(SubscriptionError::Endpoint));
    }

    #[test]
    fn loopback_private_and_local_hosts_are_refused() {
        for bad in [
            "https://127.0.0.1/x",
            "https://127.1/x",
            "https://0x7f.0.0.1/x",
            "https://2130706433/x",
            "https://10.1.2.3/x",
            "https://172.16.0.1/x",
            "https://192.168.1.1/x",
            "https://169.254.169.254/latest",
            "https://100.64.0.1/x",
            "https://0.0.0.0/x",
            "https://[::1]/x",
            "https://[::]/x",
            "https://[fe80::1]/x",
            "https://[fd00::1]/x",
            "https://[::ffff:127.0.0.1]/x",
            "https://[::ffff:10.0.0.1]/x",
            "https://[64:ff9b:1::1]/x",
            "https://[2002:7f00:1::1]/x",
            "https://[2001:0:4136:e378:8000:63bf:3fff:fdd2]/x",
            "https://localhost/x",
            "https://app.localhost/x",
            "https://printer.local/x",
            "https://db.internal/x",
            "https://intranet/x",
        ] {
            assert_eq!(check(bad), Err(SubscriptionError::Endpoint), "{bad}");
        }
    }

    #[test]
    fn keys_must_have_the_right_length_and_form() {
        let ok = "https://push.example.org/x";
        assert_eq!(
            validate_subscription(ok, "", AUTH),
            Err(SubscriptionError::P256dh)
        );
        assert_eq!(
            validate_subscription(ok, "AAAA", AUTH),
            Err(SubscriptionError::P256dh)
        );
        assert_eq!(
            validate_subscription(ok, "***", AUTH),
            Err(SubscriptionError::P256dh)
        );
        // The right length but not a point on the curve.
        let off_curve = URL_SAFE_NO_PAD.encode([4u8; 65]);
        assert_eq!(
            validate_subscription(ok, &off_curve, AUTH),
            Err(SubscriptionError::P256dh)
        );
        assert_eq!(
            validate_subscription(ok, POINT, ""),
            Err(SubscriptionError::Auth)
        );
        assert_eq!(
            validate_subscription(ok, POINT, "AAAA"),
            Err(SubscriptionError::Auth)
        );
        let long_auth = URL_SAFE_NO_PAD.encode([1u8; 17]);
        assert_eq!(
            validate_subscription(ok, POINT, &long_auth),
            Err(SubscriptionError::Auth)
        );
    }

    #[test]
    fn public_and_non_public_addresses() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(is_public_ip(ip("8.8.8.8")));
        assert!(is_public_ip(ip("2606:4700:4700::1111")));
        for private in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.0.1",
            "172.31.255.255",
            "169.254.1.1",
            "100.100.100.100",
            "198.19.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fc00::1",
            "ff02::1",
            "::ffff:192.168.0.1",
            "2001:db8::1",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1",
            "2002:7f00:1::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        ] {
            assert!(!is_public_ip(ip(private)), "{private}");
        }
    }
}
