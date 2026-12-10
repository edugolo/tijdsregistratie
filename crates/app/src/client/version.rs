//! Notices that a newer version was deployed while the app stays open (an installed PWA can run for
//! days): the client asks the server for its version when the app comes back to the foreground
//! and every minute while visible, and offers a reload when it differs from the version it was
//! built as.

use dioxus::prelude::*;
use i18n_embed_fl::fl;

use super::i18n::LANGUAGE_LOADER;
use super::staff::icons::{Icon, IconKind};

/// True when the server runs another version than this client. An empty answer is no answer.
pub fn is_outdated(running: &str, served: &str) -> bool {
    let served = served.trim();
    !served.is_empty() && served != running
}

/// Starts the watcher once; the signal turns true when a reload is due. Errors (offline) are
/// ignored: the next check tries again.
pub fn use_version_watch() -> Signal<bool> {
    let outdated = use_signal(|| false);
    use_hook(move || start(outdated));
    outdated
}

#[cfg(feature = "web")]
fn start(outdated: Signal<bool>) {
    use super::glue::platform;

    const INTERVAL_MS: i32 = 60_000;
    platform::on_visible(move || {
        spawn(check(outdated));
    });
    platform::on_focus(move || {
        spawn(check(outdated));
    });
    spawn(async move {
        while !*outdated.peek() {
            platform::sleep_ms(INTERVAL_MS).await;
            if platform::is_page_visible() {
                check(outdated).await;
            }
        }
    });
}

#[cfg(not(feature = "web"))]
fn start(_outdated: Signal<bool>) {}

#[cfg(feature = "web")]
async fn check(mut outdated: Signal<bool>) {
    use crate::api::{VERSION, app_version};

    if let Ok(served) = app_version().await
        && is_outdated(VERSION, &served)
    {
        outdated.set(true);
    }
}

/// The persistent message at the bottom of the screen; one at most. Reloading goes through the
/// browser's own question while something is unsaved (the staff layout arms `beforeunload`).
#[component]
pub fn VersionToast(outdated: ReadSignal<bool>) -> Element {
    if !outdated() {
        return rsx! {};
    }
    rsx! {
        div { class: "version-toast", role: "status",
            p { {fl!(LANGUAGE_LOADER, "version-new")} }
            button {
                r#type: "button",
                onclick: move |_| reload(),
                Icon { kind: IconKind::Refresh, size: 20 }
                {fl!(LANGUAGE_LOADER, "version-reload")}
            }
        }
    }
}

#[cfg(feature = "web")]
fn reload() {
    super::glue::platform::reload();
}

#[cfg(not(feature = "web"))]
fn reload() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_version_is_outdated() {
        assert!(is_outdated("0.3.3", "0.4.0"));
        assert!(is_outdated("0.4.0", "0.3.3"));
    }

    #[test]
    fn the_same_version_or_no_answer_is_not() {
        assert!(!is_outdated("0.4.0", "0.4.0"));
        assert!(!is_outdated("0.4.0", " 0.4.0\n"));
        assert!(!is_outdated("0.4.0", ""));
    }
}
