//! "Contracttypes" under Instellingen (admins): the kinds of contract a person can have
//! (lastenboek 6.7), for example contractueel, flexi-job or student. They are chosen per person
//! in the Contract block of the person panel.

use dioxus::prelude::*;
use domain::single_line_allowed;
use uuid::Uuid;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, error_code, report_error};
use super::icons::{Icon, IconKind};
use super::load::{Loaded, Skeleton, use_loaded};
use super::modal::{Modal, ModalSize};
use super::unsaved::{text_changed, use_unsaved};
use crate::api::hours::{
    ContractTypeDto, contract_types, create_contract_type, set_contract_type_active,
    update_contract_type,
};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// Longest code and label, in characters (the server refuses more).
const CODE_MAX_CHARS: usize = 20;
const LABEL_MAX_CHARS: usize = 60;

/// What is wrong with a typed contract type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TypeFormError {
    Code,
    Label,
}

/// The code and the label to submit, trimmed; `Err` says which one is not acceptable. The code
/// is what an export hands out, so only plain characters are allowed and the first is a letter
/// or digit. The label follows the character rule of free text (no invisible characters) and is
/// one line.
fn check_type_form(code: &str, label: &str) -> Result<(String, String), TypeFormError> {
    let code = code.trim();
    let mut chars = code.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    let length = code.chars().count();
    if length == 0 || length > CODE_MAX_CHARS || !plain {
        return Err(TypeFormError::Code);
    }
    let label = label.trim();
    let length = label.chars().count();
    if length == 0 || length > LABEL_MAX_CHARS || !single_line_allowed(label) {
        return Err(TypeFormError::Label);
    }
    Ok((code.to_string(), label.to_string()))
}

/// A contract type being written: `id` is `None` for one that is not saved yet.
#[derive(Clone, PartialEq, Debug)]
struct Draft {
    id: Option<Uuid>,
    code: String,
    label: String,
    /// Flags the form does not edit yet; they travel with the save unchanged.
    clocks: bool,
    accrues_overtime: bool,
}

impl Draft {
    fn new() -> Self {
        Self {
            id: None,
            code: String::new(),
            label: String::new(),
            clocks: true,
            accrues_overtime: true,
        }
    }
}

/// Switches a type on or off and reloads the list.
fn toggle(
    types: Loaded<Vec<ContractTypeDto>>,
    message: Signal<Option<String>>,
    id: Uuid,
    active: bool,
) {
    spawn(async move {
        match set_contract_type_active(id, active).await {
            Ok(_) => types.reload(),
            Err(e) => report_error(&e, message),
        }
    });
}

