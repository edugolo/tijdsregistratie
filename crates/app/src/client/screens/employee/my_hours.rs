//! E9: Mijn uren, the person's own hours of one week.

use dioxus::prelude::*;

use super::my_hours_fmt::{DayRow, Mark};
use crate::client::components::{Icon, PrimaryButton, Screen, StatusChip, Tone};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// The week title: the focus goes here after a week change, so that it is announced.
pub const WEEK_TITLE_ID: &str = "my-hours-week";

/// E9: one week of the person's own hours, the weeks around it and a way back.
#[component]
pub fn MyHours(
    org_name: String,
    person_name: String,
    week_title: String,
    rows: Vec<DayRow>,
    totals: Option<String>,
    has_earlier: bool,
    has_later: bool,
    on_earlier: EventHandler<()>,
    on_later: EventHandler<()>,
    on_back: EventHandler<()>,
) -> Element {
    let earlier_label = fl!(LANGUAGE_LOADER, "my-hours-earlier");
    let later_label = fl!(LANGUAGE_LOADER, "my-hours-later");
    rsx! {
        Screen { org_name, person_name: Some(person_name),
            h1 { {fl!(LANGUAGE_LOADER, "my-hours-title")} }
            h2 { id: WEEK_TITLE_ID, class: "week-title", tabindex: "-1", {week_title} }
            // aria-disabled instead of disabled: the buttons stay reachable with the keyboard.
            nav { class: "week-nav", aria_label: fl!(LANGUAGE_LOADER, "my-hours-weeks-label"),
                button {
                    class: "btn btn-secondary",
                    r#type: "button",
                    aria_disabled: "{!has_earlier}",
                    onclick: move |_| on_earlier.call(()),
                    Icon { name: "chevron-left", size: 18 }
                    {earlier_label}
                }
                button {
                    class: "btn btn-secondary",
                    r#type: "button",
                    aria_disabled: "{!has_later}",
                    onclick: move |_| on_later.call(()),
                    {later_label}
                    Icon { name: "chevron-right", size: 18 }
                }
            }
            if rows.is_empty() {
                p { class: "text-sub", {fl!(LANGUAGE_LOADER, "my-hours-empty")} }
            } else {
                ul { class: "hours-list",
                    for row in rows {
                        li { key: "{row.prefix}",
                            span { "{row.prefix} " }
                            span { class: "nowrap", {row.worked} }
                            if !row.marks.is_empty() {
                                span { class: "hours-marks",
                                    for mark in row.marks {
                                        MarkChip { mark }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(totals) = totals {
                p { class: "week-total", {totals} }
            }
            div { class: "spacer" }
            div { class: "actions",
                PrimaryButton { label: fl!(LANGUAGE_LOADER, "my-hours-back"), onclick: move |_| on_back.call(()) }
            }
        }
    }
}

/// The quiet way in to "Mijn uren": a text link below everything else on the day screens, so
/// it never competes with START and STOP.
#[component]
pub fn MyHoursLink() -> Element {
    rsx! {
        Link { class: "quiet-link", to: "/mijn-uren", {fl!(LANGUAGE_LOADER, "my-hours-link")} }
    }
}

/// A mark with an icon and a word; never colour alone.
#[component]
fn MarkChip(mark: Mark) -> Element {
    let (tone, icon, label) = match mark {
        Mark::Corrected => (
            Tone::Neutral,
            "pencil",
            fl!(LANGUAGE_LOADER, "my-hours-mark-corrected"),
        ),
        Mark::NoStart => (
            Tone::Warn,
            "alert-triangle",
            fl!(LANGUAGE_LOADER, "my-hours-mark-no-start"),
        ),
        Mark::MissingStop => (
            Tone::Warn,
            "alert-triangle",
            fl!(LANGUAGE_LOADER, "my-hours-mark-missing-stop"),
        ),
        Mark::Running => (
            Tone::Neutral,
            "clock",
            fl!(LANGUAGE_LOADER, "my-hours-mark-running"),
        ),
        Mark::OutOfZone => (
            Tone::Warn,
            "map-pin",
            fl!(LANGUAGE_LOADER, "my-hours-mark-out-of-zone"),
        ),
        Mark::DayOff => (
            Tone::Neutral,
            "check",
            fl!(LANGUAGE_LOADER, "my-hours-mark-day-off"),
        ),
    };
    rsx! {
        StatusChip { tone, icon, label }
    }
}
