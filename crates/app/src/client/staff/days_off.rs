//! "Vrije dagen" under Instellingen (admins): school holidays, public holidays and closed days,
//! for the whole organisation or for one school. On such a day the contract counts as 0.

use chrono::NaiveDate;
use dioxus::prelude::*;
use domain::single_line_allowed;
use uuid::Uuid;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, report_error};
use super::hours_fmt::parse_date;
use super::icons::{Icon, IconKind};
use super::load::{Skeleton, use_loaded};
use super::modal::{Modal, ModalSize};
use super::people::Confirmable;
use super::unsaved::{text_changed, use_unsaved};
use crate::api::days_off::{DayOffDto, add_day_off, days_off, delete_day_off};
use crate::api::staff::list_sites;
use crate::client::fmt::day_label;
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// Shortest and longest label, in characters, and the longest span in days (the server refuses
/// more).
const LABEL_MIN_CHARS: usize = 2;
const LABEL_MAX_CHARS: usize = 80;
const MAX_SPAN_DAYS: i64 = 366;

/// What is wrong with a typed day off.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FormError {
    Dates,
    Label,
}

/// The first day, the last day and the label to submit. An empty last day means a single day.
/// `Err` says which input is not acceptable.
fn check_form(
    first: &str,
    last: &str,
    label: &str,
) -> Result<(NaiveDate, NaiveDate, String), FormError> {
    let first = parse_date(first).ok_or(FormError::Dates)?;
    let last = if last.trim().is_empty() {
        first
    } else {
        parse_date(last).ok_or(FormError::Dates)?
    };
    if !(0..MAX_SPAN_DAYS).contains(&(last - first).num_days()) {
        return Err(FormError::Dates);
    }
    let label = label.trim();
    let length = label.chars().count();
    if !(LABEL_MIN_CHARS..=LABEL_MAX_CHARS).contains(&length) || !single_line_allowed(label) {
        return Err(FormError::Label);
    }
    Ok((first, last, label.to_string()))
}

/// `di 3 mrt` for one day, `di 3 mrt t.e.m. vr 6 mrt` for several.
fn range_text(first: NaiveDate, last: NaiveDate) -> String {
    if first == last {
        day_label(first)
    } else {
        fl!(
            LANGUAGE_LOADER,
            "days-off-range",
            from = day_label(first),
            to = day_label(last)
        )
    }
}

