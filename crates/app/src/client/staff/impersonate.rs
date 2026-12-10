//! "Meekijken als ..." in a person's panel on Mensen: an admin looks along as an employee or
//! manager (view-only) after giving a reason and confirming with their passkey. The server
//! decides who may be looked along as; this only hides the button where it cannot work.

use dioxus::prelude::*;
use dioxus::router::Navigator;
use domain::{FREE_TEXT_MAX_CHARS, check_look_along_reason};
use uuid::Uuid;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, ReauthGate, ask_reauth, is_reauth_required, report_error};
use super::layout::{StaffReload, use_staff_reload};
use super::map::highest_role;
use crate::api::impersonation::start_impersonation;
use crate::api::staff::{PersonRowDto, RoleDto};
use crate::client::Route;
use crate::client::i18n::LANGUAGE_LOADER;
use crate::client::impersonation::ImpersonationCtx;
use i18n_embed_fl::fl;

/// Whether the panel offers "Meekijken als": the signed-in person is an admin and the other one
/// is somebody else, active, and only employee and/or manager.
pub fn can_look_along(is_admin: bool, is_self: bool, person: &PersonRowDto) -> bool {
    is_admin
        && !is_self
        && person.active
        && matches!(highest_role(person), RoleDto::Employee | RoleDto::Manager)
}

/// The first word of a name, for the button.
pub fn first_name(name: &str) -> String {
    name.split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// Starts looking along and goes to the person's home: the staff home for a manager, the
/// employee home otherwise.
async fn begin(
    person_id: Uuid,
    reason: String,
    ctx: ImpersonationCtx,
    reload: StaffReload,
    nav: Navigator,
) -> Result<(), ServerFnError> {
    let status = start_impersonation(person_id, reason).await?;
    let manager = status.target_is_manager;
    ctx.set(Some(status));
    reload.request();
    if manager {
        nav.push(Route::StaffTodayPage {});
    } else {
        nav.push(Route::HomePage {});
    }
    Ok(())
}

/// The form: a reason, then "Starten". A missing passkey check asks for one and goes on.
#[component]
pub(super) fn LookAlong(person_id: Uuid, name: String, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<ImpersonationCtx>();
    let reload = use_staff_reload();
    let nav = use_navigator();
    let mut reason = use_signal(String::new);
    let mut invalid = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut message = use_signal(|| None::<String>);
    let reauth = use_signal(|| None::<Callback<()>>);
    let first = first_name(&name);

    let mut submit = move || {
        let checked = check_look_along_reason(&reason.read()).map(str::to_string);
        let Ok(text) = checked else {
            invalid.set(true);
            return;
        };
        busy.set(true);
        message.set(None);
        spawn(async move {
            match begin(person_id, text.clone(), ctx, reload, nav).await {
                Err(e) if is_reauth_required(&e) => {
                    ask_reauth(reauth, move || {
                        let text = text.clone();
                        spawn(async move {
                            if let Err(e) = begin(person_id, text, ctx, reload, nav).await {
                                report_error(&e, message);
                            }
                        });
                    });
                }
                Err(e) => report_error(&e, message),
                Ok(()) => {}
            }
            busy.set(false);
        });
    };

    rsx! {
        form {
            class: "st-card st-form",
            novalidate: true,
            onsubmit: move |e| {
                e.prevent_default();
                submit();
            },
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "impersonation-hint", name = first.as_str())} }
            ErrorNotice { message }
            ReauthGate { pending: reauth, message }
            Field {
                control_id: "impersonate-reason",
                label: fl!(LANGUAGE_LOADER, "impersonation-reason"),
                error: invalid().then(|| fl!(LANGUAGE_LOADER, "impersonation-reason-invalid")),
                textarea {
                    id: "impersonate-reason",
                    class: "st-input st-textarea",
                    rows: "3",
                    maxlength: "{FREE_TEXT_MAX_CHARS}",
                    placeholder: fl!(LANGUAGE_LOADER, "impersonation-reason-placeholder"),
                    aria_invalid: invalid(),
                    aria_describedby: invalid().then(|| error_id("impersonate-reason")),
                    value: "{reason}",
                    oninput: move |e| {
                        reason.set(e.value());
                        invalid.set(false);
                    },
                }
            }
            div { class: "st-inline",
                button { class: "st-btn", r#type: "submit", disabled: busy(), {fl!(LANGUAGE_LOADER, "impersonation-submit")} }
                button {
                    class: "st-btn st-btn-ghost",
                    r#type: "button",
                    onclick: move |_| on_close.call(()),
                    {fl!(LANGUAGE_LOADER, "impersonation-cancel")}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::staff::RoleRowDto;

    fn person(active: bool, roles: &[RoleDto]) -> PersonRowDto {
        PersonRowDto {
            id: Uuid::nil(),
            name: "Eva Medewerker".into(),
            active,
            device_linked: true,
            can_manage: true,
            can_schedule: true,
            site_reach: true,
            roles: roles
                .iter()
                .map(|role| RoleRowDto {
                    role: *role,
                    site_id: None,
                    site_name: None,
                })
                .collect(),
        }
    }

    #[test]
    fn only_admins_look_along_as_active_employees_and_managers_other_than_themselves() {
        let employee = person(true, &[RoleDto::Employee]);
        let both = person(true, &[RoleDto::Employee, RoleDto::Manager]);
        assert!(can_look_along(true, false, &employee));
        assert!(can_look_along(true, false, &both));
        assert!(!can_look_along(false, false, &employee));
        assert!(!can_look_along(true, true, &employee));
        assert!(!can_look_along(
            true,
            false,
            &person(false, &[RoleDto::Employee])
        ));
        for role in [RoleDto::Hr, RoleDto::Admin] {
            assert!(!can_look_along(
                true,
                false,
                &person(true, &[RoleDto::Employee, role])
            ));
        }
    }

    #[test]
    fn the_button_names_the_first_word() {
        assert_eq!(first_name("  Eva Medewerker "), "Eva");
        assert_eq!(first_name(""), "");
    }
}
