//! "Verantwoordelijke van sturingsgroepen" of the person panel: the steering groups a manager
//! checks the days of, on every site. Only HR and admins see and change it, and only for a
//! manager. Adding a group is saved at once; taking one away is asked about first.

use dioxus::prelude::*;
use uuid::Uuid;

use super::flow::{ErrorNotice, conflict_of, report_error};
use super::load::{Skeleton, use_loaded_quiet};
use super::map::toggle_site as toggle_group;
use super::people::{ConfirmBar, FilterChip};
use crate::api::staff::{
    SteeringGroupOption, person_managed_steering_groups, set_managed_steering_groups,
};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// `1234 · Basisschool Noord`.
fn group_text(group: &SteeringGroupOption) -> String {
    format!("{} · {}", group.code, group.name)
}

/// The groups to offer: the active ones and those the person has already, also when deactivated
/// since (they can still be taken away), by code.
fn offered(
    active: &[SteeringGroupOption],
    managed: &[SteeringGroupOption],
) -> Vec<SteeringGroupOption> {
    let mut all = active.to_vec();
    all.extend(
        managed
            .iter()
            .filter(|g| !active.iter().any(|a| a.id == g.id))
            .cloned(),
    );
    all.sort_by_cached_key(|g| (g.code.to_lowercase(), g.id));
    all
}

/// `person_id`'s steering groups as manager. `groups` are the active ones to choose from.
#[component]
pub fn ManagedGroupsSection(
    person_id: Uuid,
    name: String,
    groups: Vec<SteeringGroupOption>,
) -> Element {
    let loaded = use_loaded_quiet(move || person_managed_steering_groups(person_id));
    let mut pending = use_signal(|| None::<Uuid>);
    let message = use_signal(|| None::<String>);
    rsx! {
        section { class: "st-panel-section",
            h3 { {fl!(LANGUAGE_LOADER, "steering-managed-title")} }
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "steering-managed-hint")} }
            ErrorNotice { message }
            match loaded.get() {
                Some(managed) => {
                    let ids: Vec<Uuid> = managed.iter().map(|g| g.id).collect();
                    let choices = offered(&groups, &managed);
                    let removing = pending().and_then(|id| choices.iter().find(|g| g.id == id).cloned());
                    let save = move |next: Vec<Uuid>| {
                        spawn(async move {
                            let mut message = message;
                            message.set(None);
                            match set_managed_steering_groups(person_id, next).await {
                                Ok(()) => loaded.reload(),
                                Err(e) if conflict_of(&e) == Some("inactive") => {
                                    message.set(Some(fl!(LANGUAGE_LOADER, "steering-managed-err-inactive")));
                                }
                                Err(e) => report_error(&e, message),
                            }
                        });
                    };
                    rsx! {
                        if choices.is_empty() {
                            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "steering-managed-empty")} }
                        }
                        div { class: "st-chips", role: "group", aria_label: fl!(LANGUAGE_LOADER, "steering-managed-title"),
                            for group in choices.iter() {
                                FilterChip {
                                    key: "{group.id}",
                                    label: group_text(group),
                                    active: ids.contains(&group.id),
                                    on_click: {
                                        let (id, ids) = (group.id, ids.clone());
                                        move |_| {
                                            if ids.contains(&id) {
                                                pending.set(Some(id));
                                            } else {
                                                pending.set(None);
                                                save(toggle_group(&ids, id, true));
                                            }
                                        }
                                    },
                                }
                            }
                        }
                        if let Some(group) = removing {
                            ConfirmBar {
                                text: fl!(
                                    LANGUAGE_LOADER,
                                    "steering-managed-remove",
                                    name = name.as_str(),
                                    group = group_text(&group)
                                ),
                                on_cancel: move |_| pending.set(None),
                                on_confirm: {
                                    let ids = ids.clone();
                                    move |_| {
                                        pending.set(None);
                                        save(toggle_group(&ids, group.id, false));
                                    }
                                },
                            }
                        }
                    }
                }
                None if loaded.failed() => rsx! {
                    p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                },
                None => rsx! { Skeleton { rows: 2 } },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(n: u128, code: &str) -> SteeringGroupOption {
        SteeringGroupOption {
            id: Uuid::from_u128(n),
            code: code.to_string(),
            name: format!("Groep {n}"),
        }
    }

    #[test]
    fn a_group_reads_as_code_and_name() {
        assert_eq!(group_text(&group(1, "1234")), "1234 · Groep 1");
    }

    #[test]
    fn the_offer_is_the_active_groups_and_the_ones_the_person_has_by_code() {
        let active = [group(1, "2000"), group(2, "1000")];
        let managed = [group(2, "1000"), group(3, "0500")];
        let ids: Vec<Uuid> = offered(&active, &managed).iter().map(|g| g.id).collect();
        assert_eq!(
            ids,
            [Uuid::from_u128(3), Uuid::from_u128(2), Uuid::from_u128(1)]
        );
    }
}
