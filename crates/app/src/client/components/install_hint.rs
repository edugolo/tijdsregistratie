//! Install hint for people who skipped the install button at enrollment: a compact, dismissible
//! card on the Home and Stopped screens. "Niet nu" is remembered per device in `localStorage`
//! under [`STORAGE_KEY`] (unix seconds), like the appearance choice.

use dioxus::prelude::*;

use super::{Icon, SecondaryButton};
use crate::client::employee::InstallHint;
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

const STORAGE_KEY: &str = "install-hint-dismissed-at";

#[cfg(feature = "web")]
fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

/// When "Niet nu" was last chosen on this device. A value that cannot be read or parsed counts
/// as "never", so the hint is shown rather than lost.
pub fn dismissed_at() -> Option<i64> {
    #[cfg(feature = "web")]
    {
        let raw = storage().and_then(|s| s.get_item(STORAGE_KEY).ok().flatten());
        parse_dismissed_at(raw.as_deref())
    }
    // Server rendering has no device storage: nothing was dismissed.
    #[cfg(not(feature = "web"))]
    parse_dismissed_at(None)
}

/// A stored whole number of seconds; anything else is "never".
fn parse_dismissed_at(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|raw| raw.trim().parse().ok())
}

/// Remembers "Niet nu" on this device. Best effort: without storage the hint returns next time.
pub fn store_dismissed(at: i64) {
    #[cfg(feature = "web")]
    if let Some(storage) = storage() {
        let _ = storage.set_item(STORAGE_KEY, &at.to_string());
    }
    #[cfg(not(feature = "web"))]
    let _ = (STORAGE_KEY, at);
}

/// Tonal card: icon and title, one line why, one outlined button and "Niet nu" as a text button.
/// The button is not primary: START stays the only primary action on the screen. The label of
/// the button depends on the hint; the screens decide what it does.
#[component]
pub fn InstallHintCard(
    hint: InstallHint,
    on_install: EventHandler<()>,
    on_install_later: EventHandler<()>,
) -> Element {
    let label = match hint {
        InstallHint::Prompt => fl!(LANGUAGE_LOADER, "install-hint-install"),
        InstallHint::IosSteps => fl!(LANGUAGE_LOADER, "install-hint-ios"),
    };
    rsx! {
        div { class: "install-hint",
            h2 { class: "install-hint-title",
                Icon { name: "smartphone", size: 20 }
                {fl!(LANGUAGE_LOADER, "install-hint-title")}
            }
            p { {fl!(LANGUAGE_LOADER, "install-hint-body")} }
            SecondaryButton { label, onclick: move |_| on_install.call(()) }
            button {
                class: "btn-text",
                r#type: "button",
                onclick: move |_| on_install_later.call(()),
                {fl!(LANGUAGE_LOADER, "install-hint-later")}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_seconds_are_parsed_and_anything_else_is_never() {
        assert_eq!(parse_dismissed_at(Some("1764547200")), Some(1_764_547_200));
        assert_eq!(parse_dismissed_at(Some(" 7 ")), Some(7));
        assert_eq!(parse_dismissed_at(Some("soon")), None);
        assert_eq!(parse_dismissed_at(Some("")), None);
        assert_eq!(parse_dismissed_at(None), None);
    }
}
