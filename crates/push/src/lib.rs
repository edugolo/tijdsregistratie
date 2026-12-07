//! Web Push (RFC 8030 with VAPID, RFC 8292, and aes128gcm payload encryption, RFC 8291): the
//! sender's key, the validation of a browser's subscription and the delivery of one notice.
//!
//! No database and no personal data of its own: callers pass subscriptions in and learn the
//! [`Outcome`]. Nothing here ever logs an endpoint (it is a capability URL) or key material.

mod transport;
mod validate;
mod vapid;

pub use transport::{Notice, Outcome, Target, Transport, WebPush, classify_status};
pub use validate::{SubscriptionError, is_public_ip, validate_subscription};
pub use vapid::{VapidError, VapidKey};
