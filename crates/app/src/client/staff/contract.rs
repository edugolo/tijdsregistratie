//! "Contract" of the person panel (HR and admins): the contract type, contract time and personal
//! break per weekday and the payroll number, which stays hidden until it is asked for.

use dioxus::prelude::*;
use uuid::Uuid;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, error_code, report_error};
use super::hours_fmt::{format_hhmm, parse_break, parse_hhmm, tidy_break, tidy_hhmm};
use super::icons::{Icon, IconKind};
use super::load::{Skeleton, use_loaded};
use super::unsaved::{text_changed, texts_changed, use_unsaved};
use crate::api::hours::{
    ContractDto, ContractTypeDto, contract_types, person_contract, set_contract,
    set_payroll_number, set_person_contract_type,
};
use crate::client::fmt::format_duration;
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// Longest payroll number, in characters (the server refuses more).
const PAYROLL_NUMBER_MAX_CHARS: usize = 20;

fn weekday_label(index: usize) -> String {
    match index {
        0 => fl!(LANGUAGE_LOADER, "weekday-mon"),
        1 => fl!(LANGUAGE_LOADER, "weekday-tue"),
        2 => fl!(LANGUAGE_LOADER, "weekday-wed"),
        3 => fl!(LANGUAGE_LOADER, "weekday-thu"),
        4 => fl!(LANGUAGE_LOADER, "weekday-fri"),
        5 => fl!(LANGUAGE_LOADER, "weekday-sat"),
        _ => fl!(LANGUAGE_LOADER, "weekday-sun"),
    }
}

/// Every weekday as typed. Empty counts as no contract time; `None` when one is not valid.
fn parse_week(texts: &[String; 7]) -> Option<[u32; 7]> {
    let mut week = [0; 7];
    for (slot, text) in week.iter_mut().zip(texts) {
        *slot = if text.trim().is_empty() {
            0
        } else {
            parse_hhmm(text)?
        };
    }
    Some(week)
}

/// Every weekday's personal break as typed. Empty follows the school's break (`None`); `Err`
/// when one is not valid or longer than [`domain::MAX_BREAK_MINUTES`].
fn parse_breaks(texts: &[String; 7]) -> Result<[Option<u32>; 7], ()> {
    let mut breaks = [None; 7];
    for (slot, text) in breaks.iter_mut().zip(texts) {
        if text.trim().is_empty() {
            continue;
        }
        *slot = Some(parse_break(text).ok_or(())?);
    }
    Ok(breaks)
}

/// The text of a saved personal break: empty for none.
fn break_text(minutes: Option<u32>) -> String {
    minutes.map(format_hhmm).unwrap_or_default()
}

/// The payroll number to store: trimmed, `None` clears it. `Err` when it is too long.
fn check_payroll_number(text: &str) -> Result<Option<String>, ()> {
    let text = text.trim();
    if text.chars().count() > PAYROLL_NUMBER_MAX_CHARS || text.chars().any(char::is_control) {
        return Err(());
    }
    Ok((!text.is_empty()).then(|| text.to_string()))
}

/// The types to choose from: the active ones and the person's own type, also when it was
/// deactivated after it was chosen (it stays assigned and can still be replaced).
fn options(types: &[ContractTypeDto], current: Option<Uuid>) -> Vec<ContractTypeDto> {
    types
        .iter()
        .filter(|t| t.active || Some(t.id) == current)
        .cloned()
        .collect()
}

fn option_label(t: &ContractTypeDto) -> String {
    if t.active {
        t.label.clone()
    } else {
        fl!(
            LANGUAGE_LOADER,
            "contract-type-inactive-option",
            name = t.label.as_str()
        )
    }
}

/// The type select shows `shown`; `saved` is what the server has. They differ only while a
/// choice is being saved: a refused one puts the select back.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct TypeChoice {
    saved: Option<Uuid>,
    shown: Option<Uuid>,
}

impl TypeChoice {
    fn new(saved: Option<Uuid>) -> Self {
        Self {
            saved,
            shown: saved,
        }
    }

