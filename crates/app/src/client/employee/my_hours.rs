//! `/mijn-uren`: the signed-in person's own hours, this week and the three before.

use chrono::{NaiveDate, Utc};
use dioxus::prelude::*;

use super::use_org_name;
use crate::api::auth::{Me, me};
use crate::api::my_hours::my_hours;
use crate::client::Route;
use crate::client::components::StaffLinkVisible;
use crate::client::screens::employee::my_hours_fmt::{
    Window, has_newer, has_older, newer, older, week_rows, week_totals,
};
use crate::client::screens::employee::{LoadFailed, Loading, MyHours};

/// Today on the clock of the device. The server decides which days exist; it refuses a period
/// that ends after its own today.
fn today() -> NaiveDate {
    Utc::now().with_timezone(&chrono::Local).date_naive()
}

/// `/mijn-uren`: needs a session; sends everyone without one to the login screen.
#[component]
pub fn MyHoursPage() -> Element {
    let org_name = use_org_name();
    let nav = use_navigator();
    let mut session = use_resource(|| async { me().await });

    use_effect(move || {
        if let Some(Ok(None)) = &*session.read() {
            nav.replace(Route::LoginPage {});
        }
    });

    match session.read().clone() {
        Some(Ok(Some(me))) => rsx! { OwnHours { me } },
        Some(Err(_)) => rsx! { LoadFailed { org_name, on_retry: move |_| session.restart() } },
        _ => rsx! { Loading { org_name } },
    }
}

#[component]
fn OwnHours(me: Me) -> Element {
    use_context_provider(|| StaffLinkVisible(me.is_staff));
    let org_name = use_org_name();
    let nav = use_navigator();
    // Fixed while the screen is open, so that the weeks do not shift after midnight.
    let window = use_hook(|| Window::new(today()));
    let mut back = use_signal(|| 0u8);
    let mut hours = use_resource(move || async move { my_hours(window.from, window.to).await });

    match hours.read().clone() {
        Some(Ok(data)) => {
            let shown = back();
            let monday = window.monday(shown);
            rsx! {
                MyHours {
                    org_name,
                    person_name: me.first_name,
                    week_title: window.title(shown),
                    rows: week_rows(&data, monday),
                    totals: week_totals(&data, monday),
                    has_older: has_older(shown),
                    has_newer: has_newer(shown),
                    on_older: move |_| back.set(older(shown)),
                    on_newer: move |_| back.set(newer(shown)),
                    on_back: move |_| {
                        nav.replace(Route::HomePage {});
                    },
                }
            }
        }
        Some(Err(_)) => rsx! { LoadFailed { org_name, on_retry: move |_| hours.restart() } },
        None => rsx! { Loading { org_name } },
    }
}
