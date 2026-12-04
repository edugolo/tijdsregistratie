//! `/mijn-uren`: the signed-in person's own hours, this week and the three before.

use chrono::{NaiveDate, Utc};
use dioxus::prelude::*;

use super::{env, use_org_name};
use crate::api::auth::{Me, me};
use crate::api::my_hours::my_hours;
use crate::client::Route;
use crate::client::components::StaffLinkVisible;
use crate::client::screens::employee::my_hours_fmt::{
    has_newer, has_older, newer, older, request, shown_window, week_rows, week_totals,
};
use crate::client::screens::employee::{LoadFailed, Loading, MyHours, WEEK_TITLE_ID};

/// Today on the clock of the device. It only decides which weeks are asked for.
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
    // Whole weeks around the date of the device; the server cuts them at its own today.
    let asked = use_hook(|| request(today()));
    let mut back = use_signal(|| 0u8);
    let mut moved = use_signal(|| 0u32);
    let mut hours = use_resource(move || async move { my_hours(asked.from, asked.to).await });
    // After a week change the focus goes to the week title, so that it is announced.
    use_effect(move || {
        if moved() > 0 {
            env::focus(&format!("#{WEEK_TITLE_ID}"));
        }
    });

    match hours.read().clone() {
        Some(Ok(data)) => {
            // Shown by the today of the organisation: the device can be a day off.
            let window = shown_window(&data, &asked);
            let shown = back();
            let monday = window.monday(shown);
            rsx! {
                MyHours {
                    org_name,
                    person_name: me.first_name,
                    week_title: window.title(shown),
                    rows: week_rows(&data, monday, data.today),
                    totals: week_totals(&data, monday),
                    has_earlier: has_older(shown),
                    has_later: has_newer(shown),
                    // The buttons are not disabled, so they keep the focus; the guard refuses a
                    // week outside the window.
                    on_earlier: move |_| {
                        if has_older(back()) {
                            back.with_mut(|back| *back = older(*back));
                            moved += 1;
                        }
                    },
                    on_later: move |_| {
                        if has_newer(back()) {
                            back.with_mut(|back| *back = newer(*back));
                            moved += 1;
                        }
                    },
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