#[component]
pub fn ContractTypesSection() -> Element {
    let types = use_loaded(contract_types);
    let mut editing = use_signal(|| None::<Draft>);
    let message = use_signal(|| None::<String>);
    let Some(list) = types.get() else {
        return if types.failed() {
            rsx! { p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} } }
        } else {
            rsx! { Skeleton { rows: 3 } }
        };
    };
    rsx! {
        h2 { {fl!(LANGUAGE_LOADER, "contract-type-title")} }
        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "contract-type-intro")} }
        ErrorNotice { message }
        div { class: "st-inline",
            button {
                class: "st-btn",
                r#type: "button",
                onclick: move |_| editing.set(Some(Draft::new())),
                Icon { kind: IconKind::Plus }
                {fl!(LANGUAGE_LOADER, "contract-type-add")}
            }
        }
        if let Some(current) = editing() {
            TypeForm {
                key: "{current.id:?}",
                draft: current,
                on_saved: move |_| {
                    spawn(async move {
                        types.refresh(contract_types()).await;
                        editing.set(None);
                    });
                },
                on_cancel: move |_| editing.set(None),
            }
        }
        if list.is_empty() {
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "contract-type-empty")} }
        } else {
            ul { class: "st-list st-card",
                for t in list {
                    {
                        let (id, active) = (t.id, t.active);
                        let source = t.clone();
                        let label = t.label.clone();
                        rsx! {
                            li {
                                key: "{t.id}",
                                class: if active { "st-row" } else { "st-row st-row-inactive" },
                                div { class: "st-row-name",
                                    "{t.label}"
                                    span { class: "st-sub st-mono", "{t.code}" }
                                }
                                div { class: "st-row-chips",
                                    if active {
                                        span { class: "st-chip st-chip-ok", {fl!(LANGUAGE_LOADER, "contract-type-active")} }
                                    } else {
                                        span { class: "st-chip st-chip-warn", {fl!(LANGUAGE_LOADER, "contract-type-inactive")} }
                                    }
                                }
                                div { class: "st-row-actions",
                                    button {
                                        class: "st-btn st-btn-tonal",
                                        r#type: "button",
                                        aria_label: format!("{}: {label}", fl!(LANGUAGE_LOADER, "contract-type-edit")),
                                        onclick: move |_| {
                                            editing.set(Some(Draft {
                                                id: Some(source.id),
                                                code: source.code.clone(),
                                                label: source.label.clone(),
                                                clocks: source.clocks,
                                                accrues_overtime: source.accrues_overtime,
                                            }));
                                        },
                                        {fl!(LANGUAGE_LOADER, "contract-type-edit")}
                                    }
                                    if active {
                                        button {
                                            class: "st-btn st-btn-ghost",
                                            r#type: "button",
                                            onclick: move |_| toggle(types, message, id, false),
                                            {fl!(LANGUAGE_LOADER, "contract-type-deactivate")}
                                        }
                                    } else {
                                        button {
                                            class: "st-btn st-btn-tonal",
                                            r#type: "button",
                                            onclick: move |_| toggle(types, message, id, true),
                                            {fl!(LANGUAGE_LOADER, "contract-type-activate")}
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
}

/// Code and label of a contract type. The server checks both again and answers 409 when the
/// code exists already.
#[component]
fn TypeForm(draft: Draft, on_saved: EventHandler<()>, on_cancel: EventHandler<()>) -> Element {
    let id = draft.id;
    let (clocks, accrues_overtime) = (draft.clocks, draft.accrues_overtime);
    let mut code = use_signal(|| draft.code.clone());
    let mut label = use_signal(|| draft.label.clone());
    let saved_code = draft.code.clone();
    let saved_label = draft.label.clone();
    use_unsaved("contract-type-form", move || {
        text_changed(&code.read(), &saved_code) || text_changed(&label.read(), &saved_label)
    });
    let mut problem = use_signal(|| None::<TypeFormError>);
    let mut taken = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let message = use_signal(|| None::<String>);
    let title = if id.is_some() {
        fl!(LANGUAGE_LOADER, "contract-type-edit-title")
    } else {
        fl!(LANGUAGE_LOADER, "contract-type-new-title")
    };
    let code_problem = problem() == Some(TypeFormError::Code);
    let code_error = if taken() {
        Some(fl!(LANGUAGE_LOADER, "contract-type-err-taken"))
    } else {
        code_problem.then(|| fl!(LANGUAGE_LOADER, "contract-type-err-code"))
    };
    let name_problem = problem() == Some(TypeFormError::Label);
    let code_invalid = code_error.is_some();
    rsx! {
        Modal {
            title,
            size: ModalSize::Small,
            on_close: on_cancel,
            footer: rsx! {
                button {
                    class: "st-btn",
                    r#type: "submit",
                    form: "contract-type-form",
                    disabled: busy(),
                    {fl!(LANGUAGE_LOADER, "contract-type-save")}
                }
            },
            form {
                id: "contract-type-form",
                class: "st-form",
                novalidate: true,
                onsubmit: move |e| {
                    e.prevent_default();
                    let (code, label) = match check_type_form(&code.read(), &label.read()) {
                        Ok(checked) => checked,
                        Err(found) => {
                            problem.set(Some(found));
                            return;
                        }
                    };
                    problem.set(None);
                    taken.set(false);
                    busy.set(true);
                    spawn(async move {
                        let mut message = message;
                        message.set(None);
                        let saved = match id {
                            None => create_contract_type(code, label, clocks, accrues_overtime).await.map(|_| ()),
                            Some(id) => update_contract_type(id, code, label, clocks, accrues_overtime).await.map(|_| ()),
                        };
                        match saved {
                            Ok(()) => on_saved.call(()),
                            // The code exists already, also when only the case differs.
                            Err(e) if error_code(&e) == Some(409) => taken.set(true),
                            Err(e) => report_error(&e, message),
                        }
                        busy.set(false);
                    });
                },
                ErrorNotice { message }
                Field {
                    control_id: "contract-type-code",
                    label: fl!(LANGUAGE_LOADER, "contract-type-code"),
                    error: code_error.clone(),
                    input {
                        id: "contract-type-code",
                        autofocus: true,
                        class: "st-input st-mono",
                        r#type: "text",
                        autocomplete: "off",
                        spellcheck: "false",
                        placeholder: fl!(LANGUAGE_LOADER, "contract-type-code-placeholder"),
                        value: "{code}",
                        aria_invalid: code_invalid,
                        aria_describedby: code_error.is_some().then(|| error_id("contract-type-code")),
                        oninput: move |e| {
                            taken.set(false);
                            code.set(e.value());
                        },
                    }
                }
                Field {
                    control_id: "contract-type-name",
                    label: fl!(LANGUAGE_LOADER, "contract-type-name"),
                    error: name_problem.then(|| fl!(LANGUAGE_LOADER, "contract-type-err-name")),
                    input {
                        id: "contract-type-name",
                        class: "st-input",
                        r#type: "text",
                        autocomplete: "off",
                        value: "{label}",
                        aria_invalid: name_problem,
                        aria_describedby: name_problem.then(|| error_id("contract-type-name")),
                        oninput: move |e| label.set(e.value()),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_short_and_plain_a_name_is_short() {
        assert_eq!(
            check_type_form(" Contractueel-26 ", "  Contractueel  "),
            Ok(("Contractueel-26".into(), "Contractueel".into()))
        );
        assert_eq!(check_type_form(&"a".repeat(20), "x").unwrap().0.len(), 20);
        // The first character is a letter or digit; the rest may also be `_` or `-`.
        assert_eq!(check_type_form("A-1", "x").unwrap().0, "A-1");
        for bad in ["", "   ", "-1", "_x", "met spatie", "bevé", "a.b", "a\nb"] {
            assert_eq!(
                check_type_form(bad, "x").unwrap_err(),
                TypeFormError::Code,
                "{bad:?}"
            );
        }
        assert_eq!(
            check_type_form(&"1".repeat(21), "x").unwrap_err(),
            TypeFormError::Code
        );
        assert_eq!(check_type_form("ok", "café").unwrap().1, "café");
        for bad in [
            "",
            "  ",
            "a\tb",
            "a\nb",
            "a\r\nb",
            "abc\u{200B}",
            "abc\u{202E}def",
            "abc\u{00AD}def",
            "abc\u{3164}",
        ] {
            assert_eq!(
                check_type_form("ok", bad).unwrap_err(),
                TypeFormError::Label,
                "{bad:?}"
            );
        }
        assert_eq!(
            check_type_form("ok", &"x".repeat(61)).unwrap_err(),
            TypeFormError::Label
        );
        assert!(check_type_form("ok", &"x".repeat(60)).is_ok());
    }
}
