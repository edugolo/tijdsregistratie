//! "Vandaag": counters, who needs attention first, then who is working.

use dioxus::prelude::*;
use uuid::Uuid;

use super::free_text::{FreeText, note_label};
use super::hours_fmt::stop_chip;
use super::icons::{Icon, IconKind};
use super::layout::use_staff_context;
use super::load::{REFRESH_MS, Skeleton, use_loaded};
use super::map::started_at;
use super::site_chip::SiteWithChip;
use super::timing::today_label;
use crate::api::staff::{
    TodayOverviewDto, TodayRowDto, TodayStatusDto, today_overview, today_overview_group,
};
use crate::client::employee::{foreground, use_visible_interval};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// People shown under "Aan het werk" before "+ n anderen".
const WORKING_PREVIEW: usize = 3;

/// Chip modifier class, icon and label for a status. Never colour only.
fn status_chip(status: &TodayStatusDto) -> (&'static str, IconKind, String) {
    match status {
        TodayStatusDto::NotStarted => (
            "st-chip-neutral",
            IconKind::Circle,
            fl!(LANGUAGE_LOADER, "chip-not-started"),
        ),
        TodayStatusDto::DayOff => (
            "st-chip-neutral",
            IconKind::Circle,
            fl!(LANGUAGE_LOADER, "chip-day-off"),
        ),
        TodayStatusDto::Started(time) => (
            "st-chip-ok",
            IconKind::Play,
            fl!(LANGUAGE_LOADER, "chip-started-at", time = time.as_str()),
        ),
        TodayStatusDto::Stopped(time) => (
            "st-chip-neutral",
            IconKind::Stop,
            fl!(LANGUAGE_LOADER, "chip-stopped-at", time = time.as_str()),
        ),
        TodayStatusDto::OutOfZone(time) => (
            "st-chip-warn",
            IconKind::Alert,
            fl!(LANGUAGE_LOADER, "chip-out-of-zone-at", time = time.as_str()),
        ),
        TodayStatusDto::MissingStop { since } => (
            "st-chip-error",
            IconKind::Alert,
            fl!(LANGUAGE_LOADER, "chip-missing-stop", since = since.as_str()),
        ),
        TodayStatusDto::MissingStart { since } => (
            "st-chip-error",
            IconKind::Alert,
            fl!(
                LANGUAGE_LOADER,
                "signal-missing-start",
                time = since.as_str()
            ),
        ),
    }
}

/// What the school filter is set to: everything in scope, one school or a group of schools.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum SiteFilter {
    #[default]
    All,
    Site(Uuid),
    Group(Uuid),
}

impl SiteFilter {
    const SITE: &'static str = "site:";
    const GROUP: &'static str = "group:";

    /// The `value` of the option in the select.
    fn value(self) -> String {
        match self {
            Self::All => String::new(),
            Self::Site(id) => format!("{}{id}", Self::SITE),
            Self::Group(id) => format!("{}{id}", Self::GROUP),
        }
    }

    /// The filter of a select value; anything unknown means everything.
    fn parse(value: &str) -> Self {
        let id = |prefix: &str| {
            value
                .strip_prefix(prefix)
                .and_then(|v| Uuid::parse_str(v).ok())
        };
        match (id(Self::SITE), id(Self::GROUP)) {
            (Some(id), _) => Self::Site(id),
            (None, Some(id)) => Self::Group(id),
            (None, None) => Self::All,
        }
    }
}

