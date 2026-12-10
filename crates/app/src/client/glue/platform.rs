//! Platform detection and PWA install helpers.

use std::cell::{Cell, RefCell};

use dioxus::core::Runtime;
use js_sys::{Function, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Ios,
    Android,
    Other,
}

/// Classifies a user agent. `max_touch_points` detects iPadOS, which reports a Macintosh UA.
pub fn platform_from_user_agent(ua: &str, max_touch_points: u32) -> Platform {
    let ipados = ua.contains("Macintosh") && max_touch_points > 1;
    if ua.contains("iPhone") || ua.contains("iPad") || ua.contains("iPod") || ipados {
        Platform::Ios
    } else if ua.contains("Android") {
        Platform::Android
    } else {
        Platform::Other
    }
}

/// True for Safari on iOS/iPadOS: other iOS browsers have no "Zet op beginscherm" in the same place.
pub fn is_ios_safari_ua(ua: &str) -> bool {
    ua.contains("Safari")
        && !["CriOS", "FxiOS", "EdgiOS", "OPiOS"]
            .iter()
            .any(|other| ua.contains(other))
}

/// True when this is Safari on an iPhone or iPad.
pub fn is_ios_safari() -> bool {
    let Some(nav) = web_sys::window().map(|w| w.navigator()) else {
        return false;
    };
    let ua = nav.user_agent().unwrap_or_default();
    platform_from_user_agent(&ua, nav.max_touch_points().max(0) as u32) == Platform::Ios
        && is_ios_safari_ua(&ua)
}

/// Resolves after `ms` milliseconds.
pub async fn sleep_ms(ms: i32) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
    });
    let _ = JsFuture::from(promise).await;
}

pub fn platform() -> Platform {
    let Some(nav) = web_sys::window().map(|w| w.navigator()) else {
        return Platform::Other;
    };
    let ua = nav.user_agent().unwrap_or_default();
    platform_from_user_agent(&ua, nav.max_touch_points().max(0) as u32)
}

/// Returns `location.hash` and removes it from the address bar (`history.replaceState`), so the
/// fragment stays out of history and screenshots.
pub fn take_fragment() -> String {
    let Some(window) = web_sys::window() else {
        return String::new();
    };
    let location = window.location();
    let hash = location.hash().unwrap_or_default();
    if !hash.is_empty()
        && let Ok(history) = window.history()
    {
        let path = location.pathname().unwrap_or_default();
        let search = location.search().unwrap_or_default();
        let _ = history.replace_state_with_url(
            &wasm_bindgen::JsValue::NULL,
            "",
            Some(&format!("{path}{search}")),
        );
    }
    hash
}

/// True when running as an installed app (display-mode standalone, or iOS `navigator.standalone`).
pub fn is_standalone() -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    let media = window
        .match_media("(display-mode: standalone)")
        .ok()
        .flatten()
        .is_some_and(|m| m.matches());
    let ios = Reflect::get(&window.navigator(), &"standalone".into())
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    media || ios
}

/// Moves the keyboard and screen reader focus to the first element that matches `selector`.
/// Does nothing when there is none, or when it cannot be focused.
pub fn focus(selector: &str) {
    let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.query_selector(selector).ok().flatten())
    else {
        return;
    };
    let Ok(element) = element.dyn_into::<web_sys::HtmlElement>() else {
        return;
    };
    let _ = element.focus();
}

/// True when nothing has the focus: `document.activeElement` is the body or null, as after the
/// element that had it was removed. A screen that moves the focus on after its own DOM change
/// checks this, so it does not take the focus away from wherever the person put it meanwhile.
pub fn focus_is_lost() -> bool {
    let active = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.active_element())
        .map(|element| element.tag_name());
    focus_lost_on(active.as_deref())
}

/// [`focus_is_lost`] for the tag name of `document.activeElement`, `None` when there is none.
pub fn focus_lost_on(active_tag: Option<&str>) -> bool {
    active_tag.is_none_or(|tag| tag.eq_ignore_ascii_case("body"))
}

/// Best-effort haptic feedback; silently does nothing where unsupported (e.g. iOS).
pub fn vibrate(ms: u32) {
    if let Some(window) = web_sys::window() {
        let _ = window.navigator().vibrate_with_duration(ms);
    }
}

/// Whether the page is on screen, from what `document.visibilityState` says. Hidden, prerendered
/// and anything unknown count as "not on screen".
pub fn page_is_visible(visibility_state: Option<&str>) -> bool {
    visibility_state == Some("visible")
}

