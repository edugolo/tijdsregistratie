//! Browser capabilities behind one interface. The server build (SSR) has no browser: it gets
//! inert stand-ins, which are never reached because effects and event handlers only run in the
//! browser.

#[cfg(feature = "web")]
use dioxus::prelude::*;

use crate::api::clock::FixDto;

/// Why a passkey ceremony did not complete.
// Only the browser build can cancel a ceremony; the server build never reaches it.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasskeyError {
    /// The person cancelled or the prompt timed out.
    Cancelled,
    /// This device cannot do passkeys.
    Unsupported,
    Failed,
}

/// This browser's push subscription, to hand to the server.
// Only the browser build creates one; the server build never reaches it.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushKeys {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

/// Why notifications could not be switched on.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushFailure {
    /// The browser blocks notifications.
    Denied,
    /// The permission prompt was closed without an answer.
    Dismissed,
    Failed,
}

#[cfg(feature = "web")]
mod imp {
    use webauthn_rs_proto::{
        CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
        RequestChallengeResponse,
    };

    use super::{FixDto, PasskeyError, PushFailure, PushKeys};
    use crate::client::glue::{geolocation, platform, push, webauthn};

    pub fn init_install_prompt() {
        platform::init_install_prompt();
    }

    pub fn is_standalone() -> bool {
        platform::is_standalone()
    }

    /// The URL fragment (with `#`), which is then removed from the address bar and history so
    /// the enrollment code does not linger there.
    pub fn take_fragment() -> String {
        platform::take_fragment()
    }

    pub fn is_ios_safari() -> bool {
        platform::is_ios_safari()
    }

    /// An iPhone or iPad, in Safari or as the app on the home screen.
    pub fn is_ios() -> bool {
        platform::platform() == platform::Platform::Ios
    }

    /// Moves the focus to the first element that matches the CSS `selector`.
    pub fn focus(selector: &str) {
        platform::focus(selector);
    }

    /// Whether nothing has the focus, as after the element that had it was removed.
    pub fn focus_is_lost() -> bool {
        platform::focus_is_lost()
    }

    pub fn can_prompt_install() -> bool {
        platform::can_prompt_install()
    }

    /// Shows the native install dialog; the outcome does not change the flow.
    pub async fn prompt_install() {
        let _ = platform::prompt_install().await;
    }

    pub fn on_install_change(on_change: impl Fn() + 'static) {
        platform::on_install_change(on_change);
    }

    pub fn vibrate(ms: u32) {
        platform::vibrate(ms);
    }

    pub async fn sleep_ms(ms: u32) {
        platform::sleep_ms(i32::try_from(ms).unwrap_or(i32::MAX)).await;
    }

    /// One reading; `None` when denied, unavailable or timed out.
    pub async fn current_fix(timeout_ms: u32) -> Option<FixDto> {
        let fix = geolocation::current_position(timeout_ms).await.ok()?;
        Some(FixDto {
            lat: fix.lat,
            lng: fix.lng,
            accuracy_m: fix.accuracy_m,
        })
    }

    /// The best reading within `timeout_ms`, ending early at `good_enough_m` accuracy; `None`
    /// when there was none at all.
    pub async fn best_fix(timeout_ms: u32, good_enough_m: f64) -> Option<FixDto> {
        let fix = geolocation::best_position(timeout_ms, good_enough_m)
            .await
            .ok()?;
        Some(FixDto {
            lat: fix.lat,
            lng: fix.lng,
            accuracy_m: fix.accuracy_m,
        })
    }

    pub async fn location_granted() -> bool {
        geolocation::permission_granted().await
    }

    pub fn push_supported() -> bool {
        push::supported()
    }

    /// `granted`, `denied` or `default`; `None` without the Notification API.
    pub fn push_permission() -> Option<String> {
        push::permission()
    }

    /// This browser's subscription, if it has one.
    pub async fn push_current() -> Option<PushKeys> {
        push::current().await.map(keys_of)
    }

