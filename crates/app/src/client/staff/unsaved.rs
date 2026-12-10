//! Unsaved changes on the staff screens. A form says through [`use_unsaved`] that its input
//! differs from what was loaded; while any form does, leaving it (a nav tab, closing a panel,
//! switching person or day) first asks to discard ([`UnsavedGuard::run`] and [`GuardDialog`]) and
//! the browser asks before the page is left or reloaded.

use std::cell::RefCell;
use std::rc::Rc;

use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// True when `current` differs from `saved`, ignoring spaces around the text.
pub fn text_changed(current: &str, saved: &str) -> bool {
    current.trim() != saved.trim()
}

/// True when any of `current` differs from the text at the same place in `saved`.
pub fn texts_changed(current: &[String], saved: &[String]) -> bool {
    current.len() != saved.len()
        || current
            .iter()
            .zip(saved)
            .any(|(current, saved)| text_changed(current, saved))
}

/// The forms that have unsaved changes, by name.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Unsaved {
    sources: Vec<&'static str>,
}

impl Unsaved {
    pub fn set(&mut self, source: &'static str, dirty: bool) {
        let at = self.sources.iter().position(|s| *s == source);
        match (dirty, at) {
            (true, None) => self.sources.push(source),
            (false, Some(index)) => {
                self.sources.remove(index);
            }
            _ => {}
        }
    }

    pub fn is_dirty(&self) -> bool {
        !self.sources.is_empty()
    }
}

/// The unsaved forms and the action that waits for the decision to discard them.
#[derive(Debug)]
pub struct Guard<A> {
    unsaved: Unsaved,
    waiting: Option<A>,
}

impl<A> Default for Guard<A> {
    fn default() -> Self {
        Self {
            unsaved: Unsaved::default(),
            waiting: None,
        }
    }
}