/// What `document.visibilityState` says; `None` when it cannot be read.
fn visibility_state(document: &web_sys::Document) -> Option<String> {
    Reflect::get(document.as_ref(), &"visibilityState".into())
        .ok()
        .and_then(|v| v.as_string())
}

/// Whether the page is on screen right now.
pub fn is_page_visible() -> bool {
    let document = web_sys::window().and_then(|w| w.document());
    page_is_visible(document.as_ref().and_then(visibility_state).as_deref())
}

/// Calls `on_visible` whenever the page becomes visible again (the app returns to the
/// foreground). Call it once, early, from inside the Dioxus runtime: the callback then runs
/// there too, through `Runtime::wrap_closure`. Listens for as long as the page lives.
pub fn on_visible(on_visible: impl Fn() + 'static) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let page = document.clone();
    let on_change = Runtime::wrap_closure(move |_: web_sys::Event| {
        if page_is_visible(visibility_state(&page).as_deref()) {
            on_visible();
        }
    });
    let handler = Closure::<dyn FnMut(web_sys::Event)>::new(on_change);
    let _ = document
        .add_event_listener_with_callback("visibilitychange", handler.as_ref().unchecked_ref());
    // Lives for the whole page.
    handler.forget();
}

/// Calls `on_focus` whenever the window gets the focus. Same rules as [`on_visible`].
pub fn on_focus(on_focus: impl Fn() + 'static) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let on_change = Runtime::wrap_closure(move |_: web_sys::Event| on_focus());
    let handler = Closure::<dyn FnMut(web_sys::Event)>::new(on_change);
    let _ = window.add_event_listener_with_callback("focus", handler.as_ref().unchecked_ref());
    // Lives for the whole page.
    handler.forget();
}

/// Reloads the page; the browser asks first while something is unsaved (`beforeunload`).
pub fn reload() {
    if let Some(window) = web_sys::window() {
        let _ = window.location().reload();
    }
}

thread_local! {
    /// The deferred `beforeinstallprompt` event, once captured.
    static INSTALL_EVENT: RefCell<Option<JsValue>> = const { RefCell::new(None) };
    static LISTENING: RefCell<bool> = const { RefCell::new(false) };
    /// Whether a screen has changes that are not saved yet.
    static UNSAVED_CHANGES: Cell<bool> = const { Cell::new(false) };
    static UNLOAD_GUARDED: Cell<bool> = const { Cell::new(false) };
    /// The `(display-mode: standalone)` query, kept alive for its change listener.
    static STANDALONE_QUERY: RefCell<Option<web_sys::MediaQueryList>> = const { RefCell::new(None) };
    /// The one listener of [`on_install_change`].
    static INSTALL_CHANGE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    #[error("no install prompt available")]
    Unavailable,
    #[error("install prompt failed: {0}")]
    Failed(String),
}

/// Runs `on_change` whenever the install state may have changed while the page is open: a prompt
/// was captured, the app was installed, or the display mode changed. One listener at a time; the
/// screen that registers it reads the state again on every call.
pub fn on_install_change(on_change: impl Fn() + 'static) {
    INSTALL_CHANGE.with(|listener| *listener.borrow_mut() = Some(Box::new(on_change)));
}

fn install_changed() {
    INSTALL_CHANGE.with(|listener| {
        if let Some(on_change) = &*listener.borrow() {
            on_change();
        }
    });
}

/// Starts capturing `beforeinstallprompt`. Call once, early at startup; repeated calls are no-ops.
pub fn init_install_prompt() {
    let Some(window) = web_sys::window() else {
        return;
    };
    if LISTENING.with(|l| std::mem::replace(&mut *l.borrow_mut(), true)) {
        return;
    }
    let on_event = Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
        event.prevent_default();
        INSTALL_EVENT.with(|e| *e.borrow_mut() = Some(event.into()));
        install_changed();
    });
    let _ = window
        .add_event_listener_with_callback("beforeinstallprompt", on_event.as_ref().unchecked_ref());
    // Lives for the whole page.
    on_event.forget();
    let on_installed = Closure::<dyn FnMut()>::new(|| {
        INSTALL_EVENT.with(|e| *e.borrow_mut() = None);
        install_changed();
    });
    let _ = window
        .add_event_listener_with_callback("appinstalled", on_installed.as_ref().unchecked_ref());
    on_installed.forget();
    // Installing can also switch the display mode without an `appinstalled` event.
    if let Ok(Some(query)) = window.match_media("(display-mode: standalone)") {
        let on_mode = Closure::<dyn FnMut()>::new(install_changed);
        query.set_onchange(Some(on_mode.as_ref().unchecked_ref()));
        on_mode.forget();
        STANDALONE_QUERY.with(|slot| *slot.borrow_mut() = Some(query));
    }
}

