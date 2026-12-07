use dioxus::prelude::*;

use super::Icon;
use crate::client::i18n::LANGUAGE_LOADER;
use crate::client::impersonation::ImpersonationCtx;
use i18n_embed_fl::fl;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Start,
    Stop,
}

/// The big round START/STOP button. While `busy` it is disabled and shows a spinner. While an
/// admin looks along as the person it is disabled too, with the reason below it: time events are
/// legal records, nobody clocks for someone else.
#[component]
pub fn MainActionButton(
    kind: ActionKind,
    #[props(default)] busy: bool,
    onclick: EventHandler<()>,
) -> Element {
    let (class, label, aria) = match kind {
        ActionKind::Start => (
            "main-action start",
            fl!(LANGUAGE_LOADER, "action-start"),
            fl!(LANGUAGE_LOADER, "action-start-label"),
        ),
        ActionKind::Stop => (
            "main-action stop",
            fl!(LANGUAGE_LOADER, "action-stop"),
            fl!(LANGUAGE_LOADER, "action-stop-label"),
        ),
    };
    let view_only = try_use_context::<ImpersonationCtx>().is_some_and(|ctx| ctx.active());
    let aria = if busy {
        fl!(LANGUAGE_LOADER, "action-busy-label")
    } else {
        aria
    };
    rsx! {
        button {
            class,
            r#type: "button",
            disabled: busy || view_only,
            "aria-busy": "{busy}",
            "aria-label": aria,
            onclick: move |_| onclick.call(()),
            if busy {
                Icon { name: "loader", size: 48 }
            } else {
                {label}
            }
        }
        if view_only {
            p { class: "view-only-note", role: "status",
                {fl!(LANGUAGE_LOADER, "impersonation-clock-disabled")}
            }
        }
    }
}

#[component]
pub fn PrimaryButton(
    label: String,
    #[props(default)] disabled: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: "btn btn-primary",
            r#type: "button",
            disabled,
            onclick: move |_| onclick.call(()),
            {label}
        }
    }
}

#[component]
pub fn SecondaryButton(
    label: String,
    #[props(default)] disabled: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            class: "btn btn-secondary",
            r#type: "button",
            disabled,
            onclick: move |_| onclick.call(()),
            {label}
        }
    }
}