impl<A> Guard<A> {
    /// A form is (no longer) dirty. When nothing is dirty any more, nothing is left to decide.
    pub fn set(&mut self, source: &'static str, dirty: bool) {
        self.unsaved.set(source, dirty);
        if !self.unsaved.is_dirty() {
            self.waiting = None;
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.unsaved.is_dirty()
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// Gives `action` back when it may run now. With unsaved changes it waits for
    /// [`Self::discard`] or [`Self::keep`] instead.
    pub fn request(&mut self, action: A) -> Option<A> {
        if self.unsaved.is_dirty() {
            self.waiting = Some(action);
            None
        } else {
            Some(action)
        }
    }

    /// The changes are thrown away: gives the waiting action back to run.
    pub fn discard(&mut self) -> Option<A> {
        self.unsaved = Unsaved::default();
        self.waiting.take()
    }

    /// Goes on editing: the waiting action is dropped.
    pub fn keep(&mut self) {
        self.waiting = None;
    }
}

/// A screen's own change, as its event handlers write it (they may mutate signals).
type Action = Rc<RefCell<dyn FnMut()>>;

fn call(action: &Action) {
    let mut action = action.borrow_mut();
    (*action)();
}

/// Handle of the staff layout's guard, for the screens below it.
#[derive(Clone, Copy)]
pub struct UnsavedGuard {
    state: Signal<Guard<Action>>,
    /// How many modals are open: they ask in their own footer, see [`Self::is_waiting`].
    modals: Signal<usize>,
}

impl UnsavedGuard {
    pub fn is_dirty(self) -> bool {
        self.state.read().is_dirty()
    }

    /// An action waits for the decision to discard.
    pub(super) fn is_waiting(self) -> bool {
        self.state.read().is_waiting()
    }

    /// A modal is open: the page behind it is inert, so it asks in its footer, not in
    /// [`GuardDialog`].
    pub(super) fn modal_is_open(self) -> bool {
        *self.modals.read() > 0
    }

    pub(super) fn set_modal_open(mut self, open: bool) {
        let mut modals = self.modals.write();
        *modals = if open {
            *modals + 1
        } else {
            modals.saturating_sub(1)
        };
    }

    fn set(mut self, source: &'static str, dirty: bool) {
        self.state.write().set(source, dirty);
    }

    /// Runs `action` now, or after the person agreed to discard the unsaved changes.
    pub fn run(mut self, action: impl FnMut() + 'static) {
        let action: Action = Rc::new(RefCell::new(action));
        let now = self.state.write().request(action);
        if let Some(action) = now {
            call(&action);
        }
    }

    pub(super) fn discard(mut self) {
        let action = self.state.write().discard();
        if let Some(action) = action {
            call(&action);
        }
    }

    pub(super) fn keep(mut self) {
        self.state.write().keep();
    }
}

#[cfg(feature = "web")]
fn sync_browser(dirty: bool) {
    crate::client::glue::platform::set_unsaved_changes(dirty);
}

#[cfg(not(feature = "web"))]
fn sync_browser(_dirty: bool) {}

#[cfg(feature = "web")]
fn init_browser() {
    crate::client::glue::platform::init_before_unload();
}

#[cfg(not(feature = "web"))]
fn init_browser() {}

/// Provides the guard to the screens below; for the staff layout. It also makes the browser ask
/// before the page is left while something is unsaved.
pub fn use_unsaved_guard_provider() -> UnsavedGuard {
    let state = use_signal(Guard::default);
    let modals = use_signal(|| 0);
    let guard = use_context_provider(|| UnsavedGuard { state, modals });
    use_hook(init_browser);
    use_effect(move || sync_browser(guard.is_dirty()));
    use_drop(|| sync_browser(false));
    guard
}

pub fn use_unsaved_guard() -> UnsavedGuard {
    use_context::<UnsavedGuard>()
}

/// Reports whether the form `source` has unsaved changes, now and whenever `dirty` changes. The
/// form is clean again once it goes away.
pub fn use_unsaved(source: &'static str, dirty: impl Fn() -> bool + 'static) {
    let guard = use_unsaved_guard();
    use_effect(move || guard.set(source, dirty()));
    use_drop(move || guard.set(source, false));
}

/// The question to discard unsaved changes, in the page's own place (a panel).
#[component]
fn DiscardNotice(on_discard: EventHandler<()>, on_keep: EventHandler<()>) -> Element {
    rsx! {
        div { class: "st-notice st-notice-warn", role: "alertdialog", aria_label: fl!(LANGUAGE_LOADER, "discard-title"),
            Icon { kind: IconKind::Alert, size: 20 }
            div { class: "st-form",
                p { {fl!(LANGUAGE_LOADER, "discard-body")} }
                div { class: "st-inline",
                    button {
                        class: "st-btn st-btn-danger",
                        r#type: "button",
                        onclick: move |_| on_discard.call(()),
                        {fl!(LANGUAGE_LOADER, "discard-confirm")}
                    }
                    button {
                        class: "st-btn st-btn-ghost",
                        r#type: "button",
                        onclick: move |_| on_keep.call(()),
                        {fl!(LANGUAGE_LOADER, "discard-keep")}
                    }
                }
            }
        }
    }
}

/// The question for an action that waits in the staff layout's guard, above everything else. An
/// open modal asks in its own footer instead.
#[component]
pub fn GuardDialog() -> Element {
    let guard = use_unsaved_guard();
    if !guard.is_waiting() || guard.modal_is_open() {
        return rsx! {};
    }
    rsx! {
        div { class: "st-discard",
            DiscardNotice {
                on_discard: move |_| guard.discard(),
                on_keep: move |_| guard.keep(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn text_differs_unless_only_spaces_do() {
        assert!(!text_changed("7:36", "7:36"));
        assert!(!text_changed(" 7:36 ", "7:36"));
        assert!(text_changed("7:37", "7:36"));
        assert!(text_changed("x", ""));
        assert!(!text_changed("  ", ""));
    }

    #[test]
    fn a_list_differs_when_one_entry_does() {
        let saved = texts(&["7:36", "", "3:48"]);
        assert!(!texts_changed(&texts(&["7:36", " ", "3:48"]), &saved));
        assert!(texts_changed(&texts(&["7:36", "x", "3:48"]), &saved));
        assert!(texts_changed(&texts(&["7:36"]), &saved));
    }

    #[test]
    fn it_is_dirty_while_any_form_is() {
        let mut unsaved = Unsaved::default();
        assert!(!unsaved.is_dirty());
        unsaved.set("week", true);
        unsaved.set("week", true);
        unsaved.set("payroll", true);
        unsaved.set("week", false);
        assert!(unsaved.is_dirty(), "the payroll form still is");
        unsaved.set("payroll", false);
        assert!(!unsaved.is_dirty());
        unsaved.set("payroll", false);
        assert!(!unsaved.is_dirty());
    }

    #[test]
    fn a_clean_screen_runs_the_action_at_once() {
        let mut guard = Guard::default();
        assert_eq!(guard.request(1), Some(1));
        assert!(!guard.is_waiting());
    }

    #[test]
    fn an_unsaved_screen_holds_the_action_until_the_decision() {
        let mut guard = Guard::default();
        guard.set("week", true);
        assert_eq!(guard.request(1), None);
        assert!(guard.is_waiting());
        // Keep editing: nothing runs, the changes stay.
        guard.keep();
        assert!(!guard.is_waiting());
        assert!(guard.is_dirty());
        // Discard: the action that was asked for runs, and nothing is dirty any more.
        assert_eq!(guard.request(2), None);
        assert_eq!(guard.discard(), Some(2));
        assert!(!guard.is_dirty());
        assert_eq!(guard.request(3), Some(3));
    }

    #[test]
    fn saving_while_the_question_is_open_drops_it() {
        let mut guard = Guard::default();
        guard.set("week", true);
        assert_eq!(guard.request(1), None);
        guard.set("week", false);
        assert!(!guard.is_waiting());
        assert_eq!(guard.discard(), None);
    }
}