/// Says whether a screen has changes that are not saved yet; the browser asks before the page
/// is left or reloaded for as long as this is true (see [`init_before_unload`]).
pub fn set_unsaved_changes(on: bool) {
    UNSAVED_CHANGES.with(|flag| flag.set(on));
}

pub fn has_unsaved_changes() -> bool {
    UNSAVED_CHANGES.with(Cell::get)
}

/// Makes the browser ask before the page is left or reloaded while [`has_unsaved_changes`]. The
/// browser shows its own text. Call once, early; repeated calls are no-ops.
pub fn init_before_unload() {
    let Some(window) = web_sys::window() else {
        return;
    };
    if UNLOAD_GUARDED.with(|guarded| guarded.replace(true)) {
        return;
    }
    let on_unload = Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
        if has_unsaved_changes() {
            event.prevent_default();
            // Older browsers ask only when this is set.
            let _ = Reflect::set(&event, &"returnValue".into(), &"".into());
        }
    });
    let _ =
        window.add_event_listener_with_callback("beforeunload", on_unload.as_ref().unchecked_ref());
    // Lives for the whole page.
    on_unload.forget();
}

/// True when a captured install prompt is available (Android Chrome and similar).
pub fn can_prompt_install() -> bool {
    INSTALL_EVENT.with(|e| e.borrow().is_some())
}

/// Shows the native install dialog. Returns `Ok(true)` when the user accepted.
pub async fn prompt_install() -> Result<bool, InstallError> {
    // The event can be prompted only once.
    let event = INSTALL_EVENT
        .with(|e| e.borrow_mut().take())
        .ok_or(InstallError::Unavailable)?;
    let failed = |e: JsValue| InstallError::Failed(format!("{e:?}"));
    let prompt: Function = Reflect::get(&event, &"prompt".into())
        .map_err(failed)?
        .dyn_into()
        .map_err(|_| InstallError::Unavailable)?;
    prompt.call0(&event).map_err(failed)?;
    let choice = Reflect::get(&event, &"userChoice".into()).map_err(failed)?;
    let choice = JsFuture::from(js_sys::Promise::from(choice))
        .await
        .map_err(failed)?;
    let outcome = Reflect::get(&choice, &"outcome".into())
        .ok()
        .and_then(|v| v.as_string());
    Ok(outcome.as_deref() == Some("accepted"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_ios_safari() {
        let safari = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1";
        let chrome = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 CriOS/120.0 Mobile/15E148 Safari/604.1";
        assert!(is_ios_safari_ua(safari));
        assert!(!is_ios_safari_ua(chrome));
    }

    #[test]
    fn detects_platform() {
        let iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Safari/604.1";
        let android = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/120 Mobile Safari/537.36";
        let mac =
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 Safari/605.1.15";
        let linux = "Mozilla/5.0 (X11; Linux x86_64; rv:120.0) Gecko/20100101 Firefox/120.0";
        assert_eq!(platform_from_user_agent(iphone, 5), Platform::Ios);
        assert_eq!(platform_from_user_agent(android, 5), Platform::Android);
        assert_eq!(platform_from_user_agent(mac, 5), Platform::Ios, "iPadOS");
        assert_eq!(platform_from_user_agent(mac, 0), Platform::Other);
        assert_eq!(platform_from_user_agent(linux, 0), Platform::Other);
        assert_eq!(platform_from_user_agent("", 0), Platform::Other);
    }

    #[test]
    fn only_a_visible_page_is_on_screen() {
        assert!(page_is_visible(Some("visible")));
        assert!(!page_is_visible(Some("hidden")));
        assert!(!page_is_visible(Some("prerender")));
        assert!(!page_is_visible(None));
    }

    #[test]
    fn unsaved_changes_are_remembered_until_cleared() {
        assert!(!has_unsaved_changes());
        set_unsaved_changes(true);
        assert!(has_unsaved_changes());
        set_unsaved_changes(false);
        assert!(!has_unsaved_changes());
    }

    #[test]
    fn the_focus_is_lost_on_the_body_or_on_nothing() {
        assert!(focus_lost_on(None));
        assert!(focus_lost_on(Some("BODY")), "the tag name as HTML gives it");
        assert!(focus_lost_on(Some("body")));
        assert!(!focus_lost_on(Some("BUTTON")));
        assert!(!focus_lost_on(Some("H1")), "a heading that took it");
    }
}
