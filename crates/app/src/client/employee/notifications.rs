//! The "Meldingen" card on the start screen: loads whether the server offers Web Push and what
//! this browser already has, and switches the notices on and off. Shown only where it can work.
//! Under it the person's e-mail address for the notices when the e-mail channel is on.

use dioxus::prelude::*;

use super::email_address::EmailAddress;
use super::env::{self, PushFailure};
use crate::api::push::{push_config, push_status, subscribe_push, unsubscribe_push};
use crate::client::components::{NotificationsAudience, NotificationsCard, NotificationsView};
use crate::client::impersonation::use_view_only;

/// What the card starts as, or `None` for no card: the server must offer Web Push; a browser
/// without the Push API gets no card, except an iPhone or iPad that is not the installed app
/// (there the API only exists after installing), which is told to install first.
pub fn initial_view(
    available: bool,
    supported: bool,
    ios_outside_the_app: bool,
    permission: Option<&str>,
    subscribed: bool,
) -> Option<NotificationsView> {
    if !available {
        return None;
    }
    if !supported {
        return ios_outside_the_app.then_some(NotificationsView::InstallFirst);
    }
    Some(match (permission, subscribed) {
        (Some("denied"), _) => NotificationsView::Blocked,
        (Some("granted"), true) => NotificationsView::On,
        _ => NotificationsView::Off,
    })
}

/// The card, or nothing while loading and where notifications cannot be offered. `audience` gives
/// it the text of that audience; it is the same subscription for every role.
#[component]
pub fn Notifications(#[props(default)] audience: NotificationsAudience) -> Element {
    let config = use_resource(|| async { push_config().await.ok() });
    let mut view = use_signal(|| None::<NotificationsView>);

    use_effect(move || {
        let Some(Some(config)) = config.read().clone() else {
            return;
        };
        spawn(async move {
            // On only when this browser and the server both know the subscription.
            let subscribed =
                env::push_current().await.is_some() && push_status().await.unwrap_or(false);
            view.set(initial_view(
                config.available,
                env::push_supported(),
                env::is_ios_safari() && !env::is_standalone(),
                env::push_permission().as_deref(),
                subscribed,
            ));
        });
    });

    let enable = move |_: ()| {
        if view() == Some(NotificationsView::Busy) {
            return;
        }
        view.set(Some(NotificationsView::Busy));
        let key = config.read().clone().flatten().and_then(|c| c.public_key);
        spawn(async move {
            let next = match key {
                Some(key) => switch_on(&key).await,
                None => NotificationsView::Failed,
            };
            view.set(Some(next));
        });
    };
    let disable = move |_: ()| {
        spawn(async move {
            if let Some(endpoint) = env::push_disable().await {
                let _ = unsubscribe_push(endpoint).await;
            }
            view.set(Some(NotificationsView::Off));
        });
    };

    // Subscribing would bind the admin's browser to the person they look along as.
    if use_view_only() {
        return rsx! {};
    }
    rsx! {
        if let Some(view) = view() {
            NotificationsCard { view, on_enable: enable, on_disable: disable, audience }
        }
        EmailAddress { audience }
    }
}

/// Permission, browser subscription and the server's copy of it; the view that follows.
async fn switch_on(public_key: &str) -> NotificationsView {
    match env::push_enable(public_key).await {
        Ok(keys) => match subscribe_push(keys.endpoint, keys.p256dh, keys.auth).await {
            Ok(()) => NotificationsView::On,
            Err(_) => NotificationsView::Failed,
        },
        Err(PushFailure::Denied) => NotificationsView::Blocked,
        Err(PushFailure::Dismissed) => NotificationsView::Off,
        Err(PushFailure::Failed) => NotificationsView::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_card_without_server_support_or_browser_support() {
        assert_eq!(
            initial_view(false, true, false, Some("default"), false),
            None
        );
        assert_eq!(initial_view(false, false, true, None, false), None);
        assert_eq!(initial_view(true, false, false, None, false), None);
    }

    #[test]
    fn an_iphone_outside_the_app_is_told_to_install_first() {
        assert_eq!(
            initial_view(true, false, true, None, false),
            Some(NotificationsView::InstallFirst)
        );
    }

    #[test]
    fn the_start_view_follows_permission_and_subscription() {
        let view = |permission, subscribed| initial_view(true, true, false, permission, subscribed);
        assert_eq!(view(Some("default"), false), Some(NotificationsView::Off));
        assert_eq!(view(None, false), Some(NotificationsView::Off));
        assert_eq!(view(Some("granted"), false), Some(NotificationsView::Off));
        assert_eq!(view(Some("granted"), true), Some(NotificationsView::On));
        assert_eq!(
            view(Some("denied"), false),
            Some(NotificationsView::Blocked)
        );
        assert_eq!(view(Some("denied"), true), Some(NotificationsView::Blocked));
    }
}
