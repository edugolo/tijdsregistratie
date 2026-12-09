//! "Sturingsgroepen" of the person panel: the steering group of the person's default and of each
//! of their schools. HR and admins change it (each change is asked about first and starts today,
//! or on a date they choose); managers see it read only. Hours, export and scope do not use it
//! yet.

use chrono::{Days, NaiveDate};
use dioxus::prelude::*;
use uuid::Uuid;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, conflict_of, report_error};
use super::load::{Skeleton, use_loaded_quiet};
use super::people::ConfirmBar;
use crate::api::steering_groups::{
    PersonSteeringDto, SteeringGroupDto, SteeringStateDto, person_steering_groups,
    set_person_steering_group,
};
use crate::client::fmt::day_label;
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// How far a start date may lie from today, in days (the server refuses more).
const MAX_DAYS_AWAY: u64 = 366;

/// A change that waits for a "Ja": `site` `None` is the default.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Change {
    site: Option<Uuid>,
    group: Option<Uuid>,
}

/// `1234 · Basisschool Noord`.
fn group_text(group: &SteeringGroupDto) -> String {
    format!("{} · {}", group.code, group.name)
}

fn find(groups: &[SteeringGroupDto], id: Option<Uuid>) -> Option<&SteeringGroupDto> {
    let id = id?;
    groups.iter().find(|g| g.id == id)
}

/// The group as a sentence shows it; "geen sturingsgroep" without one.
fn group_label(groups: &[SteeringGroupDto], id: Option<Uuid>) -> String {
    find(groups, id).map_or_else(|| fl!(LANGUAGE_LOADER, "steering-none-inline"), group_text)
}

/// The groups to choose from: the active ones and the current one, also when it was deactivated
/// after it was chosen (it stays assigned and can still be replaced).
fn choices(groups: &[SteeringGroupDto], current: Option<Uuid>) -> Vec<&SteeringGroupDto> {
    groups
        .iter()
        .filter(|g| g.active || Some(g.id) == current)
        .collect()
}

fn option_label(group: &SteeringGroupDto) -> String {
    if group.active {
        group_text(group)
    } else {
        fl!(
            LANGUAGE_LOADER,
            "steering-inactive-option",
            name = group_text(group)
        )
    }
}

/// The start date as typed: empty is "today" (`Ok(None)`); otherwise a date at most a year from
/// `today`.
fn parse_start(text: &str, today: NaiveDate) -> Result<Option<NaiveDate>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| ())?;
    let reach = Days::new(MAX_DAYS_AWAY);
    let near = today
        .checked_sub_days(reach)
        .is_some_and(|first| date >= first)
        && today
            .checked_add_days(reach)
            .is_some_and(|last| date <= last);
    near.then_some(Some(date)).ok_or(())
}

/// What a change means, in a question: the school (or the default), the date and the groups.
fn confirm_text(data: &PersonSteeringDto, change: Change, from: NaiveDate) -> String {
    let date = day_label(from);
    let row = change
        .site
        .and_then(|s| data.sites.iter().find(|r| r.site_id == s));
    let current = row.map_or(data.default.group_id, |r| r.state.group_id);
    let code = find(&data.groups, current).map_or_else(String::new, |g| g.code.clone());
    match (row, change.group) {
        (Some(row), None) => fl!(
            LANGUAGE_LOADER,
            "steering-confirm-remove",
            code = code,
            site = row.site_name.as_str(),
            date = date,
            default = group_label(&data.groups, data.default.group_id)
        ),
        (None, None) => fl!(
            LANGUAGE_LOADER,
            "steering-confirm-remove-default",
            code = code,
            date = date
        ),
        (Some(row), Some(_)) => fl!(
            LANGUAGE_LOADER,
            "steering-confirm-change",
            site = row.site_name.as_str(),
            date = date,
            group = group_label(&data.groups, change.group),
            old = group_label(&data.groups, current.or(data.default.group_id))
        ),
        (None, Some(_)) => fl!(
            LANGUAGE_LOADER,
            "steering-confirm-change-default",
            date = date,
            group = group_label(&data.groups, change.group),
            old = group_label(&data.groups, current)
        ),
    }
}

