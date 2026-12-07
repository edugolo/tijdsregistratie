//! Delivery of one notice to one subscription.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http::header::{HeaderName, HeaderValue};
use serde::Serialize;
use web_push_native::{WebPushBuilder, p256::PublicKey};

use crate::validate::is_public_ip;
use crate::vapid::VapidKey;

/// How long a push service keeps a notice for a device that is offline. A forgotten stop is only
/// useful for a few hours.
pub const TTL: Duration = Duration::from_secs(4 * 60 * 60);
/// A push service that does not answer within this time counts as failed.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// What the service worker shows: sent as the (encrypted) JSON payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notice {
    pub title: String,
    pub body: String,
    /// Where a tap on the notification goes, a path in the app.
    pub url: String,
    /// Same tag replaces the notification instead of stacking.
    pub tag: String,
}

impl Notice {
    pub fn to_bytes(&self) -> Vec<u8> {
        // Serialising four strings cannot fail.
        serde_json::to_vec(self).unwrap_or_default()
    }
}

/// One subscription as the browser reported it.
#[derive(Clone)]
pub struct Target {
    pub endpoint: String,
    /// base64url, as in `PushSubscription.toJSON()`.
    pub p256dh: String,
    pub auth: String,
}

/// How the push service answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Accepted for delivery (any 2xx).
    Delivered,
    /// The subscription no longer exists (404, 410) or is unusable: delete it.
    Gone,
    /// Anything else: a timeout, a refusal, a server error. Try again with the next notice.
    Failed,
}

/// The HTTP status of a push service's answer as an [`Outcome`].
pub fn classify_status(status: u16) -> Outcome {
    match status {
        200..=299 => Outcome::Delivered,
        404 | 410 => Outcome::Gone,
        _ => Outcome::Failed,
    }
}

/// Sends an encrypted payload to a subscription. A trait so tests record instead of connecting.
pub trait Transport: Send + Sync {
    fn deliver(
        &self,
        target: &Target,
        payload: &[u8],
    ) -> impl std::future::Future<Output = Outcome> + Send;
}

/// The real transport: VAPID-signed, aes128gcm-encrypted POSTs over https.
pub struct WebPush {
    vapid: VapidKey,
    /// `mailto:` or https contact of the operator, the VAPID subject.
    subject: String,
    client: reqwest::Client,
}

impl WebPush {
    pub fn new(vapid: VapidKey, subject: String) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .https_only(true)
            // A redirect could lead the server to an internal address.
            .redirect(reqwest::redirect::Policy::none())
            // A name may resolve to an internal address: only public ones are connected to.
            .dns_resolver(Arc::new(PublicOnly))
            .build()?;
        Ok(Self {
            vapid,
            subject,
            client,
        })
    }

    /// The encrypted, signed request, or `None` when the subscription's own data is unusable.
    fn request(&self, target: &Target, payload: &[u8]) -> Option<reqwest::Request> {
        let uri: http::Uri = target.endpoint.parse().ok()?;
        let point = URL_SAFE_NO_PAD
            .decode(target.p256dh.trim_end_matches('='))
            .ok()?;
        let public = PublicKey::from_sec1_bytes(&point).ok()?;
        let auth: [u8; 16] = URL_SAFE_NO_PAD
            .decode(target.auth.trim_end_matches('='))
            .ok()?
            .try_into()
            .ok()?;
        let mut request = WebPushBuilder::new(uri, public, auth)
            .with_valid_duration(TTL)
            .with_vapid(self.vapid.pair(), &self.subject)
            .build(payload)
            .ok()?;
        request.headers_mut().insert(
            HeaderName::from_static("urgency"),
            HeaderValue::from_static("normal"),
        );
        reqwest::Request::try_from(request).ok()
    }
}

impl Transport for WebPush {
    async fn deliver(&self, target: &Target, payload: &[u8]) -> Outcome {
        let Some(request) = self.request(target, payload) else {
            return Outcome::Gone;
        };
        match self.client.execute(request).await {
            Ok(response) => classify_status(response.status().as_u16()),
            Err(e) => {
                // The error text would carry the endpoint: log the kind only.
                tracing::warn!(
                    timeout = e.is_timeout(),
                    connect = e.is_connect(),
                    "push delivery failed"
                );
                Outcome::Failed
            }
        }
    }
}

/// Resolves names like the system does, but hands out public addresses only.
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(resolve_public(name.as_str().to_string()))
    }
}

type ResolveError = Box<dyn std::error::Error + Send + Sync>;

async fn resolve_public(host: String) -> Result<reqwest::dns::Addrs, ResolveError> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
        .await?
        .filter(|a| is_public_ip(a.ip()))
        .collect();
    if addrs.is_empty() {
        return Err("no public address".into());
    }
    Ok(Box::new(addrs.into_iter()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_are_classified() {
        for ok in [200, 201, 202, 204] {
            assert_eq!(classify_status(ok), Outcome::Delivered, "{ok}");
        }
        for gone in [404, 410] {
            assert_eq!(classify_status(gone), Outcome::Gone, "{gone}");
        }
        for failed in [301, 400, 401, 403, 413, 429, 500, 503] {
            assert_eq!(classify_status(failed), Outcome::Failed, "{failed}");
        }
    }

    #[test]
    fn the_payload_is_the_four_fields_as_json() {
        let notice = Notice {
            title: "Titel".into(),
            body: "Tekst".into(),
            url: "/".into(),
            tag: "forgot-stop".into(),
        };
        assert_eq!(
            String::from_utf8(notice.to_bytes()).unwrap(),
            r#"{"title":"Titel","body":"Tekst","url":"/","tag":"forgot-stop"}"#
        );
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_loopback_is_not_connected_to() {
        // `localhost` resolves to loopback only.
        assert!(resolve_public("localhost".to_string()).await.is_err());
    }
}
