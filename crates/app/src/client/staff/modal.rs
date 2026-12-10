//! The modal of the staff screens: a native `<dialog>` opened with `showModal`, so the page behind
//! it is inert, the focus stays inside, and the opener gets the focus back when it closes. The
//! header holds the title, the subtitle and a close button, the body scrolls, and the footer
//! keeps the actions in view. Escape, a click on the backdrop and the close button all ask
//! through the unsaved-changes guard ([`super::unsaved`]); the question to discard replaces the
//! footer, so there is never a second dialog. Below 600px the modal is a full-screen sheet.
//!
//! `closedby` is not used: it is not reliable everywhere, so Escape and the backdrop are handled
//! here.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use dioxus::prelude::*;

use super::icons::{Icon, IconKind};
use super::unsaved::use_unsaved_guard;
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

#[cfg(feature = "web")]
use crate::client::glue::modal::{Opener, close, show};

/// Without the browser there is nothing to open, close or give the focus back to.
#[cfg(not(feature = "web"))]
struct Opener;

#[cfg(not(feature = "web"))]
fn show(_dialog_id: &str, _title_id: &str) -> Opener {
    Opener
}

#[cfg(not(feature = "web"))]
fn close(_dialog_id: &str, _opener: &Opener) {}

/// How wide the modal is on a screen that has room: a short form, a form, a form with a code area.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ModalSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl ModalSize {
    fn class(self) -> &'static str {
        match self {
            Self::Small => "st-modal-sm",
            Self::Medium => "st-modal-md",
            Self::Large => "st-modal-lg",
        }
    }
}

static NEXT_MODAL: AtomicUsize = AtomicUsize::new(0);

/// A modal with `title` (and `subtitle`), `children` as its scrolling body, and `footer` for the
/// primary action, next to the text button "Annuleren" that closes it. A modal whose parts save by
/// themselves (a person, a day) sets `cancel: false` and has no footer, the close button of the
/// header is enough; the footer still appears for the question to discard.
/// `on_close` runs when the person closes it and, if there are unsaved changes, agreed to discard
/// them; a form that saved closes it by dropping it from the page. A submit button in the footer
/// belongs to a form in the body with `form: "<form id>"`. Put `autofocus` on the first field;
/// without one the title gets the focus. A modal without `on_close` (it holds something
/// that is shown only once) has no close button and no way out but its own footer action.
#[component]
pub fn Modal(
    title: String,
    #[props(default)] subtitle: Option<String>,
    #[props(default)] size: ModalSize,
    #[props(default = true)] cancel: bool,
    on_close: Option<EventHandler<()>>,
    footer: Option<Element>,
    children: Element,
) -> Element {
    let guard = use_unsaved_guard();
    let (dialog_id, title_id) = use_hook(|| {
        let n = NEXT_MODAL.fetch_add(1, Ordering::Relaxed);
        (format!("modal-{n}"), format!("modal-{n}-title"))
    });
    let opener = use_hook(|| Rc::new(RefCell::new(None::<Opener>)));
    {
        let (dialog_id, title_id, opener) = (dialog_id.clone(), title_id.clone(), opener.clone());
        use_effect(move || {
            *opener.borrow_mut() = Some(show(&dialog_id, &title_id));
            guard.set_modal_open(true);
        });
    }
    {
        let (dialog_id, opener) = (dialog_id.clone(), opener.clone());
        use_drop(move || {
            guard.set_modal_open(false);
            if let Some(opener) = opener.borrow().as_ref() {
                close(&dialog_id, opener);
            }
        });
    }

    let dismissable = on_close.is_some();
    let request_close = move || {
        if let Some(on_close) = on_close {
            guard.run(move || on_close.call(()));
        }
    };
    let show_footer = guard.is_waiting() || (dismissable && cancel) || footer.is_some();
    rsx! {
        dialog {
            id: "{dialog_id}",
            class: "st-modal",
            aria_labelledby: "{title_id}",
            // Escape: the browser would close the dialog, past the question to discard.
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    e.prevent_default();
                    request_close();
                }
            },
            oncancel: move |e| {
                e.prevent_default();
                request_close();
            },
            // The dialog fills the screen and the panel sits on it: a press on the dialog itself
            // is a press on the backdrop. A press (not a click) so that selecting text in a field
            // and letting go outside the panel does not close it.
            onmousedown: move |_| request_close(),
            div {
                class: "st-modal-panel {size.class()}",
                onmousedown: move |e| e.stop_propagation(),
                header { class: "st-modal-head",
                    div {
                        h2 { id: "{title_id}", tabindex: "-1", "{title}" }
                        if let Some(subtitle) = subtitle {
                            p { class: "st-sub", "{subtitle}" }
                        }
                    }
                    if dismissable {
                        button {
                            class: "st-icon-btn",
                            r#type: "button",
                            aria_label: fl!(LANGUAGE_LOADER, "panel-close"),
                            onclick: move |_| request_close(),
                            Icon { kind: IconKind::Close, size: 20 }
                        }
                    }
                }
                div { class: "st-modal-body", {children} }
                if show_footer {
                    footer { class: "st-modal-foot",
                        if guard.is_waiting() {
                            p { class: "st-foot-msg", role: "alert",
                                Icon { kind: IconKind::Alert, size: 20 }
                                {fl!(LANGUAGE_LOADER, "modal-discard-question")}
                            }
                            button {
                                class: "st-btn st-btn-text",
                                r#type: "button",
                                onmounted: move |e| async move {
                                    let _ = e.set_focus(true).await;
                                },
                                onclick: move |_| guard.keep(),
                                {fl!(LANGUAGE_LOADER, "discard-keep")}
                            }
                            button {
                                class: "st-btn st-btn-danger",
                                r#type: "button",
                                onclick: move |_| guard.discard(),
                                {fl!(LANGUAGE_LOADER, "modal-discard")}
                            }
                        } else {
                            if dismissable && cancel {
                                button {
                                    class: "st-btn st-btn-text",
                                    r#type: "button",
                                    onclick: move |_| request_close(),
                                    {fl!(LANGUAGE_LOADER, "modal-cancel")}
                                }
                            }
                            {footer}
                        }
                    }
                }
            }
        }
    }
}
