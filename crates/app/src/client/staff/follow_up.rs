//! "Opvolging" under Uren: who worked too many or too few hours over the last closed period
//! (week, two weeks or month, as the organisation or school sets it), with earlier periods one
//! step back at a time. The totals come from the server, the same as in the overview.

use chrono::NaiveDate;
use dioxus::prelude::*;
use domain::FollowUpPeriod;

use super::hours::{FilterChip, deviation_class};
use super::layout::use_staff_context;
use super::load::{Skeleton, use_loaded};
use crate::api::follow_up::{FollowUpRowDto, MAX_PERIODS_BACK, follow_up};
use crate::client::fmt::{day_label, format_deviation, format_duration, month_name};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// "Week van ma 30 nov tot zo 6 dec", "Twee weken van ..." or "Maand november".
fn period_title(period: FollowUpPeriod, from: NaiveDate, to: NaiveDate) -> String {
    match period {
        FollowUpPeriod::Week => fl!(
            LANGUAGE_LOADER,
            "follow-up-title-week",
            from = day_label(from),
            to = day_label(to)
        ),
        FollowUpPeriod::TwoWeeks => fl!(
            LANGUAGE_LOADER,
            "follow-up-title-two-weeks",
            from = day_label(from),
            to = day_label(to)
        ),
        FollowUpPeriod::Month => fl!(
            LANGUAGE_LOADER,
            "follow-up-title-month",
            month = month_name(from)
        ),
    }
}

/// The follow-up tab: period navigation, the school filter and the two lists.
#[component]
pub fn FollowUpTab(tabs: Element) -> Element {
    let ctx = use_staff_context();
    // One school is selected at once for a manager with a single school; otherwise all.
    let mut site = use_signal(|| match ctx.sites.as_slice() {
        [only] => Some(only.id),
        _ => None,
    });
    let mut back = use_signal(|| 0u32);
    let loaded = use_loaded(move || {
        let site = site();
        let back = back();
        async move { follow_up(site, back).await }
    });
    let data = loaded.get();

    rsx! {
        section { class: "st-page",
            div { class: "st-page-head",
                div {
                    h1 { {fl!(LANGUAGE_LOADER, "hours-title")} }
                }
            }
            {tabs}
            div { class: "st-toolbar",
                nav { class: "st-chips", aria_label: fl!(LANGUAGE_LOADER, "follow-up-nav"),
                    button {
                        class: "st-btn st-btn-ghost",
                        r#type: "button",
                        disabled: back() >= MAX_PERIODS_BACK,
                        onclick: move |_| back += 1,
                        {fl!(LANGUAGE_LOADER, "follow-up-previous")}
                    }
                    button {
                        class: "st-btn st-btn-ghost",
                        r#type: "button",
                        disabled: back() == 0,
                        onclick: move |_| back -= 1,
                        {fl!(LANGUAGE_LOADER, "follow-up-next")}
                    }
                }
                if ctx.sites.len() > 1 {
                    div { class: "st-chips", role: "group", aria_label: fl!(LANGUAGE_LOADER, "people-filter"),
                        FilterChip {
                            label: fl!(LANGUAGE_LOADER, "people-all-sites"),
                            active: site().is_none(),
                            on_click: move |_| {
                                site.set(None);
                                back.set(0);
                            },
                        }
                        for option in ctx.sites.iter() {
                            FilterChip {
                                key: "{option.id}",
                                label: option.name.clone(),
                                active: site() == Some(option.id),
                                on_click: {
                                    let id = option.id;
                                    move |_| {
                                        site.set(Some(id));
                                        back.set(0);
                                    }
                                },
                            }
                        }
                    }
                }
            }
            if let Some(data) = data {
                h2 { {period_title(data.period, data.from, data.to)} }
                if data.over.is_empty() && data.under.is_empty() {
                    p { class: "st-sub", {fl!(LANGUAGE_LOADER, "follow-up-empty")} }
                } else {
                    div { class: "st-hours-people",
                        FollowUpList {
                            id: "follow-up-over",
                            title: fl!(LANGUAGE_LOADER, "follow-up-over"),
                            hint: fl!(LANGUAGE_LOADER, "follow-up-over-hint"),
                            rows: data.over.clone(),
                        }
                        FollowUpList {
                            id: "follow-up-under",
                            title: fl!(LANGUAGE_LOADER, "follow-up-under"),
                            hint: fl!(LANGUAGE_LOADER, "follow-up-under-hint"),
                            rows: data.under.clone(),
                        }
                    }
                }
            } else if loaded.failed() {
                p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
            } else {
                Skeleton { rows: 4 }
            }
        }
    }
}

/// One list ("Te veel" or "Te weinig"); nothing is shown when nobody is in it.
#[component]
fn FollowUpList(
    id: &'static str,
    title: String,
    hint: String,
    rows: Vec<FollowUpRowDto>,
) -> Element {
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "st-card", aria_labelledby: "{id}-title",
            h2 { id: "{id}-title", "{title}" }
            p { class: "st-sub", "{hint}" }
            ul { class: "st-list",
                for row in rows {
                    li { key: "{row.person_id}", class: "st-row",
                        span { class: "st-row-name", "{row.name}" }
                        div { class: "st-row-chips",
                            span { class: "st-chip st-chip-neutral",
                                {fl!(LANGUAGE_LOADER, "hours-total-worked", time = format_duration(row.worked_minutes))}
                            }
                            span { class: "st-chip st-chip-neutral",
                                {fl!(LANGUAGE_LOADER, "hours-total-contract", time = format_duration(row.contract_minutes))}
                            }
                            span { class: deviation_class(row.deviation_minutes),
                                {fl!(LANGUAGE_LOADER, "hours-total-deviation", time = format_deviation(row.deviation_minutes))}
                            }
                        }
                    }
                }
            }
        }
    }
}