#[component]
pub fn DaysOffSection() -> Element {
    let list = use_loaded(days_off);
    let sites = use_loaded(list_sites);
    let mut adding = use_signal(|| false);
    let mut asking = use_signal(|| None::<Uuid>);
    let message = use_signal(|| None::<String>);
    let (Some(items), Some(site_rows)) = (list.get(), sites.get()) else {
        return if list.failed() || sites.failed() {
            rsx! { p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} } }
        } else {
            rsx! { Skeleton { rows: 3 } }
        };
    };
    let options: Vec<(Uuid, String)> = site_rows
        .iter()
        .filter(|s| s.active)
        .map(|s| (s.id, s.name.clone()))
        .collect();
    let scope_of = |item: &DayOffDto| match item.site_id {
        Some(id) => site_rows
            .iter()
            .find(|s| s.id == id)
            .map_or_else(String::new, |s| s.name.clone()),
        None => fl!(LANGUAGE_LOADER, "days-off-scope-all"),
    };
    rsx! {
        h2 { {fl!(LANGUAGE_LOADER, "days-off-title")} }
        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "days-off-intro")} }
        ErrorNotice { message }
        div { class: "st-inline",
            button {
                class: "st-btn",
                r#type: "button",
                onclick: move |_| adding.set(true),
                Icon { kind: IconKind::Plus }
                {fl!(LANGUAGE_LOADER, "days-off-add")}
            }
        }
        if adding() {
            DayOffForm {
                sites: options,
                on_saved: move |_| {
                    spawn(async move {
                        list.refresh(days_off()).await;
                        adding.set(false);
                    });
                },
                on_cancel: move |_| adding.set(false),
            }
        }
        if items.is_empty() {
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "days-off-empty")} }
        } else {
            ul { class: "st-list st-card",
                for item in items.iter() {
                    {
                        let id = item.id;
                        rsx! {
                            li { key: "{id}", class: "st-row",
                                div { class: "st-row-name",
                                    "{item.label}"
                                    span { class: "st-sub", {range_text(item.first_day, item.last_day)} }
                                }
                                div { class: "st-row-chips",
                                    span { class: "st-chip st-chip-neutral", {scope_of(item)} }
                                }
                                div { class: "st-row-actions",
                                    Confirmable {
                                        label: fl!(LANGUAGE_LOADER, "days-off-delete"),
                                        asking: asking() == Some(id),
                                        on_ask: move |_| asking.set(Some(id)),
                                        on_cancel: move |_| asking.set(None),
                                        on_confirm: move |_| {
                                            asking.set(None);
                                            spawn(async move {
                                                match delete_day_off(id).await {
                                                    Ok(()) => list.refresh(days_off()).await,
                                                    Err(e) => report_error(&e, message),
                                                }
                                            });
                                        },
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A new day off: dates, a label and the scope (the organisation or one of `sites`).
#[component]
fn DayOffForm(
    sites: Vec<(Uuid, String)>,
    on_saved: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut first = use_signal(String::new);
    let mut last = use_signal(String::new);
    let mut label = use_signal(String::new);
    let mut scope = use_signal(String::new);
    use_unsaved("day-off-form", move || {
        text_changed(&first.read(), "")
            || text_changed(&last.read(), "")
            || text_changed(&label.read(), "")
            || text_changed(&scope.read(), "")
    });
    let mut problem = use_signal(|| None::<FormError>);
    let mut busy = use_signal(|| false);
    let message = use_signal(|| None::<String>);
    let title = fl!(LANGUAGE_LOADER, "days-off-add");
    let dates_problem = problem() == Some(FormError::Dates);
    let label_problem = problem() == Some(FormError::Label);
    rsx! {
        Modal {
            title,
            size: ModalSize::Small,
            on_close: on_cancel,
            footer: rsx! {
                button {
                    class: "st-btn",
                    r#type: "submit",
                    form: "day-off-form",
                    disabled: busy(),
                    {fl!(LANGUAGE_LOADER, "days-off-save")}
                }
            },
            form {
                id: "day-off-form",
                class: "st-form",
                novalidate: true,
                onsubmit: move |e| {
                    e.prevent_default();
                    let (first_day, last_day, text) =
                        match check_form(&first.read(), &last.read(), &label.read()) {
                            Ok(checked) => checked,
                            Err(found) => {
                                problem.set(Some(found));
                                return;
                            }
                        };
                    let site_id = Uuid::parse_str(&scope.read()).ok();
                    problem.set(None);
                    busy.set(true);
                    spawn(async move {
                        let mut message = message;
                        message.set(None);
                        match add_day_off(site_id, first_day, last_day, text).await {
                            Ok(_) => on_saved.call(()),
                            Err(e) => report_error(&e, message),
                        }
                        busy.set(false);
                    });
                },
                ErrorNotice { message }
                div { class: "st-inline",
                    Field {
                        control_id: "days-off-from",
                        label: fl!(LANGUAGE_LOADER, "days-off-from"),
                        error: dates_problem.then(|| fl!(LANGUAGE_LOADER, "days-off-err-dates")),
                        input {
                            id: "days-off-from",
                            autofocus: true,
                            class: "st-input",
                            r#type: "date",
                            value: "{first}",
                            aria_invalid: dates_problem,
                            aria_describedby: dates_problem.then(|| error_id("days-off-from")),
                            oninput: move |e| first.set(e.value()),
                        }
                    }
                    Field {
                        control_id: "days-off-to",
                        label: fl!(LANGUAGE_LOADER, "days-off-to"),
                        input {
                            id: "days-off-to",
                            class: "st-input",
                            r#type: "date",
                            value: "{last}",
                            aria_invalid: dates_problem,
                            oninput: move |e| last.set(e.value()),
                        }
                    }
                }
                Field {
                    control_id: "days-off-label",
                    label: fl!(LANGUAGE_LOADER, "days-off-label"),
                    error: label_problem.then(|| fl!(LANGUAGE_LOADER, "days-off-err-label")),
                    input {
                        id: "days-off-label",
                        class: "st-input",
                        r#type: "text",
                        autocomplete: "off",
                        placeholder: fl!(LANGUAGE_LOADER, "days-off-label-placeholder"),
                        value: "{label}",
                        aria_invalid: label_problem,
                        aria_describedby: label_problem.then(|| error_id("days-off-label")),
                        oninput: move |e| label.set(e.value()),
                    }
                }
                Field {
                    control_id: "days-off-scope",
                    label: fl!(LANGUAGE_LOADER, "days-off-scope"),
                    select {
                        id: "days-off-scope",
                        class: "st-input",
                        onchange: move |e| scope.set(e.value()),
                        option {
                            value: "",
                            selected: scope().is_empty(),
                            {fl!(LANGUAGE_LOADER, "days-off-scope-all")}
                        }
                        for (id, name) in sites.iter() {
                            option {
                                key: "{id}",
                                value: "{id}",
                                selected: scope() == id.to_string(),
                                "{name}"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    #[test]
    fn a_form_needs_valid_dates_in_order_and_a_plain_label() {
        assert_eq!(
            check_form("2026-12-24", "2027-01-02", "  Kerstvakantie "),
            Ok((
                d(12, 24),
                NaiveDate::from_ymd_opt(2027, 1, 2).unwrap(),
                "Kerstvakantie".into()
            ))
        );
        // No last day: one day.
        assert_eq!(
            check_form("2026-03-03", " ", "Studiedag"),
            Ok((d(3, 3), d(3, 3), "Studiedag".into()))
        );
        for (first, last) in [
            ("", ""),
            ("03/03/2026", ""),
            ("2026-03-04", "2026-03-03"),
            ("2026-03-04", "tomorrow"),
            ("2026-01-01", "2027-01-02"),
        ] {
            assert_eq!(
                check_form(first, last, "Studiedag"),
                Err(FormError::Dates),
                "{first:?} {last:?}"
            );
        }
        assert!(check_form("2026-01-01", "2026-12-31", "Heel het jaar").is_ok());
        let too_long = "x".repeat(81);
        for bad in ["", " a ", "a\nb", "abc\u{200B}", too_long.as_str()] {
            assert_eq!(
                check_form("2026-03-03", "", bad),
                Err(FormError::Label),
                "{bad:?}"
            );
        }
        assert!(check_form("2026-03-03", "", "ab").is_ok());
        assert!(check_form("2026-03-03", "", &"x".repeat(80)).is_ok());
    }

    #[test]
    fn a_range_is_one_date_or_two() {
        assert_eq!(range_text(d(3, 3), d(3, 3)), "di 3 mrt");
        assert_eq!(range_text(d(3, 3), d(3, 6)), "di 3 mrt t.e.m. vr 6 mrt");
    }
}
