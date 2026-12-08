//! Impersonation in the client: while an admin looks along as someone else (view-only) every
//! screen shows a banner that cannot be dismissed, and the clock button is disabled. The server
//! is the guard: it refuses every state-changing call meanwhile. This only tells the person.

use dioxus::prelude::*;
use dioxus::router::Navigator;
use uuid::Uuid;

use crate::api::impersonation::{ImpersonationDto, end_impersonation, impersonation_status};
use crate::client::Route;
use crate::client::i18n::LANGUAGE_LOADER;
use crate::client::staff::timing::{sleep_ms, time_label};
use i18n_embed_fl::fl;

/// How often the banner asks the server whether looking along is still on; the server ends it
/// after 30 minutes.
const POLL_MS: i32 = 30_000;

/// The impersonation of this browser session, shared by all screens (provided by the app root).
#[derive(Clone, Copy)]
pub struct ImpersonationCtx {
    status: Signal<Option<ImpersonationDto>>,
}

impl ImpersonationCtx {
    pub fn current(self) -> Option<ImpersonationDto> {
        self.status.read().clone()
    }

    /// An admin looks along right now.
    pub fn active(self) -> bool {
        self.status.read().is_some()
    }

    pub fn set(mut self, status: Option<ImpersonationDto>) {
        self.status.set(status);
    }

    /// Asks the server. A failed call changes nothing.
    pub async fn refresh(self) {
        if let Ok(status) = impersonation_status().await {
            self.set(status);
        }
    }
}

/// Whether an admin looks along right now (false where there is no context). Reading it
/// subscribes the component.
pub fn use_view_only() -> bool {
    try_use_context::<ImpersonationCtx>().is_some_and(|ctx| ctx.active())
}

/// Provides the [`ImpersonationCtx`] and loads it once. Call from the app root.
pub fn provide_impersonation() {
    let ctx = use_context_provider(|| ImpersonationCtx {
        status: Signal::new(None),
    });
    use_effect(move || {
        spawn(async move { ctx.refresh().await });
    });
}

/// Back to "Mensen" with the panel of `person` open: where the admin started.
fn to_people(nav: Navigator, person: Option<Uuid>) {
    nav.replace(Route::StaffPeoplePage {
        open: person.map(|id| id.to_string()).unwrap_or_default(),
        view: None,
        to: None,
    });
}

/// "{admin} kijkt mee als {name} · loopt af om {time}" with a button to stop. Renders nothing
/// while nobody looks along. `on_stopped` runs after the admin stopped, before the navigation.
#[component]
pub fn ImpersonationBanner(#[props(default)] on_stopped: EventHandler<()>) -> Element {
    let ctx = use_context::<ImpersonationCtx>();
    let nav = use_navigator();
    let mut busy = use_signal(|| false);
    // Looking along also ends by itself: notice that, and go back to where the admin started.
    use_future(move || async move {
        loop {
            sleep_ms(POLL_MS).await;
            let Some(before) = ctx.current() else {
                continue;
            };
            ctx.refresh().await;
            if !ctx.active() {
                on_stopped.call(());
                to_people(nav, Some(before.target_id));
            }
        }
    });
    let Some(status) = ctx.current() else {
        return rsx! {};
    };
    let stop = move |_| {
        busy.set(true);
        spawn(async move {
            if let Ok(target) = end_impersonation().await {
                ctx.set(None);
                on_stopped.call(());
                to_people(nav, target);
            }
            busy.set(false);
        });
    };
    rsx! {
        div { class: "impersonation-banner", role: "status",
            p {
                {fl!(
                    LANGUAGE_LOADER,
                    "impersonation-banner",
                    admin = status.admin_first_name.as_str(),
                    name = status.target_name.as_str(),
                    time = time_label(status.expires_at.timestamp_millis())
                )}
            }
            button { r#type: "button", disabled: busy(), onclick: stop, {fl!(LANGUAGE_LOADER, "impersonation-stop")} }
        }
    }
}
