//! "Groepen" under Instellingen > Vestigingen (admins): groups of sites, for example the campuses
//! of one school or a region. A site is put in a group in the site editor; a group can only be
//! deleted when it has no sites.

use dioxus::prelude::*;
use domain::single_line_allowed;
use uuid::Uuid;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, error_code, report_error};
use super::icons::{Icon, IconKind};
use super::modal::{Modal, ModalSize};
use super::people::Confirmable;
use super::sites::MAX_COST_CENTRE_CHARS;
use super::unsaved::{text_changed, use_unsaved};
use crate::api::staff::{SiteGroupDto, SiteGroupFormDto, delete_site_group, save_site_group};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// Longest name, in characters (the server refuses more).
const NAME_MAX_CHARS: usize = 100;

/// What is wrong with a typed group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GroupFormError {
    Name,
    CostCentre,
}

/// The name and the cost centre to submit, trimmed; a blank cost centre means none. `Err` says
/// which input is not acceptable.
fn check_group_form(
    name: &str,
    cost_centre: &str,
) -> Result<(String, Option<String>), GroupFormError> {
    let name = name.trim();
    let length = name.chars().count();
    if length == 0 || length > NAME_MAX_CHARS || !single_line_allowed(name) {
        return Err(GroupFormError::Name);
    }
    let cost_centre = cost_centre.trim();
    if cost_centre.chars().count() > MAX_COST_CENTRE_CHARS
        || cost_centre.chars().any(char::is_control)
    {
        return Err(GroupFormError::CostCentre);
    }
    Ok((
        name.to_string(),
        (!cost_centre.is_empty()).then(|| cost_centre.to_string()),
    ))
}

/// A group being written: `id` is `None` for one that is not saved yet.
#[derive(Clone, PartialEq, Debug)]
struct Draft {
    id: Option<Uuid>,
    name: String,
    cost_centre: String,
}

/// The names of the sites of `group`, in the order of `site_names` (sorted by name).
fn member_names(group: &SiteGroupDto, site_names: &[(Uuid, String)]) -> Vec<String> {
    site_names
        .iter()
        .filter(|(id, _)| group.site_ids.contains(id))
        .map(|(_, name)| name.clone())
        .collect()
}

