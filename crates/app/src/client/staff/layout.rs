//! Persistent shell of the manager, HR and admin pages: app bar with the four destinations and the
//! signed-in person. It is the layout route of the staff pages, so it stays mounted while the
//! content below it changes, and it loads the [`StaffContext`] for all of them and reloads it on
//! request.

use dioxus::prelude::*;

use super::flow::SIGN_IN;
use super::load::{Loaded, REFRESH_MS, Skeleton, use_loaded, use_loaded_quiet};
use super::unsaved::{GuardDialog, use_unsaved_guard_provider};
use crate::api::auth::logout;
use crate::api::staff::{StaffContext, staff_context, today_signal_count};
use crate::client::Route;
use crate::client::employee::{foreground, use_org_name, use_visible_interval};
use crate::client::i18n::LANGUAGE_LOADER;
use crate::client::impersonation::{ImpersonationBanner, ImpersonationCtx};
use i18n_embed_fl::fl;

const STAFF_CSS: Asset = asset!("/assets/staff.css");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StaffNav {
    Today,
    People,
    Hours,
    Settings,
}

impl StaffNav {
    fn label(self) -> String {
        match self {
            Self::Today => fl!(LANGUAGE_LOADER, "staff-nav-today"),
            Self::People => fl!(LANGUAGE_LOADER, "staff-nav-people"),
            Self::Hours => fl!(LANGUAGE_LOADER, "staff-nav-hours"),
            Self::Settings => fl!(LANGUAGE_LOADER, "staff-nav-settings"),
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::Today => "/beheer",
            Self::People => "/beheer/mensen",
            Self::Hours => "/beheer/uren",
            Self::Settings => "/beheer/instellingen",
        }
    }

    fn of(route: &Route) -> Option<Self> {
        match route {
            Route::StaffTodayPage {} => Some(Self::Today),
            Route::StaffPeoplePage { .. } => Some(Self::People),
            Route::StaffHoursPage { .. } => Some(Self::Hours),
            Route::StaffSettingsPage {} => Some(Self::Settings),
            _ => None,
        }
    }
}

/// Destinations for all staff. "Uren" shows the hours of the people in scope. "Instellingen" holds everything for admins, "Weergave" and
/// "Mijn toestellen" for HR and only "Mijn toestellen" for managers. Managers see their own
/// sites in the other two.
pub fn nav_items() -> Vec<StaffNav> {
    vec![
        StaffNav::Today,
        StaffNav::People,
        StaffNav::Hours,
        StaffNav::Settings,
    ]
}

#[component]
pub fn StaffLayout() -> Element {
    let context = use_loaded(staff_context);
    use_context_provider(|| StaffReload(context));
    let guard = use_unsaved_guard_provider();
    let ctx = context.get();
    let active = StaffNav::of(&use_route::<Route>());
    let items = nav_items();
    let org_name = use_org_name();
    let impersonation = use_context::<ImpersonationCtx>();
    let initial = org_name
        .chars()
        .next()
        .map(String::from)
        .unwrap_or_default();
    let first_name = ctx
        .as_ref()
        .map(|c| c.first_name.clone())
        .unwrap_or_default();
    let avatar = first_name
        .chars()
        .next()
        .map(String::from)
        .unwrap_or_default();
    // The badge on "Vandaag" counts the signals of the whole scope; reading the route makes it
    // refresh on every navigation. A failing call shows no badge and never leaves the page.
    let router = router();
    let count = use_loaded_quiet(move || {
        let _ = router.full_route_string();
        today_signal_count()
    });
    let signals = count.get().unwrap_or(0);
    // The badge follows the day: again every minute on screen and when the app comes back.
    use_visible_interval(REFRESH_MS, move || count.reload());
    use_effect(move || {
        if foreground() > 0 {
            count.reload();
        }
    });
    rsx! {
        document::Stylesheet { href: STAFF_CSS }
        div { class: "st-shell",
            ImpersonationBanner { on_stopped: move |_| context.reload() }
            header { class: "st-appbar",
                span { class: "st-brand",
                    span { class: "st-brand-mark", aria_hidden: "true", "{initial}" }
                    span { class: "st-brand-name", "{org_name}" }
                }
                nav { class: "st-nav", aria_label: fl!(LANGUAGE_LOADER, "staff-nav-label"),
                    for item in items {
                        a {
                            key: "{item.label()}",
                            href: item.path(),
                            // Leaving with unsaved changes asks first.
                            onclick: move |e: MouseEvent| {
                                // Ctrl, Cmd or Shift: the browser opens a new tab or window.
                                if !e.modifiers().is_empty() {
                                    return;
                                }
                                e.prevent_default();
                                guard.run(move || {
                                    navigator().push(item.path());
                                });
                            },
                            class: if Some(item) == active { "st-tab st-tab-active" } else { "st-tab" },
                            "aria-current": if Some(item) == active { "page" } else { "false" },
                            // A label on the link itself: hidden text inside it gets a stray
                            // space before its comma in the accessible name ("Vandaag , 1").
                            "aria-label": (item == StaffNav::Today && signals > 0).then(|| {
                                format!(
                                    "{}{}",
                                    item.label(),
                                    fl!(LANGUAGE_LOADER, "signal-badge", count = signals)
                                )
                            }),
                            {item.label()}
                            if item == StaffNav::Today && signals > 0 {
                                span { class: "st-tab-badge", aria_hidden: "true", "{signals}" }
                            }
                        }
                    }
                }
                div { class: "st-account",
                    span { class: "st-person", "{first_name}" }
                    span { class: "st-avatar", aria_hidden: "true", "{avatar}" }
                    button {
                        class: "st-btn st-btn-text",
                        r#type: "button",
                        onclick: move |_| {
                            spawn(async move {
                                let _ = logout().await;
                                // Signing out also ends looking along.
                                impersonation.set(None);
                                navigator().replace(SIGN_IN);
                            });
                        },
                        {fl!(LANGUAGE_LOADER, "staff-logout")}
                    }
                }
            }
            GuardDialog {}
            main { class: "st-main",
                match ctx {
                    Some(ctx) => rsx! {
                        ContextScope { ctx, Outlet::<Route> {} }
                    },
                    None if context.failed() => rsx! {
                        p { class: "st-sub st-page", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                    },
                    None => rsx! { Skeleton { rows: 6 } },
                }
            }
        }
    }
}

/// Handle for pages to ask the layout to fetch the [`StaffContext`] again, for example after
/// the list of sites changed.
#[derive(Clone, Copy)]
pub struct StaffReload(Loaded<StaffContext>);

impl StaffReload {
    pub fn request(self) {
        self.0.reload();
    }
}

/// The current staff context. Reading it subscribes the page, so pages that are already mounted
/// re-render when it is reloaded.
pub fn use_staff_context() -> StaffContext {
    let first = use_context::<StaffContext>();
    use_context::<StaffReload>().0.get().unwrap_or(first)
}

/// The handle to reload the staff context.
pub fn use_staff_reload() -> StaffReload {
    use_context::<StaffReload>()
}

/// Provides the first loaded staff context to the pages below; later reloads reach them through
/// [`use_staff_context`].
#[component]
fn ContextScope(ctx: StaffContext, children: Element) -> Element {
    super::timing::set_org_timezone(&ctx.timezone);
    use_context_provider(|| ctx);
    children
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_staff_see_today_people_hours_and_settings() {
        assert_eq!(
            nav_items(),
            vec![
                StaffNav::Today,
                StaffNav::People,
                StaffNav::Hours,
                StaffNav::Settings
            ]
        );
    }
}