    /// A pick in the select: true when it differs from the saved type and must be saved.
    fn pick(&mut self, picked: Option<Uuid>) -> bool {
        self.shown = picked;
        picked != self.saved
    }

    /// The choice was saved.
    fn saved_ok(&mut self) {
        self.saved = self.shown;
    }

    /// The choice was refused: the select goes back to the saved type.
    fn refused(&mut self) {
        self.shown = self.saved;
    }
}

/// `can_schedule` alone (a manager on someone of their steering groups) shows and enables the
/// weekdays and breaks only; the contract type and the payroll number show for `can_view_all` (admin and HR) and
/// change with `can_manage`.
/// `can_manage` is false for HR on a person they may not change: the whole block is shown, but
/// off (the server refuses the change anyway). The minutes and the payroll number do not
/// depend on the list of types: when that list fails to load, only the select shows the error.
#[component]
pub fn ContractSection(
    person_id: Uuid,
    can_view_all: bool,
    can_manage: bool,
    can_schedule: bool,
) -> Element {
    let loaded = use_loaded(move || person_contract(person_id));
    let types = use_loaded(contract_types);
    rsx! {
        section { class: "st-modal-section st-stretch",
            h3 { {fl!(LANGUAGE_LOADER, "contract-title")} }
            match loaded.get() {
                Some(contract) => rsx! {
                    ContractForm {
                        person_id,
                        contract,
                        types: types.get(),
                        types_failed: types.failed(),
                        can_view_all,
                        can_manage,
                        can_schedule,
                    }
                },
                _ if loaded.failed() => rsx! {
                    p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                },
                _ => rsx! { Skeleton { rows: 3 } },
            }
        }
    }
}