/// `person_id`'s steering groups. Nothing here depends on the other blocks of the panel, so a
/// failure only shows a line here.
#[component]
pub fn SteeringSection(person_id: Uuid, can_edit: bool) -> Element {
    let loaded = use_loaded_quiet(move || person_steering_groups(person_id));
    rsx! {
        section { class: "st-panel-section",
            h3 { {fl!(LANGUAGE_LOADER, "steering-panel-title")} }
            match loaded.get() {
                Some(data) => rsx! {
                    SteeringForm { person_id, data, can_edit, on_changed: move |_| loaded.reload() }
                },
                _ if loaded.failed() => rsx! {
                    p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                },
                _ => rsx! { Skeleton { rows: 2 } },
            }
        }
    }
}

#[component]
fn SteeringForm(
    person_id: Uuid,
    data: PersonSteeringDto,
    can_edit: bool,
    on_changed: EventHandler<()>,
) -> Element {
    let mut pending = use_signal(|| None::<Change>);
    // Bumped to put the selects back on what is saved after a "Nee" or a refusal.
    let mut generation = use_signal(|| 0u32);
    let mut start = use_signal(String::new);
    let mut picking_start = use_signal(|| false);
    let mut start_problem = use_signal(|| false);
    let mut message = use_signal(|| None::<String>);

    // The default first, then each school: (school, label, state).
    let mut rows: Vec<(Option<Uuid>, String, SteeringStateDto)> = vec![(
        None,
        fl!(LANGUAGE_LOADER, "steering-panel-default"),
        data.default,
    )];
    rows.extend(
        data.sites
            .iter()
            .map(|s| (Some(s.site_id), s.site_name.clone(), s.state)),
    );
    let as_default = fl!(
        LANGUAGE_LOADER,
        "steering-as-default",
        group = group_label(&data.groups, data.default.group_id)
    );
    let today = data.today;
    let confirm = pending().map(|change| {
        let from = parse_start(&start(), today).ok().flatten().unwrap_or(today);
        confirm_text(&data, change, from)
    });
    let groups = data.groups.clone();
    rsx! {
        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "steering-panel-hint")} }
        ErrorNotice { message }
        div { class: "st-form",
            for (site, label, state) in rows {
                {
                    let control_id = site.map_or_else(
                        || "steering-default".to_string(),
                        |s| format!("steering-site-{s}"),
                    );
                    let current = state.group_id;
                    let options = choices(&groups, current)
                        .into_iter()
                        .map(|g| (g.id, option_label(g)))
                        .collect::<Vec<_>>();
                    let none_label = if site.is_some() {
                        as_default.clone()
                    } else {
                        fl!(LANGUAGE_LOADER, "steering-none")
                    };
                    let coming = state.coming.map(|c| {
                        let group = match (c.group_id, site) {
                            (None, Some(_)) => fl!(LANGUAGE_LOADER, "steering-as-default-inline"),
                            (id, _) => group_label(&groups, id),
                        };
                        fl!(LANGUAGE_LOADER, "steering-coming", date = day_label(c.from), group = group)
                    });
                    rsx! {
                        Field {
                            key: "{control_id}",
                            control_id: control_id.clone(),
                            label,
                            select {
                                key: "{control_id}-{generation()}",
                                id: "{control_id}",
                                class: "st-input",
                                disabled: !can_edit,
                                onchange: move |e| {
                                    let picked = Uuid::parse_str(&e.value()).ok();
                                    message.set(None);
                                    pending.set((picked != current).then_some(Change { site, group: picked }));
                                },
                                option {
                                    value: "",
                                    selected: current.is_none(),
                                    "{none_label}"
                                }
                                for (id, text) in options {
                                    option {
                                        key: "{id}",
                                        value: "{id}",
                                        selected: current == Some(id),
                                        "{text}"
                                    }
                                }
                            }
                            if site.is_none() {
                                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "steering-panel-default-hint")} }
                            }
                            if let Some(text) = coming {
                                p { class: "st-sub", "{text}" }
                            }
                        }
                    }
                }
            }
        }
        if !can_edit {
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "steering-read-only")} }
        }
        if let (Some(text), Some(change)) = (confirm, pending()) {
            if picking_start() {
                Field {
                    control_id: "steering-start",
                    label: fl!(LANGUAGE_LOADER, "steering-start-label"),
                    error: start_problem().then(|| fl!(LANGUAGE_LOADER, "steering-err-start")),
                    input {
                        id: "steering-start",
                        class: "st-input",
                        r#type: "date",
                        value: "{start}",
                        aria_invalid: start_problem(),
                        aria_describedby: start_problem().then(|| error_id("steering-start")),
                        oninput: move |e| {
                            start_problem.set(false);
                            start.set(e.value());
                        },
                    }
                }
            } else {
                button {
                    class: "st-btn st-btn-text",
                    r#type: "button",
                    onclick: move |_| picking_start.set(true),
                    {fl!(LANGUAGE_LOADER, "steering-other-start")}
                }
            }
            ConfirmBar {
                text,
                on_cancel: move |_| {
                    pending.set(None);
                    picking_start.set(false);
                    start_problem.set(false);
                    generation.set(generation() + 1);
                },
                on_confirm: move |_| {
                    let Ok(from) = parse_start(&start(), today) else {
                        start_problem.set(true);
                        return;
                    };
                    pending.set(None);
                    picking_start.set(false);
                    spawn(async move {
                        let mut message = message;
                        message.set(None);
                        let done = set_person_steering_group(person_id, change.site, change.group, from).await;
                        start.set(String::new());
                        generation.set(generation() + 1);
                        match done {
                            Ok(()) => on_changed.call(()),
                            Err(e) if conflict_of(&e) == Some("period_validated") => {
                                message.set(Some(fl!(LANGUAGE_LOADER, "steering-err-validated")));
                            }
                            Err(e) => report_error(&e, message),
                        }
                    });
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(n: u128, active: bool) -> SteeringGroupDto {
        SteeringGroupDto {
            id: Uuid::from_u128(n),
            code: format!("{n}"),
            name: format!("Groep {n}"),
            active,
            in_use: false,
        }
    }

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn a_group_reads_as_code_and_name() {
        assert_eq!(group_text(&group(1234, true)), "1234 · Groep 1234");
    }

    #[test]
    fn the_choices_are_the_active_groups_and_the_current_one() {
        let groups = [group(1, true), group(2, false), group(3, false)];
        let ids = |current| {
            choices(&groups, current)
                .iter()
                .map(|g| g.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(None), [Uuid::from_u128(1)]);
        assert_eq!(
            ids(Some(Uuid::from_u128(3))),
            [Uuid::from_u128(1), Uuid::from_u128(3)]
        );
    }

    #[test]
    fn the_start_is_today_or_a_date_within_a_year() {
        let today = date("2026-03-10");
        assert_eq!(parse_start("", today), Ok(None));
        assert_eq!(parse_start(" ", today), Ok(None));
        assert_eq!(
            parse_start("2026-03-01", today),
            Ok(Some(date("2026-03-01")))
        );
        assert_eq!(
            parse_start("2027-03-10", today),
            Ok(Some(date("2027-03-10")))
        );
        for bad in [
            "morgen",
            "10/03/2026",
            "2025-01-01",
            "2028-01-01",
            "2026-13-01",
        ] {
            assert_eq!(parse_start(bad, today), Err(()), "{bad}");
        }
    }
}
