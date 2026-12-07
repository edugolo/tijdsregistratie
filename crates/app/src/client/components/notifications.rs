//! "Meldingen" card (E4): switch Web Push notices on or off for this browser. Looks like the
//! install hint card; the button is secondary, so START stays the only primary action.

use dioxus::prelude::*;

use super::{Icon, SecondaryButton};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// What the card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationsView {
    /// Not on: offer to switch them on.
    Off,
    /// Switching on: the permission prompt or the subscription is under way.
    Busy,
    /// Switching on did not work.
    Failed,
    On,
    /// The browser blocks notifications; only its settings can change that.
    Blocked,
    /// iPhone and iPad only show notifications for the installed app.
    InstallFirst,
}

/// Whose card it is, which decides the text: an employee hears about a forgotten stop, a manager
/// about early and late stops and closed follow-up periods, HR only about the periods.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationsAudience {
    #[default]
    Employee,
    Manager,
    Hr,
    /// Both roles: the same notices, for all schools.
    ManagerAndHr,
}

#[component]
pub fn NotificationsCard(
    view: NotificationsView,
    on_enable: EventHandler<()>,
    on_disable: EventHandler<()>,
    #[props(default)] audience: NotificationsAudience,
) -> Element {
    let offer = matches!(
        view,
        NotificationsView::Off | NotificationsView::Busy | NotificationsView::Failed
    );
    let body = match audience {
        NotificationsAudience::Employee => fl!(LANGUAGE_LOADER, "notifications-body"),
        NotificationsAudience::Manager => fl!(LANGUAGE_LOADER, "notifications-body-staff"),
        NotificationsAudience::Hr => fl!(LANGUAGE_LOADER, "notifications-body-hr"),
        NotificationsAudience::ManagerAndHr => fl!(LANGUAGE_LOADER, "notifications-body-staff-hr"),
    };
    rsx! {
        div {
            class: if audience == NotificationsAudience::Employee { "install-hint notifications-card" } else { "install-hint notifications-card st-notifications" },
            id: "notifications",
            h2 { class: "install-hint-title",
                Icon { name: "bell", size: 20 }
                {fl!(LANGUAGE_LOADER, "notifications-title")}
            }
            if offer {
                p { {body} }
                if view == NotificationsView::Failed {
                    p { role: "alert", {fl!(LANGUAGE_LOADER, "notifications-failed")} }
                }
                SecondaryButton {
                    label: fl!(LANGUAGE_LOADER, "notifications-enable"),
                    disabled: view == NotificationsView::Busy,
                    onclick: move |_| on_enable.call(()),
                }
            }
            if view == NotificationsView::On {
                p { role: "status", {fl!(LANGUAGE_LOADER, "notifications-on")} }
                button {
                    class: "btn-text",
                    r#type: "button",
                    onclick: move |_| on_disable.call(()),
                    {fl!(LANGUAGE_LOADER, "notifications-disable")}
                }
            }
            if view == NotificationsView::Blocked {
                p { {fl!(LANGUAGE_LOADER, "notifications-blocked")} }
            }
            if view == NotificationsView::InstallFirst {
                p { {fl!(LANGUAGE_LOADER, "notifications-install-first")} }
            }
        }
    }
}
