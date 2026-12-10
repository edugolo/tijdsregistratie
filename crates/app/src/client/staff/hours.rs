//! "Uren": hours per person and day for a period, the validation bar of a school and the side
//! panel of one day with its corrections.

use chrono::{Duration, NaiveDate};
use dioxus::prelude::*;
use domain::{EventKind, FREE_TEXT_MAX_CHARS, FreeTextError, ZoneStatus};
use uuid::Uuid;

use super::export::ExportTab;
use super::field::{Field, error_id};
use super::flow::{ErrorNotice, error_code, report_error};
use super::follow_up::FollowUpTab;
use super::free_text::{FreeText, note_label};
use super::hours_fmt::{
    Coverage, Issues, MAX_RANGE_DAYS, Preset, coverage, exported_batches, is_same_time,
    join_unique, open_issues, parse_clock, parse_date, preset_range, range_is_valid, reason_error,
    stop_chip, validation_range,
};
use super::icons::{Icon, IconKind};
use super::layout::use_staff_context;
use super::load::{Skeleton, use_loaded};
use super::location_hint::LocationHint;
use super::map::matches_query;
use super::people::Confirmable;
use super::site_chip::SiteWithChip;
use super::timing::{date_label, local_ms, time_label, today_date};
use super::unsaved::{text_changed, use_unsaved, use_unsaved_guard};
use crate::api::hours::{
    CorrectionChangeDto, CorrectionDto, CorrectionKindDto, DayDetailDto, DayHoursDto,
    EffectiveEventDto, ExportedBatchDto, PersonHoursDto, ValidationDto, correct, day_detail, hours,
    hours_group, hours_steering_group, period_status, reopen_exported_period, reopen_period,
    validate_period,
};
use crate::client::fmt::{Sign, day_label, format_deviation, format_duration, sign_of};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

fn preset_label(preset: Preset) -> String {
    match preset {
        Preset::ThisWeek => fl!(LANGUAGE_LOADER, "hours-preset-this-week"),
        Preset::LastWeek => fl!(LANGUAGE_LOADER, "hours-preset-last-week"),
        Preset::ThisMonth => fl!(LANGUAGE_LOADER, "hours-preset-this-month"),
        Preset::LastMonth => fl!(LANGUAGE_LOADER, "hours-preset-last-month"),
        Preset::Custom => fl!(LANGUAGE_LOADER, "hours-preset-custom"),
    }
}

/// "Deze periode is al geëxporteerd op ...": a plain reopen is refused after an export.
fn exported_warning(batches: &[ExportedBatchDto]) -> String {
    let dates = join_unique(
        batches
            .iter()
            .map(|b| date_label(b.created_at_ms))
            .collect(),
    );
    fl!(
        LANGUAGE_LOADER,
        "hours-exported-warning",
        date = dates.as_str()
    )
}

fn date_input(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HoursTab {
    Overview,
    FollowUp,
    Export,
}

/// A school and stretch to open in the overview, from a problem of the export.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Focus {
    site: Uuid,
    from: NaiveDate,
    to: NaiveDate,
}

/// The value of `?tab=` that opens the follow-up tab, as a Web Push notice links to it.
const FOLLOW_UP_TAB: &str = "opvolging";

/// `/beheer/uren`: the overview, and for HR and admins the export next to it. `?tab=opvolging`
/// opens the follow-up tab.
#[component]
pub fn StaffHoursPage(tab: Option<String>) -> Element {
    let ctx = use_staff_context();
    let can_export = ctx.can_view_all_sites();
    let first = if tab.as_deref() == Some(FOLLOW_UP_TAB) {
        HoursTab::FollowUp
    } else {
        HoursTab::Overview
    };
    let mut tab = use_signal(move || first);
    let guard = use_unsaved_guard();
    let mut focus = use_signal(|| None::<Focus>);
    // The server refuses the export for managers; the tab is not rendered for them either.
    let current = if can_export || tab() != HoursTab::Export {
        tab()
    } else {
        HoursTab::Overview
    };
    let mut options = vec![
        (
            HoursTab::Overview,
            fl!(LANGUAGE_LOADER, "hours-tab-overview"),
        ),
        (
            HoursTab::FollowUp,
            fl!(LANGUAGE_LOADER, "hours-tab-follow-up"),
        ),
    ];
    if can_export {
        options.push((HoursTab::Export, fl!(LANGUAGE_LOADER, "hours-tab-export")));
    }
    let tabs = rsx! {
        nav { class: "st-subnav", aria_label: fl!(LANGUAGE_LOADER, "hours-tabs-label"),
            for (option, label) in options {
                button {
                    key: "{label}",
                    r#type: "button",
                    class: if option == current { "st-filter st-filter-active" } else { "st-filter" },
                    aria_current: if option == current { "page" } else { "false" },
                    onclick: move |_| guard.run(move || tab.set(option)),
                    "{label}"
                }
            }
        }
    };
    match current {
        HoursTab::Overview => rsx! {
            HoursOverview { key: "{focus():?}", tabs, focus: focus() }
        },
        HoursTab::FollowUp => rsx! {
            FollowUpTab { tabs }
        },
        HoursTab::Export => rsx! {
            ExportTab {
                tabs,
                on_open_hours: move |(site, from, to)| {
                    focus.set(Some(Focus { site, from, to }));
                    tab.set(HoursTab::Overview);
                },
            }
        },
    }
}

