//! "Sturingsgroepen" under Instellingen (admins): which school the hours of a day belong to for
//! the payroll processing, for example the code of the social secretariat. They are chosen per
//! person in the "Sturingsgroepen" block of the person panel. Separate from the cost centre of a
//! school, which belongs to a place.

use dioxus::prelude::*;
use domain::{STEERING_NAME_MAX_CHARS, single_line_allowed, steering_code};
use uuid::Uuid;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, conflict_of, report_error};
use super::icons::{Icon, IconKind};
use super::load::{Loaded, Skeleton, use_loaded};
use super::modal::{Modal, ModalSize};
use super::people::Confirmable;
use super::unsaved::{text_changed, use_unsaved};
use crate::api::steering_groups::{
    SteeringGroupDto, SteeringGroupFormDto, delete_steering_group, list_steering_groups,
    save_steering_group, set_steering_group_active,
};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// What is wrong with a typed steering group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GroupFormError {
    Code,
    Name,
}

/// The code and the name to submit, trimmed; `Err` says which one is not acceptable (the rule of
/// the code is `domain::steering_code`). The name follows the character rule of free text (no
/// invisible characters) and is one line.
fn check_group_form(code: &str, name: &str) -> Result<(String, String), GroupFormError> {
    let code = steering_code(code).ok_or(GroupFormError::Code)?;
    let name = name.trim();
    let length = name.chars().count();
    if length == 0 || length > STEERING_NAME_MAX_CHARS || !single_line_allowed(name) {
        return Err(GroupFormError::Name);
    }
    Ok((code, name.to_string()))
}

/// A steering group being written: `id` is `None` for one that is not saved yet.
#[derive(Clone, PartialEq, Debug)]
struct Draft {
    id: Option<Uuid>,
    code: String,
    name: String,
}

/// Switches a group on or off and reloads the list.
fn toggle(
    groups: Loaded<Vec<SteeringGroupDto>>,
    message: Signal<Option<String>>,
    id: Uuid,
    active: bool,
) {
    spawn(async move {
        match set_steering_group_active(id, active).await {
            Ok(_) => groups.reload(),
            Err(e) => report_error(&e, message),
        }
    });
}