/// `/beheer`: today's overview for one school or all schools in scope.
#[component]
pub fn StaffTodayPage() -> Element {
    let ctx = use_staff_context();
    let mut selected = use_signal(SiteFilter::default);
    let overview = use_loaded(move || {
        let filter = selected();
        async move {
            match filter {
                SiteFilter::All => today_overview(None).await,
                SiteFilter::Site(id) => today_overview(Some(id)).await,
                SiteFilter::Group(id) => today_overview_group(id).await,
            }
        }
    });
    // Shown data stays until the new data arrives: a reload never empties it.
    use_visible_interval(REFRESH_MS, move || overview.reload());
    use_effect(move || {
        if foreground() > 0 {
            overview.reload();
        }
    });
    let mut date = use_signal(String::new);
    use_effect(move || date.set(today_label()));
    rsx! {
        section { class: "st-page",
            div { class: "st-page-head",
                div {
                    h1 { {fl!(LANGUAGE_LOADER, "today-title")} }
                    p { class: "st-sub", "{date}" }
                }
                if ctx.sites.len() > 1 {
                    label { class: "st-field st-field-compact",
                        span { class: "st-visually-hidden", {fl!(LANGUAGE_LOADER, "today-site")} }
                        select {
                            class: "st-input",
                            onchange: move |e| selected.set(SiteFilter::parse(&e.value())),
                            option { value: "", selected: selected() == SiteFilter::All, {fl!(LANGUAGE_LOADER, "today-all-sites")} }
                            for site in ctx.sites.iter() {
                                option {
                                    key: "{site.id}",
                                    value: SiteFilter::Site(site.id).value(),
                                    selected: selected() == SiteFilter::Site(site.id),
                                    "{site.name}"
                                }
                            }
                            if !ctx.groups.is_empty() {
                                optgroup { label: fl!(LANGUAGE_LOADER, "group-filter-label"),
                                    for group in ctx.groups.iter() {
                                        option {
                                            key: "{group.id}",
                                            value: SiteFilter::Group(group.id).value(),
                                            selected: selected() == SiteFilter::Group(group.id),
                                            "{group.name}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            match overview.get() {
                Some(data) => rsx! { TodayBody { data } },
                None if overview.failed() => rsx! {
                    p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                },
                None => rsx! { Skeleton { rows: 6 } },
            }
        }
    }
}

#[component]
fn TodayBody(data: TodayOverviewDto) -> Element {
    let mut expanded = use_signal(|| false);
    let hidden = if expanded() {
        0
    } else {
        data.working_rows.len().saturating_sub(WORKING_PREVIEW)
    };
    let shown = data.working_rows.len() - hidden;
    rsx! {
        div { class: "st-stats",
            Stat { value: data.working, label: fl!(LANGUAGE_LOADER, "today-working"), tone: "ok" }
            Stat { value: data.not_started, label: fl!(LANGUAGE_LOADER, "today-not-started"), tone: "neutral" }
            Stat { value: data.out_of_zone, label: fl!(LANGUAGE_LOADER, "today-out-of-zone"), tone: "warn" }
            Stat { value: data.not_stopped, label: fl!(LANGUAGE_LOADER, "today-not-stopped"), tone: "error" }
        }
        h2 { {fl!(LANGUAGE_LOADER, "today-attention")} }
        if data.attention.is_empty() {
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "today-attention-empty")} }
        } else {
            ul { class: "st-list st-card",
                for row in data.attention {
                    TodayRow { key: "{row.id}", row, attention: true }
                }
            }
        }
        h2 { {fl!(LANGUAGE_LOADER, "today-working-title", count = data.working_rows.len())} }
        if data.working_rows.is_empty() {
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "today-working-empty")} }
        } else {
            ul { class: "st-list st-card",
                for row in data.working_rows.into_iter().take(shown) {
                    TodayRow { key: "{row.id}", row, attention: false }
                }
            }
            if hidden > 0 {
                button {
                    class: "st-btn st-btn-text",
                    r#type: "button",
                    onclick: move |_| expanded.set(true),
                    {fl!(LANGUAGE_LOADER, "more-others", count = hidden)}
                }
            } else if expanded() {
                button {
                    class: "st-btn st-btn-text",
                    r#type: "button",
                    onclick: move |_| expanded.set(false),
                    {fl!(LANGUAGE_LOADER, "today-show-less")}
                }
            }
        }
    }
}

#[component]
fn Stat(value: u32, label: String, tone: &'static str) -> Element {
    rsx! {
        div { class: "st-stat st-stat-{tone}",
            span { class: "st-stat-value", "{value}" }
            span { class: "st-stat-label", "{label}" }
        }
    }
}

#[component]
fn TodayRow(row: TodayRowDto, attention: bool) -> Element {
    let (class, icon, mut label) = match row.stop_deviation {
        Some(deviation) => stop_chip(deviation),
        None => status_chip(&row.today),
    };
    let since = started_at(&row.today).map(|time| fl!(LANGUAGE_LOADER, "today-since", time = time));
    if since.is_some() {
        // The time is already in "sinds 07:42" below the name.
        label = fl!(LANGUAGE_LOADER, "chip-started");
    }
    rsx! {
        li { class: "st-row",
            span { class: "st-row-name",
                "{row.name}"
                if let Some(since) = since {
                    span { class: "st-sub", "{since}" }
                }
                if let Some(note) = &row.note {
                    FreeText { class: "st-sub st-reason", label: note_label(), text: note.clone() }
                }
            }
            if row.site_name.is_some() {
                span { class: "st-row-school",
                    SiteWithChip {
                        site_name: row.site_name.clone(),
                        other_site: row.other_site,
                        default_site_name: row.default_site_name.clone(),
                    }
                }
            }
            span { class: "st-chip {class}",
                Icon { kind: icon, size: 14 }
                "{label}"
            }
            if attention {
                Link {
                    class: "st-btn st-btn-text",
                    to: format!("/beheer/mensen?open={}", row.id),
                    {fl!(LANGUAGE_LOADER, "today-view")}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_round_trips_through_the_select_value() {
        let id = Uuid::from_u128(7);
        for filter in [SiteFilter::All, SiteFilter::Site(id), SiteFilter::Group(id)] {
            assert_eq!(SiteFilter::parse(&filter.value()), filter);
        }
        assert_eq!(SiteFilter::parse("site:nonsense"), SiteFilter::All);
        assert_eq!(SiteFilter::parse("x"), SiteFilter::All);
        assert_ne!(SiteFilter::Site(id).value(), SiteFilter::Group(id).value());
    }

    #[test]
    fn chips_carry_text_and_a_tone() {
        let (class, _, label) = status_chip(&TodayStatusDto::OutOfZone("07:58".into()));
        assert_eq!(class, "st-chip-warn");
        assert_eq!(label, "Niet op de vestiging om 07:58");
        let (class, _, label) = status_chip(&TodayStatusDto::MissingStop {
            since: "ma 17:02".into(),
        });
        assert_eq!(class, "st-chip-error");
        assert_eq!(label, "Niet gestopt sinds ma 17:02");
        let (class, _, label) = status_chip(&TodayStatusDto::NotStarted);
        assert_eq!(class, "st-chip-neutral");
        assert_eq!(label, "Nog niet gestart");
        let (class, _, label) = status_chip(&TodayStatusDto::DayOff);
        assert_eq!(class, "st-chip-neutral");
        assert_eq!(label, "Vrije dag");
        let (class, _, label) = status_chip(&TodayStatusDto::MissingStart {
            since: "10:00".into(),
        });
        assert_eq!(class, "st-chip-error");
        assert_eq!(label, "Geen start sinds 10:00");
    }
}