/// The groups with their sites, and the forms to add, rename and delete one. `on_changed` runs
/// after every change, so the page loads the groups again.
#[component]
pub fn GroupsSection(
    groups: Vec<SiteGroupDto>,
    site_names: Vec<(Uuid, String)>,
    on_changed: EventHandler<()>,
) -> Element {
    let mut editing = use_signal(|| None::<Draft>);
    let mut asking = use_signal(|| None::<Uuid>);
    let message = use_signal(|| None::<String>);
    rsx! {
        h2 { {fl!(LANGUAGE_LOADER, "groups-title")} }
        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "groups-intro")} }
        ErrorNotice { message }
        div { class: "st-inline",
            button {
                class: "st-btn",
                r#type: "button",
                onclick: move |_| {
                    let mut message = message;
                    message.set(None);
                    editing.set(Some(Draft { id: None, name: String::new(), cost_centre: String::new() }));
                },
                Icon { kind: IconKind::Plus }
                {fl!(LANGUAGE_LOADER, "groups-add")}
            }
        }
        if let Some(current) = editing() {
            GroupForm {
                key: "{current.id:?}",
                draft: current,
                on_saved: move |_| {
                    editing.set(None);
                    on_changed.call(());
                },
                on_cancel: move |_| editing.set(None),
            }
        }
        if groups.is_empty() {
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "groups-empty")} }
        } else {
            ul { class: "st-list st-card",
                for group in groups.iter() {
                    {
                        let id = group.id;
                        let has_sites = !group.site_ids.is_empty();
                        let source = group.clone();
                        let name = group.name.clone();
                        let members = member_names(group, &site_names);
                        rsx! {
                            li { key: "{id}", class: "st-row",
                                div { class: "st-row-name",
                                    "{group.name}"
                                    if let Some(cost_centre) = &group.cost_centre {
                                        span { class: "st-sub st-mono", "{cost_centre}" }
                                    }
                                    span { class: "st-sub",
                                        if members.is_empty() {
                                            {fl!(LANGUAGE_LOADER, "groups-no-sites")}
                                        } else {
                                            {members.join(", ")}
                                        }
                                    }
                                }
                                div { class: "st-row-actions",
                                    button {
                                        class: "st-btn st-btn-tonal",
                                        r#type: "button",
                                        aria_label: format!("{}: {name}", fl!(LANGUAGE_LOADER, "sites-edit")),
                                        onclick: move |_| {
                                            let mut message = message;
                                            message.set(None);
                                            editing.set(Some(Draft {
                                                id: Some(source.id),
                                                name: source.name.clone(),
                                                cost_centre: source.cost_centre.clone().unwrap_or_default(),
                                            }));
                                        },
                                        {fl!(LANGUAGE_LOADER, "sites-edit")}
                                    }
                                    Confirmable {
                                        label: fl!(LANGUAGE_LOADER, "groups-delete"),
                                        asking: asking() == Some(id),
                                        on_ask: move |_| {
                                            let mut message = message;
                                            if has_sites {
                                                message.set(Some(fl!(LANGUAGE_LOADER, "groups-err-not-empty")));
                                            } else {
                                                message.set(None);
                                                asking.set(Some(id));
                                            }
                                        },
                                        on_cancel: move |_| asking.set(None),
                                        on_confirm: move |_| {
                                            asking.set(None);
                                            spawn(async move {
                                                let mut message = message;
                                                match delete_site_group(id).await {
                                                    Ok(()) => on_changed.call(()),
                                                    Err(e) if error_code(&e) == Some(409) => {
                                                        message.set(Some(fl!(LANGUAGE_LOADER, "groups-err-not-empty")));
                                                    }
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

/// Name and cost centre of a group. The server checks both again and answers 409 when the name
/// exists already.
#[component]
fn GroupForm(draft: Draft, on_saved: EventHandler<()>, on_cancel: EventHandler<()>) -> Element {
    let id = draft.id;
    let mut name = use_signal(|| draft.name.clone());
    let mut cost_centre = use_signal(|| draft.cost_centre.clone());
    let saved_name = draft.name.clone();
    let saved_cost_centre = draft.cost_centre.clone();
    use_unsaved("group-form", move || {
        text_changed(&name.read(), &saved_name)
            || text_changed(&cost_centre.read(), &saved_cost_centre)
    });
    let mut problem = use_signal(|| None::<GroupFormError>);
    let mut taken = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let message = use_signal(|| None::<String>);
    let title = if id.is_some() {
        fl!(LANGUAGE_LOADER, "groups-edit-title")
    } else {
        fl!(LANGUAGE_LOADER, "groups-new-title")
    };
    let name_error = if taken() {
        Some(fl!(LANGUAGE_LOADER, "groups-err-taken"))
    } else {
        (problem() == Some(GroupFormError::Name)).then(|| fl!(LANGUAGE_LOADER, "groups-err-name"))
    };
    let cost_problem = problem() == Some(GroupFormError::CostCentre);
    let name_invalid = name_error.is_some();
    rsx! {
        Modal {
            title,
            size: ModalSize::Small,
            on_close: on_cancel,
            footer: rsx! {
                button {
                    class: "st-btn",
                    r#type: "submit",
                    form: "group-form",
                    disabled: busy(),
                    {fl!(LANGUAGE_LOADER, "sites-form-save")}
                }
            },
            form {
                id: "group-form",
                class: "st-form",
                novalidate: true,
                onsubmit: move |e| {
                    e.prevent_default();
                    let (typed_name, typed_cost_centre) =
                        match check_group_form(&name.read(), &cost_centre.read()) {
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
                        let form = SiteGroupFormDto {
                            id,
                            name: typed_name,
                            cost_centre: typed_cost_centre,
                        };
                        match save_site_group(form).await {
                            Ok(_) => on_saved.call(()),
                            // The name exists already, also when only the case differs.
                            Err(e) if error_code(&e) == Some(409) => taken.set(true),
                            Err(e) => report_error(&e, message),
                        }
                        busy.set(false);
                    });
                },
                ErrorNotice { message }
                Field {
                    control_id: "group-name",
                    label: fl!(LANGUAGE_LOADER, "sites-form-name"),
                    error: name_error.clone(),
                    input {
                        id: "group-name",
                        autofocus: true,
                        class: "st-input",
                        r#type: "text",
                        autocomplete: "off",
                        value: "{name}",
                        aria_invalid: name_invalid,
                        aria_describedby: name_error.is_some().then(|| error_id("group-name")),
                        oninput: move |e| {
                            taken.set(false);
                            name.set(e.value());
                        },
                    }
                }
                Field {
                    control_id: "group-cost-centre",
                    label: fl!(LANGUAGE_LOADER, "groups-cost-centre"),
                    error: cost_problem.then(|| fl!(LANGUAGE_LOADER, "sites-err-cost-centre")),
                    input {
                        id: "group-cost-centre",
                        class: "st-input",
                        r#type: "text",
                        autocomplete: "off",
                        value: "{cost_centre}",
                        aria_invalid: cost_problem,
                        aria_describedby: cost_problem.then(|| error_id("group-cost-centre")),
                        oninput: move |e| cost_centre.set(e.value()),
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
    fn a_group_needs_a_short_name_and_may_have_a_short_cost_centre() {
        assert_eq!(
            check_group_form("  Scholengroep Voorbeeld ", " KP-1 "),
            Ok(("Scholengroep Voorbeeld".into(), Some("KP-1".into())))
        );
        assert_eq!(check_group_form("Regio", "  "), Ok(("Regio".into(), None)));
        assert!(check_group_form(&"x".repeat(100), "").is_ok());
        for bad in ["", "   ", "a\tb", "abc\u{200B}"] {
            assert_eq!(
                check_group_form(bad, ""),
                Err(GroupFormError::Name),
                "{bad:?}"
            );
        }
        assert_eq!(
            check_group_form(&"x".repeat(101), ""),
            Err(GroupFormError::Name)
        );
        assert!(check_group_form("Regio", &"x".repeat(50)).is_ok());
        for bad in ["x".repeat(51), "a\tb".to_string()] {
            assert_eq!(
                check_group_form("Regio", &bad),
                Err(GroupFormError::CostCentre)
            );
        }
    }

    #[test]
    fn the_members_of_a_group_keep_the_order_of_the_sites() {
        let names = vec![
            (Uuid::from_u128(1), "Campus Noord".to_string()),
            (Uuid::from_u128(2), "Campus Zuid".to_string()),
            (Uuid::from_u128(3), "Basisschool Voorbeeld".to_string()),
        ];
        let group = SiteGroupDto {
            id: Uuid::from_u128(9),
            name: "Groep".into(),
            cost_centre: None,
            site_ids: vec![Uuid::from_u128(3), Uuid::from_u128(1)],
        };
        assert_eq!(
            member_names(&group, &names),
            vec![
                "Campus Noord".to_string(),
                "Basisschool Voorbeeld".to_string()
            ]
        );
    }
}