#[component]
pub fn SteeringGroupsSection() -> Element {
    let groups = use_loaded(list_steering_groups);
    let mut editing = use_signal(|| None::<Draft>);
    let mut asking = use_signal(|| None::<Uuid>);
    let message = use_signal(|| None::<String>);
    let Some(list) = groups.get() else {
        return if groups.failed() {
            rsx! { p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} } }
        } else {
            rsx! { Skeleton { rows: 3 } }
        };
    };
    let editing_in_use = editing()
        .and_then(|d| d.id)
        .is_some_and(|id| list.iter().any(|g| g.id == id && g.in_use));
    rsx! {
        h2 { {fl!(LANGUAGE_LOADER, "steering-title")} }
        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "steering-intro")} }
        ErrorNotice { message }
        div { class: "st-inline",
            button {
                class: "st-btn",
                r#type: "button",
                onclick: move |_| {
                    editing.set(Some(Draft {
                        id: None,
                        code: String::new(),
                        name: String::new(),
                    }));
                },
                Icon { kind: IconKind::Plus }
                {fl!(LANGUAGE_LOADER, "steering-add")}
            }
        }
        if let Some(current) = editing() {
            GroupForm {
                key: "{current.id:?}",
                draft: current,
                in_use: editing_in_use,
                on_saved: move |_| {
                    spawn(async move {
                        groups.refresh(list_steering_groups()).await;
                        editing.set(None);
                    });
                },
                on_cancel: move |_| editing.set(None),
            }
        }
        if list.is_empty() {
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "steering-empty")} }
        } else {
            ul { class: "st-list st-card",
                for g in list {
                    {
                        let (id, active, in_use) = (g.id, g.active, g.in_use);
                        let source = g.clone();
                        let name = g.name.clone();
                        rsx! {
                            li {
                                key: "{g.id}",
                                class: if active { "st-row" } else { "st-row st-row-inactive" },
                                div { class: "st-row-name",
                                    "{g.name}"
                                    span { class: "st-sub st-mono", "{g.code}" }
                                    if in_use {
                                        span { class: "st-sub", {fl!(LANGUAGE_LOADER, "steering-in-use")} }
                                    }
                                }
                                div { class: "st-row-chips",
                                    if active {
                                        span { class: "st-chip st-chip-ok", {fl!(LANGUAGE_LOADER, "steering-active")} }
                                    } else {
                                        span { class: "st-chip st-chip-warn", {fl!(LANGUAGE_LOADER, "steering-inactive")} }
                                    }
                                }
                                div { class: "st-row-actions",
                                    button {
                                        class: "st-btn st-btn-tonal",
                                        r#type: "button",
                                        aria_label: format!("{}: {name}", fl!(LANGUAGE_LOADER, "steering-edit")),
                                        onclick: move |_| {
                                            editing.set(Some(Draft {
                                                id: Some(source.id),
                                                code: source.code.clone(),
                                                name: source.name.clone(),
                                            }));
                                        },
                                        {fl!(LANGUAGE_LOADER, "steering-edit")}
                                    }
                                    if active {
                                        button {
                                            class: "st-btn st-btn-ghost",
                                            r#type: "button",
                                            onclick: move |_| toggle(groups, message, id, false),
                                            {fl!(LANGUAGE_LOADER, "steering-deactivate")}
                                        }
                                    } else {
                                        button {
                                            class: "st-btn st-btn-tonal",
                                            r#type: "button",
                                            onclick: move |_| toggle(groups, message, id, true),
                                            {fl!(LANGUAGE_LOADER, "steering-activate")}
                                        }
                                    }
                                    // Only a group nobody has can go; otherwise it is switched off.
                                    if !in_use {
                                        Confirmable {
                                            label: fl!(LANGUAGE_LOADER, "steering-delete"),
                                            asking: asking() == Some(id),
                                            on_ask: move |_| asking.set(Some(id)),
                                            on_cancel: move |_| asking.set(None),
                                            on_confirm: move |_| {
                                                asking.set(None);
                                                spawn(async move {
                                                    match delete_steering_group(id).await {
                                                        Ok(()) => groups.reload(),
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
}

/// Code and name of a steering group. The server checks both again and answers 409 when the code
/// or the name exists already, or when the code of a group in use changes.
#[component]
fn GroupForm(
    draft: Draft,
    in_use: bool,
    on_saved: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    let id = draft.id;
    let mut code = use_signal(|| draft.code.clone());
    let mut name = use_signal(|| draft.name.clone());
    let saved_code = draft.code.clone();
    let saved_name = draft.name.clone();
    use_unsaved("steering-group-form", move || {
        text_changed(&code.read(), &saved_code) || text_changed(&name.read(), &saved_name)
    });
    let mut problem = use_signal(|| None::<GroupFormError>);
    let mut conflict = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let message = use_signal(|| None::<String>);
    let title = if id.is_some() {
        fl!(LANGUAGE_LOADER, "steering-edit-title")
    } else {
        fl!(LANGUAGE_LOADER, "steering-new-title")
    };
    let code_error = match (conflict().as_deref(), problem()) {
        (Some("code"), _) => Some(fl!(LANGUAGE_LOADER, "steering-err-code-taken")),
        (Some("code_in_use"), _) => Some(fl!(LANGUAGE_LOADER, "steering-err-code-in-use")),
        (_, Some(GroupFormError::Code)) => Some(fl!(LANGUAGE_LOADER, "steering-err-code")),
        _ => None,
    };
    let name_error = match (conflict().as_deref(), problem()) {
        (Some("name"), _) => Some(fl!(LANGUAGE_LOADER, "steering-err-name-taken")),
        (_, Some(GroupFormError::Name)) => Some(fl!(LANGUAGE_LOADER, "steering-err-name")),
        _ => None,
    };
    let (code_invalid, name_invalid) = (code_error.is_some(), name_error.is_some());
    rsx! {
        Modal {
            title,
            size: ModalSize::Small,
            on_close: on_cancel,
            footer: rsx! {
                button {
                    class: "st-btn",
                    r#type: "submit",
                    form: "steering-form",
                    disabled: busy(),
                    {fl!(LANGUAGE_LOADER, "steering-save")}
                }
            },
            form {
                id: "steering-form",
                class: "st-form",
                novalidate: true,
                onsubmit: move |e| {
                    e.prevent_default();
                    let (code, name) = match check_group_form(&code.read(), &name.read()) {
                        Ok(checked) => checked,
                        Err(found) => {
                            problem.set(Some(found));
                            return;
                        }
                    };
                    problem.set(None);
                    conflict.set(None);
                    busy.set(true);
                    spawn(async move {
                        let mut message = message;
                        message.set(None);
                        let form = SteeringGroupFormDto { id, code, name };
                        match save_steering_group(form).await {
                            Ok(_) => on_saved.call(()),
                            Err(e) => match conflict_of(&e) {
                                Some(what) => conflict.set(Some(what.to_string())),
                                None => report_error(&e, message),
                            },
                        }
                        busy.set(false);
                    });
                },
                ErrorNotice { message }
                Field {
                    control_id: "steering-code",
                    label: fl!(LANGUAGE_LOADER, "steering-code"),
                    error: code_error.clone(),
                    input {
                        id: "steering-code",
                        autofocus: true,
                        class: "st-input st-mono",
                        r#type: "text",
                        autocomplete: "off",
                        spellcheck: "false",
                        value: "{code}",
                        aria_invalid: code_invalid,
                        aria_describedby: code_error.is_some().then(|| error_id("steering-code")),
                        oninput: move |e| {
                            conflict.set(None);
                            code.set(e.value());
                        },
                    }
                    p { class: "st-sub",
                        if in_use {
                            {fl!(LANGUAGE_LOADER, "steering-in-use")}
                        } else {
                            {fl!(LANGUAGE_LOADER, "steering-code-hint")}
                        }
                    }
                }
                Field {
                    control_id: "steering-name",
                    label: fl!(LANGUAGE_LOADER, "steering-name"),
                    error: name_error.clone(),
                    input {
                        id: "steering-name",
                        class: "st-input",
                        r#type: "text",
                        autocomplete: "off",
                        value: "{name}",
                        aria_invalid: name_invalid,
                        aria_describedby: name_error.is_some().then(|| error_id("steering-name")),
                        oninput: move |e| {
                            conflict.set(None);
                            name.set(e.value());
                        },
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
            check_group_form(" 1234 ", "  Basisschool Noord  "),
            Ok(("1234".into(), "Basisschool Noord".into()))
        );
        assert_eq!(check_group_form("ab-12", "x").unwrap().0, "ab-12");
        assert!(check_group_form(&"1".repeat(20), "x").is_ok());
        for bad in ["", "   ", "-1", "12 a", "12_a", "bevé", "a.b", "a\nb"] {
            assert_eq!(
                check_group_form(bad, "x").unwrap_err(),
                GroupFormError::Code,
                "{bad:?}"
            );
        }
        assert_eq!(
            check_group_form(&"1".repeat(21), "x").unwrap_err(),
            GroupFormError::Code
        );
        for bad in ["", "  ", "a\tb", "a\nb", "abc\u{200B}", "abc\u{202E}def"] {
            assert_eq!(
                check_group_form("1", bad).unwrap_err(),
                GroupFormError::Name,
                "{bad:?}"
            );
        }
        assert!(check_group_form("1", &"x".repeat(100)).is_ok());
        assert_eq!(
            check_group_form("1", &"x".repeat(101)).unwrap_err(),
            GroupFormError::Name
        );
    }
}
