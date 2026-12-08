//! The person's own e-mail address for notices, under "Meldingen": shown only while the admin
//! has switched the e-mail channel on. Without a notification in the app, notices go to this
//! address.

use dioxus::prelude::*;
use domain::is_valid_email;
use i18n_embed_fl::fl;

use crate::api::email::{MyEmailDto, my_email, save_my_email};
use crate::client::components::NotificationsAudience;
use crate::client::i18n::LANGUAGE_LOADER;
use crate::client::impersonation::use_view_only;

/// The card, or nothing while loading and while the e-mail channel is off.
#[component]
pub fn EmailAddress(#[props(default)] audience: NotificationsAudience) -> Element {
    // Looking along is view-only: the address of the person is not theirs to see.
    let view_only = use_view_only();
    let loaded = use_resource(move || async move {
        if view_only {
            None
        } else {
            my_email().await.ok()
        }
    });
    let Some(Some(dto)) = loaded.read().clone() else {
        return rsx! {};
    };
    if !dto.available {
        return rsx! {};
    }
    rsx! { EmailAddressForm { dto, audience } }
}

#[component]
fn EmailAddressForm(dto: MyEmailDto, audience: NotificationsAudience) -> Element {
    let mut text = use_signal(|| dto.address.clone().unwrap_or_default());
    let mut stored = use_signal(|| dto.address.clone().unwrap_or_default());
    let mut invalid = use_signal(|| false);
    let mut failed = use_signal(|| false);
    let mut saved = use_signal(|| false);
    let mut busy = use_signal(|| false);

    let mut save = move |address: String| {
        let address = address.trim().to_string();
        if !address.is_empty() && !is_valid_email(&address) {
            invalid.set(true);
            return;
        }
        invalid.set(false);
        failed.set(false);
        saved.set(false);
        busy.set(true);
        spawn(async move {
            let wanted = (!address.is_empty()).then(|| address.clone());
            match save_my_email(wanted).await {
                Ok(()) => {
                    text.set(address.clone());
                    stored.set(address);
                    saved.set(true);
                }
                Err(_) => failed.set(true),
            }
            busy.set(false);
        });
    };

    rsx! {
        div {
            class: if audience == NotificationsAudience::Employee { "install-hint notifications-card" } else { "install-hint notifications-card st-notifications" },
            id: "email-address",
            h2 { class: "install-hint-title", {fl!(LANGUAGE_LOADER, "email-address-title")} }
            p { {fl!(LANGUAGE_LOADER, "email-address-body")} }
            form {
                class: "email-address-form",
                novalidate: true,
                onsubmit: move |e| {
                    e.prevent_default();
                    save(text());
                },
                label { r#for: "email-address-input", {fl!(LANGUAGE_LOADER, "email-address-label")} }
                input {
                    id: "email-address-input",
                    class: "email-address-input",
                    r#type: "email",
                    inputmode: "email",
                    autocomplete: "email",
                    value: text(),
                    aria_invalid: invalid(),
                    aria_describedby: invalid().then_some("email-address-error"),
                    oninput: move |e| {
                        saved.set(false);
                        text.set(e.value());
                    },
                }
                if invalid() {
                    p { id: "email-address-error", class: "message-error", role: "alert",
                        {fl!(LANGUAGE_LOADER, "email-address-invalid")}
                    }
                }
                if failed() {
                    p { class: "message-error", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                }
                button {
                    class: "btn btn-secondary",
                    r#type: "submit",
                    disabled: busy(),
                    {fl!(LANGUAGE_LOADER, "email-address-save")}
                }
                if !stored().is_empty() {
                    button {
                        class: "btn-text",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| save(String::new()),
                        {fl!(LANGUAGE_LOADER, "email-address-remove")}
                    }
                }
                if saved() {
                    p { role: "status", {fl!(LANGUAGE_LOADER, "email-address-saved")} }
                }
            }
        }
    }
}