/// `types` is `None` while the list loads or when loading it failed (`types_failed`).
#[component]
fn ContractForm(
    person_id: Uuid,
    contract: ContractDto,
    types: Option<Vec<ContractTypeDto>>,
    types_failed: bool,
    can_view_all: bool,
    can_manage: bool,
    can_schedule: bool,
) -> Element {
    let week = contract.minutes_per_weekday;
    // The select follows this state, not its own last pick: a refused choice puts it back. It is
    // off while a choice is saved, so two choices cannot overtake each other.
    let mut choice = use_signal(|| TypeChoice::new(contract.contract_type_id));
    let mut busy = use_signal(|| false);
    let options = types
        .as_deref()
        .map(|t| options(t, choice.read().saved))
        .unwrap_or_default();
    let mut texts = use_signal(|| week.map(format_hhmm));
    let mut break_texts = use_signal(|| contract.break_per_weekday.map(break_text));
    let mut payroll = use_signal(|| contract.payroll_number.clone().unwrap_or_default());
    // What the server has, to tell unsaved input from saved.
    let mut saved_texts = use_signal(|| week.map(format_hhmm));
    let mut saved_breaks = use_signal(|| contract.break_per_weekday.map(break_text));
    let mut saved_payroll = use_signal(|| contract.payroll_number.clone().unwrap_or_default());
    use_unsaved("contract-week", move || {
        texts_changed(&texts.read()[..], &saved_texts.read()[..])
    });
    use_unsaved("contract-breaks", move || {
        texts_changed(&break_texts.read()[..], &saved_breaks.read()[..])
    });
    use_unsaved("contract-payroll", move || {
        text_changed(&payroll.read(), &saved_payroll.read())
    });
    let mut revealed = use_signal(|| false);
    let mut week_problem = use_signal(|| false);
    let mut break_problem = use_signal(|| false);
    let mut payroll_problem = use_signal(|| None::<String>);
    let mut saved = use_signal(|| None::<&'static str>);
    let message = use_signal(|| None::<String>);
    let total = parse_week(&texts.read()).map(|w| w.iter().sum::<u32>());
    rsx! {
        ErrorNotice { message }
        if can_view_all {
            div { class: "st-form",
                match (types.as_deref(), types_failed) {
                    (Some(_), _) => rsx! {
                        Field {
                            control_id: "contract-type",
                            label: fl!(LANGUAGE_LOADER, "contract-type-label"),
                            select {
                                id: "contract-type",
                                class: "st-input",
                                disabled: !can_manage || busy(),
                                onchange: move |e| {
                                    // Chosen and saved at once, like the role and the schools above.
                                    let picked = Uuid::parse_str(&e.value()).ok();
                                    saved.set(None);
                                    if !choice.write().pick(picked) {
                                        return;
                                    }
                                    busy.set(true);
                                    spawn(async move {
                                        match set_person_contract_type(person_id, picked).await {
                                            Ok(()) => {
                                                choice.write().saved_ok();
                                                saved.set(Some("type"));
                                            }
                                            Err(e) => {
                                                choice.write().refused();
                                                report_error(&e, message);
                                            }
                                        }
                                        busy.set(false);
                                    });
                                },
                                option {
                                    value: "",
                                    selected: choice.read().shown.is_none(),
                                    {fl!(LANGUAGE_LOADER, "contract-type-none")}
                                }
                                for t in options.iter() {
                                    option {
                                        key: "{t.id}",
                                        value: "{t.id}",
                                        selected: choice.read().shown == Some(t.id),
                                        {option_label(t)}
                                    }
                                }
                            }
                        }
                    },
                    (_, true) => rsx! {
                        p { class: "st-error", role: "alert",
                            Icon { kind: IconKind::Alert, size: 14 }
                            {fl!(LANGUAGE_LOADER, "contract-type-err-load")}
                        }
                    },
                    _ => rsx! { Skeleton { rows: 1 } },
                }
                if saved() == Some("type") {
                    span { class: "st-sub", role: "status", {fl!(LANGUAGE_LOADER, "hours-saved")} }
                }
            }
        }
        form {
            class: "st-form",
            novalidate: true,
            aria_label: fl!(LANGUAGE_LOADER, "contract-week"),
            onsubmit: move |e| {
                e.prevent_default();
                saved.set(None);
                let Some(minutes) = parse_week(&texts.read()) else {
                    week_problem.set(true);
                    return;
                };
                let Ok(breaks) = parse_breaks(&break_texts.read()) else {
                    break_problem.set(true);
                    return;
                };
                week_problem.set(false);
                break_problem.set(false);
                let typed = texts.read().clone();
                let typed_breaks = break_texts.read().clone();
                spawn(async move {
                    match set_contract(person_id, minutes, breaks).await {
                        Ok(()) => {
                            saved_texts.set(typed);
                            saved_breaks.set(typed_breaks);
                            saved.set(Some("contract"));
                        }
                        Err(e) => report_error(&e, message),
                    }
                });
            },
            div { class: "st-contract-grid",
                for index in 0..7usize {
                    div { key: "{index}", class: "st-field st-field-day",
                        label { r#for: "contract-day-{index}", {weekday_label(index)} }
                        input {
                            id: "contract-day-{index}",
                            class: "st-input",
                            r#type: "text",
                            inputmode: "numeric",
                            autocomplete: "off",
                            placeholder: "0:00",
                            disabled: !can_schedule,
                            aria_invalid: week_problem() && parse_hhmm(&texts.read()[index]).is_none() && !texts.read()[index].trim().is_empty(),
                            value: "{texts.read()[index]}",
                            oninput: move |e| texts.write()[index] = e.value(),
                            // `0830` reads as `8:30` once the field is left.
                            onblur: move |_| {
                                let tidy = tidy_hhmm(&texts.read()[index]);
                                texts.write()[index] = tidy;
                            },
                        }
                    }
                }
            }
            if week_problem() {
                span { class: "st-error", role: "alert",
                    Icon { kind: IconKind::Alert, size: 14 }
                    {fl!(LANGUAGE_LOADER, "contract-err-time")}
                }
            }
            p { class: "st-sub", id: "contract-break-hint", {fl!(LANGUAGE_LOADER, "contract-break-hint")} }
            div { class: "st-contract-grid",
                for index in 0..7usize {
                    div { key: "{index}", class: "st-field st-field-day",
                        label { r#for: "contract-break-{index}", {weekday_label(index)} }
                        input {
                            id: "contract-break-{index}",
                            class: "st-input",
                            r#type: "text",
                            inputmode: "numeric",
                            autocomplete: "off",
                            aria_label: fl!(LANGUAGE_LOADER, "contract-break-day", day = weekday_label(index)),
                            placeholder: fl!(LANGUAGE_LOADER, "contract-break-placeholder"),
                            disabled: !can_schedule,
                            aria_describedby: "contract-break-hint",
                            aria_invalid: break_problem() && parse_break(&break_texts.read()[index]).is_none() && !break_texts.read()[index].trim().is_empty(),
                            value: "{break_texts.read()[index]}",
                            oninput: move |e| break_texts.write()[index] = e.value(),
                            onblur: move |_| {
                                let tidy = tidy_break(&break_texts.read()[index]);
                                break_texts.write()[index] = tidy;
                            },
                        }
                    }
                }
            }
            if break_problem() {
                span { class: "st-error", role: "alert",
                    Icon { kind: IconKind::Alert, size: 14 }
                    {fl!(LANGUAGE_LOADER, "contract-err-break")}
                }
            }
            if let Some(total) = total {
                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "contract-total", time = format_duration(total))} }
            }
            div { class: "st-inline",
                button { class: "st-btn st-btn-tonal", r#type: "submit", disabled: !can_schedule, {fl!(LANGUAGE_LOADER, "contract-save")} }
                if saved() == Some("contract") {
                    span { class: "st-sub", role: "status", {fl!(LANGUAGE_LOADER, "hours-saved")} }
                }
            }
        }
        if can_view_all {
            form {
                class: "st-form",
                novalidate: true,
                onsubmit: move |e| {
                    e.prevent_default();
                    saved.set(None);
                    let Ok(number) = check_payroll_number(&payroll.read()) else {
                        payroll_problem.set(Some(fl!(LANGUAGE_LOADER, "contract-err-payroll")));
                        return;
                    };
                    payroll_problem.set(None);
                    let typed = payroll.read().clone();
                    spawn(async move {
                        let mut payroll_problem = payroll_problem;
                        match set_payroll_number(person_id, number).await {
                            Ok(()) => {
                                saved_payroll.set(typed);
                                saved.set(Some("payroll"));
                            }
                            Err(e) if error_code(&e) == Some(409) => {
                                payroll_problem.set(Some(fl!(LANGUAGE_LOADER, "contract-err-taken")));
                            }
                            Err(e) => report_error(&e, message),
                        }
                    });
                },
                Field {
                    control_id: "payroll-number",
                    label: fl!(LANGUAGE_LOADER, "contract-payroll"),
                    error: payroll_problem(),
                    div { class: "st-inline st-reveal",
                        input {
                            id: "payroll-number",
                            class: "st-input",
                            r#type: if revealed() { "text" } else { "password" },
                            autocomplete: "off",
                            spellcheck: "false",
                            disabled: !can_manage,
                            aria_invalid: payroll_problem().is_some(),
                            aria_describedby: payroll_problem().is_some().then(|| error_id("payroll-number")),
                            value: "{payroll}",
                            oninput: move |e| payroll.set(e.value()),
                        }
                        button {
                            class: "st-icon-btn",
                            r#type: "button",
                            aria_pressed: "{revealed}",
                            aria_label: if revealed() {
                                fl!(LANGUAGE_LOADER, "contract-hide")
                            } else {
                                fl!(LANGUAGE_LOADER, "contract-show")
                            },
                            onclick: move |_| revealed.set(!revealed()),
                            Icon {
                                kind: if revealed() { IconKind::EyeOff } else { IconKind::Eye },
                                size: 20,
                            }
                        }
                    }
                }
                div { class: "st-inline",
                    button { class: "st-btn st-btn-tonal", r#type: "submit", disabled: !can_manage, {fl!(LANGUAGE_LOADER, "contract-payroll-save")} }
                    if saved() == Some("payroll") {
                        span { class: "st-sub", role: "status", {fl!(LANGUAGE_LOADER, "hours-saved")} }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(values: [&str; 7]) -> [String; 7] {
        values.map(String::from)
    }

    #[test]
    fn a_week_of_times_becomes_minutes() {
        assert_eq!(
            parse_week(&texts(["7:36", "7:36", "3:48", "7:36", "7:36", "", "0:00"])),
            Some([456, 456, 228, 456, 456, 0, 0])
        );
    }

    #[test]
    fn one_wrong_day_refuses_the_week() {
        assert_eq!(parse_week(&texts(["7:36", "x", "", "", "", "", ""])), None);
        assert_eq!(parse_week(&texts(["", "", "", "", "", "", "24:01"])), None);
    }

    #[test]
    fn personal_breaks_are_optional_per_weekday() {
        assert_eq!(
            parse_breaks(&texts(["0:15", "", "0:00", "45", "", "10:00", "10"])),
            Ok([Some(15), None, Some(0), Some(45), None, Some(600), Some(10)])
        );
        assert_eq!(parse_breaks(&texts([""; 7])), Ok([None; 7]));
        assert_eq!(parse_breaks(&texts(["x", "", "", "", "", "", ""])), Err(()));
        assert_eq!(
            parse_breaks(&texts(["10:01", "", "", "", "", "", ""])),
            Err(())
        );
        assert_eq!(break_text(Some(30)), "0:30");
        assert_eq!(break_text(Some(0)), "0:00");
        assert_eq!(break_text(None), "");
    }

    fn dto(id: Uuid, label: &str, active: bool) -> ContractTypeDto {
        ContractTypeDto {
            id,
            code: label.to_lowercase(),
            label: label.to_string(),
            clocks: true,
            accrues_overtime: true,
            active,
        }
    }

    #[test]
    fn the_list_offers_active_types_and_the_persons_own_deactivated_one() {
        let (on, off, gone) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let all = [
            dto(on, "Aan", true),
            dto(off, "Uit", false),
            dto(gone, "Weg", false),
        ];
        let names = |current: Option<Uuid>| {
            options(&all, current)
                .iter()
                .map(|t| t.label.clone())
                .collect::<Vec<String>>()
        };
        assert_eq!(names(None), ["Aan"]);
        assert_eq!(names(Some(on)), ["Aan"]);
        assert_eq!(names(Some(off)), ["Aan", "Uit"]);
        assert_eq!(names(Some(gone)), ["Aan", "Weg"]);
        assert_eq!(option_label(&all[0]), "Aan");
        assert_eq!(option_label(&all[1]), "Uit (uitgeschakeld)");
    }

    #[test]
    fn the_select_follows_the_saved_type_not_its_own_last_pick() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut choice = TypeChoice::new(Some(a));
        assert_eq!((choice.saved, choice.shown), (Some(a), Some(a)));
        // Picking what is saved already saves nothing.
        assert!(!choice.pick(Some(a)));
        assert_eq!(choice.shown, Some(a));
        // Change, then change back: both are saved.
        assert!(choice.pick(Some(b)));
        choice.saved_ok();
        assert_eq!((choice.saved, choice.shown), (Some(b), Some(b)));
        assert!(choice.pick(Some(a)));
        choice.saved_ok();
        assert_eq!(choice.saved, Some(a));
        // A refused choice puts the select back; choosing it again saves again.
        assert!(choice.pick(Some(c)));
        choice.refused();
        assert_eq!((choice.saved, choice.shown), (Some(a), Some(a)));
        assert!(choice.pick(Some(c)));
        choice.saved_ok();
        // Clearing is a choice too.
        assert!(choice.pick(None));
        choice.saved_ok();
        assert_eq!(choice.saved, None);
        assert!(!choice.pick(None));
        let mut none = TypeChoice::new(None);
        assert!(!none.pick(None));
        assert!(none.pick(Some(a)));
    }

    #[test]
    fn a_payroll_number_is_trimmed_and_may_be_cleared() {
        assert_eq!(check_payroll_number(" P-100 "), Ok(Some("P-100".into())));
        assert_eq!(check_payroll_number("   "), Ok(None));
        assert_eq!(
            check_payroll_number(&"1".repeat(20)).map(|n| n.is_some()),
            Ok(true)
        );
        assert_eq!(check_payroll_number(&"1".repeat(21)), Err(()));
        assert_eq!(check_payroll_number("a\tb"), Err(()));
    }
}
