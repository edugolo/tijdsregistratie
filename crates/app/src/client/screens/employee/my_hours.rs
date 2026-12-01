//! E9: Mijn uren, the person's own hours of one week.

use dioxus::prelude::*;

use super::my_hours_fmt::{DayRow, Mark};
use crate::client::components::{PrimaryButton, Screen, StatusChip, Tone};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// E9: one week of the person's own hours, the weeks around it and a way back.
#[component]
pub fn MyHours(
    org_name: String,
    person_name: String,
    week_title: String,
    rows: Vec<DayRow>,
    totals: String,
    has_older: bool,
    has_newer: bool,
    on_older: EventHandler<()>,
    on_newer: EventHandler<()>,
    on_back: EventHandler<()>,
) -> Element {
    let older_label = fl!(LANGUAGE_LOADER, "my-hours-last-week");
    let newer_label = fl!(LANGUAGE_LOADER, "my-hours-next-week");
    rsx! {
        Screen { org_name, person_name: Some(person_name),
            h1 { {fl!(LANGUAGE_LOADER, "my-hours-title")} }
            h2 { class: "week-title", {week_title} }
            nav { class: "week-nav", aria_label: fl!(LANGUAGE_LOADER, "my-hours-weeks-label"),
                button {
                    class: "btn btn-secondary",
                    r#type: "button",
                    disabled: !has_older,
                    onclick: move |_| on_older.call(()),
                    {older_label}
                }
                button {
                    class: "btn btn-secondary",
                    r#type: "button",
                    disabled: !has_newer,
                    onclick: move |_| on_newer.call(()),
                    {newer_label}
                }
            }
            if rows.is_empty() {
                p { class: "text-sub", {fl!(LANGUAGE_LOADER, "my-hours-empty")} }
            } else {
                ul { class: "hours-list",
                    for row in rows {
                        li { key: "{row.text}",
                            span { {row.text} }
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
            p { class: "week-total", {totals} }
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
        Mark::MissingStop => (
            Tone::Warn,
            "alert-triangle",
            fl!(LANGUAGE_LOADER, "my-hours-mark-missing-stop"),
        ),
        Mark::OutOfZone => (
            Tone::Warn,
            "map-pin",
            fl!(LANGUAGE_LOADER, "my-hours-mark-out-of-zone"),
        ),
    };
    rsx! {
        StatusChip { tone, icon, label }
    }
}