    /// Asks for the permission when needed and subscribes with the server's public key.
    pub async fn push_enable(public_key: &str) -> Result<PushKeys, PushFailure> {
        match push::subscribe(public_key).await {
            Ok(subscription) => Ok(keys_of(subscription)),
            Err(push::PushError::Denied) => Err(PushFailure::Denied),
            Err(push::PushError::Dismissed) => Err(PushFailure::Dismissed),
            Err(push::PushError::Failed) => Err(PushFailure::Failed),
        }
    }

    /// Ends this browser's subscription; the endpoint the server should forget.
    pub async fn push_disable() -> Option<String> {
        push::unsubscribe().await
    }

    fn keys_of(subscription: push::Subscription) -> PushKeys {
        PushKeys {
            endpoint: subscription.endpoint,
            p256dh: subscription.p256dh,
            auth: subscription.auth,
        }
    }

    pub fn init_foreground_listener() {
        platform::on_visible(|| {
            let mut count = super::FOREGROUND.signal();
            count += 1;
        });
    }

    pub fn foreground() -> u32 {
        super::FOREGROUND()
    }

    /// Whether the page is on screen right now.
    pub fn page_visible() -> bool {
        platform::is_page_visible()
    }

    fn map_error(error: webauthn::WebauthnClientError) -> PasskeyError {
        match error {
            webauthn::WebauthnClientError::NotAllowed => PasskeyError::Cancelled,
            webauthn::WebauthnClientError::NotSupported => PasskeyError::Unsupported,
            _ => PasskeyError::Failed,
        }
    }

    pub async fn create_passkey(
        options: CreationChallengeResponse,
    ) -> Result<RegisterPublicKeyCredential, PasskeyError> {
        webauthn::create_passkey(options).await.map_err(map_error)
    }

    pub async fn get_passkey(
        options: RequestChallengeResponse,
    ) -> Result<PublicKeyCredential, PasskeyError> {
        webauthn::get_passkey(options).await.map_err(map_error)
    }
}

#[cfg(not(feature = "web"))]
mod imp {
    use webauthn_rs_proto::{
        CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
        RequestChallengeResponse,
    };

    use super::{FixDto, PasskeyError, PushFailure, PushKeys};

    pub fn init_install_prompt() {}

    pub fn is_standalone() -> bool {
        false
    }

    pub fn take_fragment() -> String {
        String::new()
    }

    pub fn is_ios_safari() -> bool {
        false
    }

    pub fn is_ios() -> bool {
        false
    }

    pub fn focus(_selector: &str) {}

    pub fn focus_is_lost() -> bool {
        false
    }

    pub fn can_prompt_install() -> bool {
        false
    }

    pub async fn prompt_install() {}

    pub fn on_install_change(_on_change: impl Fn() + 'static) {}

    pub fn vibrate(_ms: u32) {}

    pub async fn sleep_ms(_ms: u32) {
        std::future::pending::<()>().await;
    }

    pub async fn current_fix(_timeout_ms: u32) -> Option<FixDto> {
        None
    }

    pub async fn best_fix(_timeout_ms: u32, _good_enough_m: f64) -> Option<FixDto> {
        None
    }

    pub async fn location_granted() -> bool {
        false
    }

    pub fn push_supported() -> bool {
        false
    }

    pub fn push_permission() -> Option<String> {
        None
    }

    pub async fn push_current() -> Option<PushKeys> {
        None
    }

    pub async fn push_enable(_public_key: &str) -> Result<PushKeys, PushFailure> {
        Err(PushFailure::Failed)
    }

    pub async fn push_disable() -> Option<String> {
        None
    }

    pub fn init_foreground_listener() {}

    pub fn foreground() -> u32 {
        0
    }

    pub fn page_visible() -> bool {
        false
    }

    pub async fn create_passkey(
        _options: CreationChallengeResponse,
    ) -> Result<RegisterPublicKeyCredential, PasskeyError> {
        Err(PasskeyError::Unsupported)
    }

    pub async fn get_passkey(
        _options: RequestChallengeResponse,
    ) -> Result<PublicKeyCredential, PasskeyError> {
        Err(PasskeyError::Unsupported)
    }
}

/// How often the app came back to the foreground since it started. Effects that read it run
/// again every time, so they can reload what may have changed meanwhile.
#[cfg(feature = "web")]
static FOREGROUND: GlobalSignal<u32> = Signal::global(|| 0);

pub use imp::*;