/// The period, the validation bar of a school and the hours of each person.
#[component]
fn HoursOverview(tabs: Element, focus: Option<Focus>) -> Element {
    let ctx = use_staff_context();
    let today = use_hook(today_date);
    // From the export the stretch of a problem opens, cut to what the overview shows.
    let focused = focus.map(|f| {
        (
            f.from,
            f.to.min(f.from + Duration::days(MAX_RANGE_DAYS - 1)),
        )
    });
    let mut preset = use_signal(|| {
        if focused.is_some() {
            Preset::Custom
        } else {
            Preset::ThisWeek
        }
    });
    let initial = focused.or_else(|| preset_range(Preset::ThisWeek, today));
    let mut custom_from = use_signal(|| initial.map(|r| date_input(r.0)).unwrap_or_default());
    let mut custom_to = use_signal(|| initial.map(|r| date_input(r.1)).unwrap_or_default());
    // One school is selected at once for a manager with a single school; otherwise all.
    let mut site = use_signal(|| {
        focus.map(|f| f.site).or(match ctx.sites.as_slice() {
            [only] => Some(only.id),
            _ => None,
        })
    });
    // A group of schools instead of one school; the server limits it to the caller's schools.
    let mut group = use_signal(|| None::<Uuid>);
    // A steering group instead of a school: only the days that belong to it, nothing to validate.
    let mut steering = use_signal(|| None::<Uuid>);
    // Bumped after every change so an open day panel loads the day again.
    let generation = use_signal(|| 0u32);
    let mut query = use_signal(String::new);
    let mut selected = use_signal(|| None::<(Uuid, NaiveDate)>);
    let guard = use_unsaved_guard();

    let range = move || match preset() {
        Preset::Custom => parse_date(&custom_from())
            .zip(parse_date(&custom_to()))
            .filter(|(from, to)| range_is_valid(*from, *to)),
        other => preset_range(other, today),
    };
    let loaded = use_loaded(move || {
        let range = range();
        let site = site();
        let group = group();
        let steering = steering();
        async move {
            match (range, steering, group) {
                (Some((from, to)), Some(id), _) => hours_steering_group(from, to, id).await,
                (Some((from, to)), None, Some(group_id)) => hours_group(from, to, group_id).await,
                (Some((from, to)), None, None) => hours(from, to, site, None).await,
                (None, _, _) => Err(ServerFnError::new("range")),
            }
        }
    });
    let status = use_loaded(move || {
        let range = range();
        let site = site();
        async move {
            match (site, range) {
                (Some(site), Some((from, to))) => period_status(site, from, to).await,
                _ => Ok(Vec::new()),
            }
        }
    });
    let reload = move || {
        loaded.reload();
        status.reload();
        let mut next = generation;
        next += 1;
    };

    let data = loaded.get();
    let people: Vec<PersonHoursDto> = data
        .iter()
        .flat_map(|d| d.people.iter())
        .filter(|p| matches_query(&p.name, &query.read()))
        .cloned()
        .collect();
    let all_people: Vec<PersonHoursDto> =
        data.iter().flat_map(|d| d.people.iter()).cloned().collect();
    let open_day = selected().and_then(|(id, date)| {
        all_people
            .iter()
            .find(|p| p.person_id == id)
            .map(|p| (id, p.name.clone(), date))
    });
    let panel_open = open_day.is_some();
    let range_now = range();
    let custom_error = preset() == Preset::Custom && range_now.is_none();
    let site_name = site().and_then(|id| {
        ctx.sites
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.name.clone())
    });

    rsx! {
        section { class: "st-page",
            div { class: "st-page-head",
                div {
                    h1 { {fl!(LANGUAGE_LOADER, "hours-title")} }
                    if let Some((from, to)) = range_now {
                        p { class: "st-sub",
                            {fl!(LANGUAGE_LOADER, "hours-range", from = day_label(from), to = day_label(to))}
                        }
                    }
                }
            }
            {tabs}
            div { class: "st-toolbar",
                div { class: "st-chips", role: "group", aria_label: fl!(LANGUAGE_LOADER, "hours-period"),
                    for option in Preset::ALL {
                        FilterChip {
                            key: "{option:?}",
                            label: preset_label(option),
                            active: preset() == option,
                            on_click: move |_| preset.set(option),
                        }
                    }
                }
            }
            if preset() == Preset::Custom {
                div { class: "st-inline",
                    Field {
                        control_id: "hours-from",
                        label: fl!(LANGUAGE_LOADER, "hours-from"),
                        input {
                            id: "hours-from",
                            class: "st-input",
                            r#type: "date",
                            value: "{custom_from}",
                            aria_invalid: custom_error,
                            oninput: move |e| custom_from.set(e.value()),
                        }
                    }
                    Field {
                        control_id: "hours-to",
                        label: fl!(LANGUAGE_LOADER, "hours-to"),
                        error: custom_error.then(|| fl!(LANGUAGE_LOADER, "hours-err-range")),
                        input {
                            id: "hours-to",
                            class: "st-input",
                            r#type: "date",
                            value: "{custom_to}",
                            aria_invalid: custom_error,
                            aria_describedby: custom_error.then(|| error_id("hours-to")),
                            oninput: move |e| custom_to.set(e.value()),
                        }
                    }
                }
            }
            div { class: "st-toolbar",
                input {
                    class: "st-input st-search",
                    r#type: "search",
                    aria_label: fl!(LANGUAGE_LOADER, "people-search"),
                    placeholder: fl!(LANGUAGE_LOADER, "people-search"),
                    autocomplete: "off",
                    value: "{query}",
                    oninput: move |e| query.set(e.value()),
                }
                if ctx.sites.len() > 1 {
                    div { class: "st-chips", role: "group", aria_label: fl!(LANGUAGE_LOADER, "people-filter"),
                        FilterChip {
                            label: fl!(LANGUAGE_LOADER, "people-all-sites"),
                            active: site().is_none() && group().is_none() && steering().is_none(),
                            on_click: move |_| {
                                site.set(None);
                                group.set(None);
                                steering.set(None);
                            },
                        }
                        for option in ctx.sites.iter() {
                            FilterChip {
                                key: "{option.id}",
                                label: option.name.clone(),
                                active: site() == Some(option.id) && steering().is_none(),
                                on_click: {
                                    let id = option.id;
                                    move |_| {
                                        site.set(Some(id));
                                        group.set(None);
                                        steering.set(None);
                                    }
                                },
                            }
                        }
                        for option in ctx.groups.iter() {
                            FilterChip {
                                key: "{option.id}",
                                label: fl!(LANGUAGE_LOADER, "group-filter-entry", name = option.name.as_str()),
                                active: group() == Some(option.id),
                                on_click: {
                                    let id = option.id;
                                    move |_| {
                                        group.set(Some(id));
                                        site.set(None);
                                        steering.set(None);
                                    }
                                },
                            }
                        }
                    }
                }
            }
            if !ctx.steering_groups.is_empty() {
                div { class: "st-toolbar",
                    div { class: "st-chips", role: "group", aria_label: fl!(LANGUAGE_LOADER, "hours-steering-filter"),
                        for option in ctx.steering_groups.iter() {
                            FilterChip {
                                key: "{option.id}",
                                label: format!("{} · {}", option.code, option.name),
                                active: steering() == Some(option.id),
                                on_click: {
                                    let id = option.id;
                                    move |_| {
                                        steering.set(Some(id));
                                        site.set(None);
                                        group.set(None);
                                    }
                                },
                            }
                        }
                    }
                }
            }
            if steering().is_some() {
                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "hours-steering-note")} }
                if let Some(waiting) = data.as_ref().map(|d| d.waiting_sites.join(", ")).filter(|s| !s.is_empty()) {
                    p { class: "st-sub", {fl!(LANGUAGE_LOADER, "hours-steering-waiting", sites = waiting)} }
                }
            } else if let (Some(site_id), Some(site_name), Some((from, to))) = (site(), site_name, range_now) {
                ValidationBar {
                    // A new site or range starts without the warning, the form and the reason.
                    key: "{site_id}-{from}-{to}",
                    site_id,
                    site_name,
                    from,
                    to,
                    today,
                    validations: status.get().unwrap_or_default(),
                    issues: open_issues(&all_people),
                    can_reopen: ctx.can_view_all_sites(),
                    on_changed: move |_| reload(),
                }
            } else if site().is_none() && range_now.is_some() {
                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "hours-pick-school")} }
            }
            div { class: if panel_open { "st-split st-split-open" } else { "st-split" },
                div { class: "st-split-main",
                    if !custom_error {
                        if data.is_some() {
                            if people.is_empty() {
                                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "hours-empty")} }
                            }
                            div { class: "st-hours-people",
                                for person in people {
                                    PersonHours {
                                        key: "{person.person_id}",
                                        selected: selected().and_then(|(id, date)| {
                                            (id == person.person_id).then_some(date)
                                        }),
                                        person,
                                        on_open: move |target| {
                                            if selected() != Some(target) {
                                                guard.run(move || selected.set(Some(target)));
                                            }
                                        },
                                    }
                                }
                            }
                        } else if loaded.failed() {
                            p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                        } else {
                            Skeleton { rows: 6 }
                        }
                    }
                }
                if let Some((person_id, name, date)) = open_day {
                    DayPanel {
                        key: "{person_id}-{date}",
                        person_id,
                        name,
                        date,
                        site: site(),
                        generation,
                        can_reopen: ctx.can_view_all_sites(),
                        on_close: move |_| guard.run(move || selected.set(None)),
                        on_changed: move |_| reload(),
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn FilterChip(label: String, active: bool, on_click: EventHandler<()>) -> Element {
    rsx! {
        button {
            class: if active { "st-filter st-filter-active" } else { "st-filter" },
            r#type: "button",
            aria_pressed: "{active}",
            onclick: move |_| on_click.call(()),
            if active {
                Icon { kind: IconKind::Check, size: 14 }
            }
            "{label}"
        }
    }
}

/// Class of a time difference: colour by sign, with the sign in the text as well.
pub(super) fn deviation_class(minutes: i32) -> &'static str {
    match sign_of(minutes) {
        Sign::Plus => "st-chip st-chip-ok",
        Sign::Minus => "st-chip st-chip-warn",
        Sign::Zero => "st-chip st-chip-neutral",
    }
}

fn clock_or_dash(ms: Option<i64>) -> String {
    ms.map_or_else(|| "-".to_string(), time_label)
}

/// One person: totals and a row per day.
#[component]
fn PersonHours(
    person: PersonHoursDto,
    selected: Option<NaiveDate>,
    on_open: EventHandler<(Uuid, NaiveDate)>,
) -> Element {
    let id = person.person_id;
    rsx! {
        section { class: "st-card st-hours-person",
            header { class: "st-hours-head",
                h2 { "{person.name}" }
                div { class: "st-row-chips",
                    span { class: "st-chip st-chip-neutral",
                        {fl!(LANGUAGE_LOADER, "hours-total-worked", time = format_duration(person.worked_minutes))}
                    }
                    if person.has_contract {
                        span { class: "st-chip st-chip-neutral",
                            {fl!(LANGUAGE_LOADER, "hours-total-contract", time = format_duration(person.contract_minutes))}
                        }
                        span { class: deviation_class(person.deviation_minutes),
                            {fl!(LANGUAGE_LOADER, "hours-total-deviation", time = format_deviation(person.deviation_minutes))}
                        }
                    }
                }
            }
            div { class: "st-table-wrap",
                table { class: "st-table",
                    thead {
                        tr {
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-date")} }
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-start")} }
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-stop")} }
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-break")} }
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-worked")} }
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-contract")} }
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-deviation")} }
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-site")} }
                            th { scope: "col", {fl!(LANGUAGE_LOADER, "hours-col-flags")} }
                        }
                    }
                    tbody {
                        for day in person.days.iter() {
                            DayRow {
                                key: "{day.date}",
                                day: day.clone(),
                                has_contract: person.has_contract,
                                selected: selected == Some(day.date),
                                on_open: {
                                    let date = day.date;
                                    move |_| on_open.call((id, date))
                                },
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn DayRow(
    day: DayHoursDto,
    has_contract: bool,
    selected: bool,
    on_open: EventHandler<()>,
) -> Element {
    let flags = day.flags;
    rsx! {
        tr { class: if selected { "st-tr st-tr-selected" } else { "st-tr" },
            td { class: "st-td-date", "data-label": fl!(LANGUAGE_LOADER, "hours-col-date"),
                button {
                    class: "st-link",
                    r#type: "button",
                    aria_current: "{selected}",
                    onclick: move |_| on_open.call(()),
                    {day_label(day.date)}
                }
            }
            td { "data-label": fl!(LANGUAGE_LOADER, "hours-col-start"), {clock_or_dash(day.start)} }
            td { "data-label": fl!(LANGUAGE_LOADER, "hours-col-stop"), {clock_or_dash(day.stop)} }
            td { "data-label": fl!(LANGUAGE_LOADER, "hours-col-break"), {format_duration(day.break_minutes)} }
            td { "data-label": fl!(LANGUAGE_LOADER, "hours-col-worked"), {format_duration(day.worked_minutes)} }
            td { "data-label": fl!(LANGUAGE_LOADER, "hours-col-contract"),
                if has_contract && day.day_off.is_none() {
                    {format_duration(day.contract_minutes)}
                } else {
                    "-"
                }
            }
            td { "data-label": fl!(LANGUAGE_LOADER, "hours-col-deviation"),
                if has_contract {
                    span { class: deviation_class(day.deviation_minutes), {format_deviation(day.deviation_minutes)} }
                } else {
                    "-"
                }
            }
            td { "data-label": fl!(LANGUAGE_LOADER, "hours-col-site"),
                SiteWithChip {
                    site_name: day.site_name.clone(),
                    other_site: day.other_site,
                    default_site_name: day.default_site_name.clone(),
                }
            }
            td { class: "st-td-flags", "data-label": fl!(LANGUAGE_LOADER, "hours-col-flags"),
                span { class: "st-row-chips",
                    if let Some(label) = &day.day_off {
                        span { class: "st-chip st-chip-neutral", title: "{label}",
                            Icon { kind: IconKind::Circle, size: 14 }
                            {fl!(LANGUAGE_LOADER, "chip-day-off")}
                        }
                    }
                    if let Some(code) = &day.steering_group_code {
                        span {
                            class: "st-chip st-chip-neutral",
                            title: day.steering_group_name.clone().unwrap_or_default(),
                            "{code}"
                        }
                    }
                    if flags.out_of_zone {
                        span { class: "st-chip st-chip-warn",
                            Icon { kind: IconKind::Alert, size: 14 }
                            {fl!(LANGUAGE_LOADER, "chip-out-of-zone")}
                        }
                    }
                    if flags.no_location {
                        span { class: "st-chip st-chip-warn",
                            Icon { kind: IconKind::Alert, size: 14 }
                            {fl!(LANGUAGE_LOADER, "hours-flag-no-location")}
                        }
                    }
                    if flags.missing_stop {
                        span { class: "st-chip st-chip-error",
                            Icon { kind: IconKind::Alert, size: 14 }
                            {fl!(LANGUAGE_LOADER, "hours-flag-missing-stop")}
                        }
                    }
                    if flags.missing_start {
                        span { class: "st-chip st-chip-error",
                            Icon { kind: IconKind::Alert, size: 14 }
                            {fl!(LANGUAGE_LOADER, "signal-flag-missing-start")}
                        }
                    }
                    if flags.corrected {
                        span { class: "st-chip st-chip-neutral",
                            Icon { kind: IconKind::Pencil, size: 14 }
                            {fl!(LANGUAGE_LOADER, "hours-flag-corrected")}
                        }
                    }
                    if flags.validated {
                        span { class: "st-chip st-chip-ok",
                            Icon { kind: IconKind::Lock, size: 14 }
                            {fl!(LANGUAGE_LOADER, "hours-flag-validated")}
                        }
                    }
                }
            }
        }
    }
}

fn issues_text(issues: Issues) -> Vec<String> {
    let mut parts = Vec::new();
    if issues.missing_stop > 0 {
        parts.push(fl!(
            LANGUAGE_LOADER,
            "hours-issue-missing-stop",
            count = issues.missing_stop
        ));
    }
    if issues.missing_start > 0 {
        parts.push(fl!(
            LANGUAGE_LOADER,
            "signal-issue-missing-start",
            count = issues.missing_start
        ));
    }
    if issues.out_of_zone > 0 {
        parts.push(fl!(
            LANGUAGE_LOADER,
            "hours-issue-out-of-zone",
            count = issues.out_of_zone
        ));
    }
    parts
}

/// Status of the validation of one school for the shown period, with "Periode valideren" and
/// (HR and admins) "Heropenen".
#[component]
fn ValidationBar(
    site_id: Uuid,
    site_name: String,
    from: NaiveDate,
    to: NaiveDate,
    today: NaiveDate,
    validations: Vec<ValidationDto>,
    issues: Issues,
    can_reopen: bool,
    on_changed: EventHandler<()>,
) -> Element {
    let mut confirming = use_signal(|| false);
    let mut reopening = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let message = use_signal(|| None::<String>);
    let ctx = use_staff_context();
    // Set when a reopen was refused because the period was exported; an admin may go on with a
    // reason.
    let mut exported = use_signal(|| None::<Vec<ExportedBatchDto>>);
    let mut forcing = use_signal(|| false);
    let mut reason = use_signal(String::new);
    let mut reason_problem = use_signal(|| None::<&'static str>);
    use_unsaved("reopen-reason", move || {
        forcing() && !reason.read().trim().is_empty()
    });
    let range = validation_range(from, to, today);
    let spans: Vec<(NaiveDate, NaiveDate)> = validations.iter().map(|v| (v.from, v.to)).collect();
    let state = range.map_or(Coverage::None, |(a, b)| coverage(&spans, a, b));
    let by = validations.first();
    let status = match (state, by) {
        (Coverage::Full, Some(v)) => fl!(
            LANGUAGE_LOADER,
            "hours-validated-by",
            name = v.validated_by_name.as_str(),
            date = date_label(v.validated_at)
        ),
        (Coverage::Partial, Some(v)) => fl!(
            LANGUAGE_LOADER,
            "hours-partly-validated-by",
            name = v.validated_by_name.as_str(),
            date = date_label(v.validated_at)
        ),
        _ => fl!(LANGUAGE_LOADER, "hours-not-validated"),
    };
    let parts = issues_text(issues);
    rsx! {
        div { class: "st-card st-validation", role: "group", aria_label: fl!(LANGUAGE_LOADER, "hours-validation-label", site = site_name.as_str()),
            div { class: "st-validation-head",
                div {
                    h2 { "{site_name}" }
                    p { class: if state == Coverage::None { "st-chip st-chip-neutral" } else { "st-chip st-chip-ok" },
                        Icon {
                            kind: if state == Coverage::None { IconKind::Circle } else { IconKind::Lock },
                            size: 14,
                        }
                        "{status}"
                    }
                }
                div { class: "st-inline",
                    if let Some((a, b)) = range {
                        if state != Coverage::Full {
                            button {
                                class: "st-btn st-btn-tonal",
                                r#type: "button",
                                disabled: busy(),
                                onclick: move |_| confirming.set(true),
                                {fl!(LANGUAGE_LOADER, "hours-validate")}
                            }
                        }
                        if state != Coverage::None && can_reopen {
                            Confirmable {
                                label: fl!(LANGUAGE_LOADER, "hours-reopen"),
                                asking: reopening(),
                                on_ask: move |_| reopening.set(true),
                                on_cancel: move |_| reopening.set(false),
                                on_confirm: move |_| {
                                    reopening.set(false);
                                    busy.set(true);
                                    spawn(async move {
                                        match reopen_period(site_id, a, b).await {
                                            Ok(_) => on_changed.call(()),
                                            Err(e) => match exported_batches(&e) {
                                                Some(batches) => exported.set(Some(batches)),
                                                None => report_error(&e, message),
                                            },
                                        }
                                        busy.set(false);
                                    });
                                },
                            }
                        }
                    }
                }
            }
            ErrorNotice { message }
            if let Some(batches) = exported() {
                div { class: "st-notice st-notice-warn", role: "alert",
                    Icon { kind: IconKind::Lock, size: 20 }
                    div { class: "st-form",
                        p { {exported_warning(&batches)} }
                        if ctx.is_admin {
                            if let Some((a, b)) = range {
                                if forcing() {
                                    form {
                                        class: "st-form",
                                        novalidate: true,
                                        aria_label: fl!(LANGUAGE_LOADER, "hours-reopen-exported-reason"),
                                        onsubmit: move |e| {
                                            e.prevent_default();
                                            if let Some(error) = reason_error(&reason.read()) {
                                                reason_problem.set(Some(match error {
                                                    FreeTextError::InvalidCharacters => "reason-chars",
                                                    FreeTextError::TooShort | FreeTextError::TooLong => "reason",
                                                }));
                                                return;
                                            }
                                            reason_problem.set(None);
                                            let text = reason.read().trim().to_string();
                                            busy.set(true);
                                            spawn(async move {
                                                match reopen_exported_period(site_id, a, b, text).await {
                                                    Ok(_) => {
                                                        exported.set(None);
                                                        forcing.set(false);
                                                        reason.set(String::new());
                                                        on_changed.call(());
                                                    }
                                                    Err(e) => report_error(&e, message),
                                                }
                                                busy.set(false);
                                            });
                                        },
                                        Field {
                                            control_id: "reopen-exported-reason",
                                            label: fl!(LANGUAGE_LOADER, "hours-reopen-exported-reason"),
                                            error: reason_problem()
                                                .map(|p| {
                                                    if p == "reason-chars" {
                                                        fl!(LANGUAGE_LOADER, "free-text-invalid")
                                                    } else {
                                                        fl!(LANGUAGE_LOADER, "hours-err-reason")
                                                    }
                                                }),
                                            textarea {
                                                id: "reopen-exported-reason",
                                                class: "st-input st-textarea",
                                                rows: "3",
                                                maxlength: "{FREE_TEXT_MAX_CHARS}",
                                                aria_invalid: reason_problem().is_some(),
                                                aria_describedby: reason_problem().map(|_| error_id("reopen-exported-reason")),
                                                value: "{reason}",
                                                oninput: move |e| {
                                                    reason.set(e.value());
                                                    reason_problem.set(None);
                                                },
                                            }
                                        }
                                        div { class: "st-inline",
                                            button {
                                                class: "st-btn",
                                                r#type: "submit",
                                                disabled: busy(),
                                                {fl!(LANGUAGE_LOADER, "hours-reopen")}
                                            }
                                            button {
                                                class: "st-btn st-btn-ghost",
                                                r#type: "button",
                                                onclick: move |_| {
                                                    forcing.set(false);
                                                    reason_problem.set(None);
                                                },
                                                {fl!(LANGUAGE_LOADER, "hours-cancel")}
                                            }
                                        }
                                    }
                                } else {
                                    button {
                                        class: "st-btn st-btn-tonal",
                                        r#type: "button",
                                        onclick: move |_| forcing.set(true),
                                        {fl!(LANGUAGE_LOADER, "hours-reopen-anyway")}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if confirming() {
                if let Some((a, b)) = range {
                    div { class: "st-notice st-notice-warn", role: "alertdialog", aria_label: fl!(LANGUAGE_LOADER, "hours-validate-title"),
                        Icon { kind: IconKind::Alert, size: 20 }
                        div { class: "st-form",
                            p {
                                {fl!(LANGUAGE_LOADER, "hours-validate-body", from = day_label(a), to = day_label(b))}
                            }
                            if parts.is_empty() {
                                p { {fl!(LANGUAGE_LOADER, "hours-validate-no-issues")} }
                            } else {
                                ul { class: "st-issues",
                                    for part in parts.iter() {
                                        li { key: "{part}", "{part}" }
                                    }
                                }
                            }
                            div { class: "st-inline",
                                button {
                                    class: "st-btn",
                                    r#type: "button",
                                    disabled: busy(),
                                    onclick: move |_| {
                                        busy.set(true);
                                        spawn(async move {
                                            let mut message = message;
                                            match validate_period(site_id, a, b).await {
                                                Ok(()) => {
                                                    confirming.set(false);
                                                    message.set(None);
                                                    on_changed.call(());
                                                }
                                                Err(e) if error_code(&e) == Some(409) => {
                                                    confirming.set(false);
                                                    message.set(Some(fl!(LANGUAGE_LOADER, "hours-err-overlap")));
                                                }
                                                Err(e) => report_error(&e, message),
                                            }
                                            busy.set(false);
                                        });
                                    },
                                    {fl!(LANGUAGE_LOADER, "hours-validate-confirm")}
                                }
                                button {
                                    class: "st-btn st-btn-ghost",
                                    r#type: "button",
                                    onclick: move |_| confirming.set(false),
                                    {fl!(LANGUAGE_LOADER, "hours-cancel")}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn kind_label(kind: EventKind) -> String {
    match kind {
        EventKind::Start => fl!(LANGUAGE_LOADER, "hours-kind-start"),
        EventKind::Stop => fl!(LANGUAGE_LOADER, "hours-kind-stop"),
    }
}

fn zone_chip(zone: ZoneStatus) -> (&'static str, IconKind, String) {
    match zone {
        ZoneStatus::InZone => (
            "st-chip-ok",
            IconKind::Check,
            fl!(LANGUAGE_LOADER, "hours-zone-in"),
        ),
        ZoneStatus::OutOfZone => (
            "st-chip-warn",
            IconKind::Alert,
            fl!(LANGUAGE_LOADER, "chip-out-of-zone"),
        ),
        ZoneStatus::Uncertain => (
            "st-chip-warn",
            IconKind::Alert,
            fl!(LANGUAGE_LOADER, "hours-zone-uncertain"),
        ),
        ZoneStatus::NoLocation => (
            "st-chip-warn",
            IconKind::Alert,
            fl!(LANGUAGE_LOADER, "hours-flag-no-location"),
        ),
    }
}

/// What the person at the panel is doing with the day.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Replace(Uuid),
    Void(Uuid),
    Add,
}

fn correction_text(c: &CorrectionDto) -> String {
    let kind = kind_label(c.event_kind);
    match c.change {
        CorrectionKindDto::Replace => match c.previous_at {
            Some(from) => fl!(
                LANGUAGE_LOADER,
                "hours-corr-replace",
                kind = kind,
                from = time_label(from),
                time = time_label(c.at)
            ),
            None => fl!(
                LANGUAGE_LOADER,
                "hours-corr-replace-unknown",
                kind = kind,
                time = time_label(c.at)
            ),
        },
        CorrectionKindDto::Add => fl!(
            LANGUAGE_LOADER,
            "hours-corr-add",
            kind = kind,
            time = time_label(c.at)
        ),
        CorrectionKindDto::Void => fl!(
            LANGUAGE_LOADER,
            "hours-corr-void",
            kind = kind,
            time = time_label(c.at)
        ),
    }
}

/// Side panel (full-screen sheet on phones) with the registrations and corrections of one day.
#[component]
fn DayPanel(
    person_id: Uuid,
    name: String,
    date: NaiveDate,
    site: Option<Uuid>,
    generation: Signal<u32>,
    can_reopen: bool,
    on_close: EventHandler<()>,
    on_changed: EventHandler<()>,
) -> Element {
    // Loads again whenever the page reloads: a period validated or reopened meanwhile locks or
    // unlocks the day at once.
    let detail = use_loaded(move || {
        generation();
        day_detail(person_id, date)
    });
    let mut action = use_signal(|| None::<Action>);
    let guard = use_unsaved_guard();
    let mut reopening = use_signal(|| false);
    let message = use_signal(|| None::<String>);
    let refresh = move || on_changed.call(());
    rsx! {
        aside { class: "st-panel", aria_label: fl!(LANGUAGE_LOADER, "hours-panel-label", name = name.as_str(), date = day_label(date)),
            header { class: "st-panel-head",
                div {
                    h2 { "{name}" }
                    p { class: "st-sub", {day_label(date)} }
                }
                button {
                    class: "st-icon-btn",
                    r#type: "button",
                    aria_label: fl!(LANGUAGE_LOADER, "panel-close"),
                    onclick: move |_| on_close.call(()),
                    Icon { kind: IconKind::Close, size: 20 }
                }
            }
            ErrorNotice { message }
            match detail.get() {
                Some(day) => {
                    let reopen_site = site.or_else(|| day.events.iter().find_map(|e| e.site_id));
                    rsx! {
                        DayBody {
                            day: day.clone(),
                            action: action(),
                            reopening: reopening(),
                            can_reopen: can_reopen && reopen_site.is_some(),
                            on_action: move |next| match next {
                                // Another form replaces the one that is open; closing it is a cancel.
                                Some(_) => guard.run(move || action.set(next)),
                                None => action.set(None),
                            },
                            on_ask_reopen: move |ask| reopening.set(ask),
                            on_reopen: move |_| {
                                let Some(site_id) = reopen_site else { return };
                                reopening.set(false);
                                spawn(async move {
                                    match reopen_period(site_id, date, date).await {
                                        Ok(_) => refresh(),
                                        Err(e) => match exported_batches(&e) {
                                            Some(batches) => {
                                                let mut message = message;
                                                message.set(Some(exported_warning(&batches)));
                                            }
                                            None => report_error(&e, message),
                                        },
                                    }
                                });
                            },
                            on_done: move |_| {
                                action.set(None);
                                refresh();
                            },
                        }
                    }
                }
                None if detail.failed() => rsx! {
                    p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                },
                None => rsx! { Skeleton { rows: 4 } },
            }
        }
    }
}

#[component]
fn DayBody(
    day: DayDetailDto,
    action: Option<Action>,
    reopening: bool,
    can_reopen: bool,
    on_action: EventHandler<Option<Action>>,
    on_ask_reopen: EventHandler<bool>,
    on_reopen: EventHandler<()>,
    on_done: EventHandler<()>,
) -> Element {
    let locked = day.validated;
    rsx! {
        if locked {
            div { class: "st-notice st-notice-warn",
                Icon { kind: IconKind::Lock, size: 20 }
                div { class: "st-form",
                    p { {fl!(LANGUAGE_LOADER, "hours-locked")} }
                    if can_reopen {
                        Confirmable {
                            label: fl!(LANGUAGE_LOADER, "hours-reopen"),
                            asking: reopening,
                            on_ask: move |_| on_ask_reopen.call(true),
                            on_cancel: move |_| on_ask_reopen.call(false),
                            on_confirm: move |_| on_reopen.call(()),
                        }
                    }
                }
            }
        }
        if let Some(deviation) = day.stop_deviation {
            {
                let (tone, icon, label) = stop_chip(deviation);
                let reason = day
                    .events
                    .iter()
                    .rev()
                    .find(|e| e.kind == EventKind::Stop)
                    .and_then(|e| e.note.clone());
                rsx! {
                    div { class: "st-event",
                        span { class: "st-chip {tone}",
                            Icon { kind: icon, size: 14 }
                            "{label}"
                        }
                        if let Some(reason) = reason {
                            FreeText { class: "st-reason", label: note_label(), text: reason }
                        }
                    }
                }
            }
        }
        section { class: "st-panel-section st-stretch",
            h3 { {fl!(LANGUAGE_LOADER, "hours-effective")} }
            if day.effective.is_empty() {
                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "hours-none")} }
            }
            ul { class: "st-events",
                for event in day.effective.iter() {
                    EffectiveRow {
                        key: "{event.key}",
                        event: *event,
                        locked,
                        on_action,
                    }
                }
            }
            if !locked && action.is_none() {
                button {
                    class: "st-btn st-btn-tonal",
                    r#type: "button",
                    onclick: move |_| on_action.call(Some(Action::Add)),
                    Icon { kind: IconKind::Plus, size: 18 }
                    {fl!(LANGUAGE_LOADER, "hours-add")}
                }
            }
        }
        if let (Some(chosen), false) = (action, locked) {
            CorrectionForm {
                key: "{chosen:?}",
                person_id: day.person_id,
                date: day.date,
                action: chosen,
                effective: day.effective.clone(),
                on_done,
                on_cancel: move |_| on_action.call(None),
            }
        }
        section { class: "st-panel-section st-stretch",
            h3 { {fl!(LANGUAGE_LOADER, "hours-recorded")} }
            if day.events.is_empty() {
                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "hours-none")} }
            }
            ul { class: "st-events",
                for event in day.events.iter() {
                    {
                        let (tone, icon, label) = zone_chip(event.zone_status);
                        rsx! {
                            li { key: "{event.id}", class: "st-event",
                                span { class: "st-event-main",
                                    strong { {time_label(event.at)} }
                                    {kind_label(event.kind)}
                                }
                                span { class: "st-chip {tone}",
                                    Icon { kind: icon, size: 14 }
                                    "{label}"
                                }
                                if let Some(note) = &event.note {
                                    FreeText {
                                        class: "st-reason st-event-note",
                                        label: note_label(),
                                        text: note.clone(),
                                    }
                                }
                                LocationHint {
                                    location: event.location.clone(),
                                    purged: event.location_purged,
                                    days: day.location_retention_days,
                                }
                            }
                        }
                    }
                }
            }
        }
        section { class: "st-panel-section st-stretch",
            h3 { {fl!(LANGUAGE_LOADER, "hours-history")} }
            if day.corrections.is_empty() {
                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "hours-no-corrections")} }
            }
            ul { class: "st-events",
                for correction in day.corrections.iter() {
                    li { key: "{correction.id}", class: "st-event st-event-column",
                        strong { {correction_text(correction)} }
                        span { class: "st-sub",
                            {fl!(
                                LANGUAGE_LOADER,
                                "hours-corr-by",
                                name = correction.created_by_name.as_str(),
                                date = date_label(correction.created_at),
                                time = time_label(correction.created_at)
                            )}
                        }
                        FreeText { class: "st-reason", text: correction.reason.clone() }
                    }
                }
            }
        }
    }
}

#[component]
fn EffectiveRow(
    event: EffectiveEventDto,
    locked: bool,
    on_action: EventHandler<Option<Action>>,
) -> Element {
    let key = event.key;
    rsx! {
        li { class: "st-event st-event-column",
            span { class: "st-event-main",
                strong {
                    {time_label(event.at)}
                    if let Some(recorded) = event.original_at {
                        s { class: "st-event-was",
                            {fl!(LANGUAGE_LOADER, "hours-was", time = time_label(recorded))}
                        }
                    }
                }
                {kind_label(event.kind)}
                if event.corrected {
                    span { class: "st-chip st-chip-neutral",
                        Icon { kind: IconKind::Pencil, size: 14 }
                        {fl!(LANGUAGE_LOADER, "hours-flag-corrected")}
                    }
                }
            }
            if !locked {
                span { class: "st-inline",
                    button {
                        class: "st-btn st-btn-text",
                        r#type: "button",
                        onclick: move |_| on_action.call(Some(Action::Replace(key))),
                        {fl!(LANGUAGE_LOADER, "hours-replace")}
                    }
                    button {
                        class: "st-btn st-btn-text st-btn-destructive",
                        r#type: "button",
                        onclick: move |_| on_action.call(Some(Action::Void(key))),
                        {fl!(LANGUAGE_LOADER, "hours-void")}
                    }
                }
            }
        }
    }
}

/// The form of one correction: a time (not for voiding) and a required reason.
#[component]
fn CorrectionForm(
    person_id: Uuid,
    date: NaiveDate,
    action: Action,
    effective: Vec<EffectiveEventDto>,
    on_done: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    let target = match action {
        Action::Replace(key) | Action::Void(key) => {
            effective.iter().find(|e| e.key == key).copied()
        }
        Action::Add => None,
    };
    let initial_time = target.map(|e| time_label(e.at)).unwrap_or_default();
    let mut time = use_signal(|| initial_time.clone());
    let mut kind = use_signal(|| EventKind::Stop);
    let mut reason = use_signal(String::new);
    use_unsaved("correction", move || {
        text_changed(&time.read(), &initial_time)
            || kind() != EventKind::Stop
            || !reason.read().trim().is_empty()
    });
    let mut problem = use_signal(|| None::<&'static str>);
    let mut busy = use_signal(|| false);
    let message = use_signal(|| None::<String>);
    let needs_time = !matches!(action, Action::Void(_));
    let title = match action {
        Action::Replace(_) => fl!(LANGUAGE_LOADER, "hours-replace"),
        Action::Void(_) => fl!(LANGUAGE_LOADER, "hours-void"),
        Action::Add => fl!(LANGUAGE_LOADER, "hours-add"),
    };
    let submit = match action {
        Action::Void(_) => fl!(LANGUAGE_LOADER, "hours-void-confirm"),
        _ => fl!(LANGUAGE_LOADER, "hours-save"),
    };
    let time_problem = problem() == Some("time");
    let reason_problem = matches!(problem(), Some("reason" | "reason-chars"));
    let reason_message = if problem() == Some("reason-chars") {
        fl!(LANGUAGE_LOADER, "free-text-invalid")
    } else {
        fl!(LANGUAGE_LOADER, "hours-err-reason")
    };
    rsx! {
        form {
            class: "st-card st-form",
            novalidate: true,
            aria_label: "{title}",
            onsubmit: move |e| {
                e.prevent_default();
                let change = match action {
                    Action::Void(key) => Some(CorrectionChangeDto::Void { event_id: key }),
                    Action::Replace(_) | Action::Add => {
                        let at = parse_clock(&time.read()).and_then(|(h, m)| local_ms(date, h, m));
                        match (action, at) {
                            (Action::Replace(key), Some(at)) => Some(CorrectionChangeDto::Replace {
                                event_id: key,
                                new_time: at,
                            }),
                            (Action::Add, Some(at)) => Some(CorrectionChangeDto::Add {
                                kind: kind(),
                                time: at,
                            }),
                            _ => None,
                        }
                    }
                };
                let Some(change) = change else {
                    problem.set(Some("time"));
                    return;
                };
                if let Some(error) = reason_error(&reason.read()) {
                    problem.set(Some(match error {
                        FreeTextError::InvalidCharacters => "reason-chars",
                        FreeTextError::TooShort | FreeTextError::TooLong => "reason",
                    }));
                    return;
                }
                problem.set(None);
                busy.set(true);
                let text = reason.read().trim().to_string();
                spawn(async move {
                    let mut message = message;
                    match correct(person_id, date, change, text).await {
                        Ok(_) => on_done.call(()),
                        Err(e) => match error_code(&e) {
                            Some(409) => message.set(Some(fl!(LANGUAGE_LOADER, "hours-locked"))),
                            Some(400) if is_same_time(&e) => {
                                message.set(Some(fl!(LANGUAGE_LOADER, "hours-err-same-time")))
                            }
                            Some(400) => message.set(Some(fl!(LANGUAGE_LOADER, "hours-err-time"))),
                            _ => report_error(&e, message),
                        },
                    }
                    busy.set(false);
                });
            },
            h3 { "{title}" }
            ErrorNotice { message }
            if let Action::Void(_) = action {
                if let Some(event) = target {
                    p {
                        {fl!(
                            LANGUAGE_LOADER,
                            "hours-void-body",
                            kind = kind_label(event.kind),
                            time = time_label(event.at)
                        )}
                    }
                }
            }
            if action == Action::Add {
                Field {
                    control_id: "correction-kind",
                    label: fl!(LANGUAGE_LOADER, "hours-form-kind"),
                    select {
                        id: "correction-kind",
                        class: "st-input",
                        onchange: move |e| {
                            kind.set(if e.value() == "start" { EventKind::Start } else { EventKind::Stop });
                        },
                        option { value: "start", selected: kind() == EventKind::Start, {kind_label(EventKind::Start)} }
                        option { value: "stop", selected: kind() == EventKind::Stop, {kind_label(EventKind::Stop)} }
                    }
                }
            }
            if needs_time {
                Field {
                    control_id: "correction-time",
                    label: fl!(LANGUAGE_LOADER, "hours-form-time"),
                    error: time_problem.then(|| fl!(LANGUAGE_LOADER, "hours-err-time-empty")),
                    input {
                        id: "correction-time",
                        class: "st-input",
                        r#type: "time",
                        value: "{time}",
                        aria_invalid: time_problem,
                        aria_describedby: time_problem.then(|| error_id("correction-time")),
                        oninput: move |e| time.set(e.value()),
                    }
                }
            }
            Field {
                control_id: "correction-reason",
                label: fl!(LANGUAGE_LOADER, "hours-form-reason"),
                error: reason_problem.then_some(reason_message),
                textarea {
                    id: "correction-reason",
                    class: "st-input st-textarea",
                    rows: "3",
                    maxlength: "{FREE_TEXT_MAX_CHARS}",
                    aria_invalid: reason_problem,
                    aria_describedby: reason_problem.then(|| error_id("correction-reason")),
                    value: "{reason}",
                    oninput: move |e| reason.set(e.value()),
                }
            }
            div { class: "st-inline",
                button {
                    class: if matches!(action, Action::Void(_)) { "st-btn st-btn-danger" } else { "st-btn" },
                    r#type: "submit",
                    disabled: busy(),
                    "{submit}"
                }
                button {
                    class: "st-btn st-btn-ghost",
                    r#type: "button",
                    onclick: move |_| on_cancel.call(()),
                    {fl!(LANGUAGE_LOADER, "hours-cancel")}
                }
            }
        }
    }
}
