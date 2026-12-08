//! The person's own e-mail address for notices, under "Meldingen": shown only while the admin
//! has switched the e-mail channel on. Without a notification in the app, notices go to this
//! address, but only once it is confirmed with the code that is mailed to it.

use dioxus::prelude::*;
use domain::is_valid_email;
use i18n_embed_fl::fl;

use crate::api::email::{
    EmailConfirm, EmailRequestOutcome, EmailState, MyEmailDto, confirm_my_email, my_email,
    save_my_email,
};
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

/// The message key for what saving an address came to.
fn request_message(outcome: EmailRequestOutcome) -> String {
    match outcome {
        EmailRequestOutcome::Removed | EmailRequestOutcome::AlreadyVerified => {
            fl!(LANGUAGE_LOADER, "email-address-saved")
        }
        EmailRequestOutcome::CodeSent => fl!(LANGUAGE_LOADER, "email-address-code-sent"),
        EmailRequestOutcome::CodeNotSent => fl!(LANGUAGE_LOADER, "email-address-code-not-sent"),
        EmailRequestOutcome::LimitReached => fl!(LANGUAGE_LOADER, "email-address-limit"),
        EmailRequestOutcome::ChannelOff => fl!(LANGUAGE_LOADER, "email-address-channel-off"),
    }
}

#[component]
fn EmailAddressForm(dto: MyEmailDto, audience: NotificationsAudience) -> Element {
    let mut text = use_signal(|| dto.address.clone().unwrap_or_default());
    let mut state = use_signal(|| dto.state);
    let mut code = use_signal(String::new);
    let mut invalid = use_signal(|| false);
    let mut failed = use_signal(|| false);
    let mut message = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);

    let mut save = move |address: String| {
        let address = address.trim().to_string();
        if !address.is_empty() && !is_valid_email(&address) {
            invalid.set(true);
            return;
        }
        invalid.set(false);
        failed.set(false);
        message.set(None);
        busy.set(true);
        spawn(async move {
            let wanted = (!address.is_empty()).then(|| address.clone());
            match save_my_email(wanted).await {
                Ok(outcome) => {
                    message.set(Some(request_message(outcome)));
                    if let Ok(now) = my_email().await {
                        state.set(now.state);
                        text.set(now.address.unwrap_or_default());
                    }
                    code.set(String::new());
                }
                Err(_) => failed.set(true),
            }
            busy.set(false);
        });
    };

    let mut confirm = move |_| {
        failed.set(false);
        message.set(None);
        busy.set(true);
        spawn(async move {
            match confirm_my_email(code()).await {
                Ok(EmailConfirm::Confirmed) => {
                    state.set(EmailState::Verified);
                    code.set(String::new());
                    message.set(Some(fl!(LANGUAGE_LOADER, "email-address-confirmed")));
                }
                Ok(EmailConfirm::Wrong) => {
                    message.set(Some(fl!(LANGUAGE_LOADER, "email-address-code-wrong")));
                }
                Ok(EmailConfirm::Expired) => {
                    message.set(Some(fl!(LANGUAGE_LOADER, "email-address-code-expired")));
                }
                Ok(EmailConfirm::Locked) => {
                    message.set(Some(fl!(LANGUAGE_LOADER, "email-address-code-locked")));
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
            p { id: "email-address-state", role: "status",
                match state() {
                    EmailState::NotSet => fl!(LANGUAGE_LOADER, "email-address-state-none"),
                    EmailState::Pending => fl!(LANGUAGE_LOADER, "email-address-state-pending"),
                    EmailState::Verified => fl!(LANGUAGE_LOADER, "email-address-state-verified"),
                }
            }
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
                        message.set(None);
                        text.set(e.value());
                    },
                }
                if invalid() {
                    p { id: "email-address-error", class: "message-error", role: "alert",
                        {fl!(LANGUAGE_LOADER, "email-address-invalid")}
                    }
                }
                button {
                    class: "btn btn-secondary",
                    r#type: "submit",
                    disabled: busy(),
                    if state() == EmailState::Pending {
                        {fl!(LANGUAGE_LOADER, "email-address-code-resend")}
                    } else {
                        {fl!(LANGUAGE_LOADER, "email-address-save")}
                    }
                }
                if state() != EmailState::NotSet {
                    button {
                        class: "btn-text",
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| save(String::new()),
                        {fl!(LANGUAGE_LOADER, "email-address-remove")}
                    }
                }
            }
            if state() == EmailState::Pending {
                form {
                    class: "email-address-form",
                    onsubmit: move |e| {
                        e.prevent_default();
                        confirm(());
                    },
                    label { r#for: "email-address-code", {fl!(LANGUAGE_LOADER, "email-address-code-label")} }
                    input {
                        id: "email-address-code",
                        class: "email-address-input",
                        r#type: "text",
                        inputmode: "numeric",
                        autocomplete: "one-time-code",
                        maxlength: "6",
                        value: code(),
                        oninput: move |e| code.set(e.value()),
                    }
                    button {
                        class: "btn btn-secondary",
                        r#type: "submit",
                        disabled: busy(),
                        {fl!(LANGUAGE_LOADER, "email-address-code-confirm")}
                    }
                }
            }
            if failed() {
                p { class: "message-error", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
            }
            if let Some(text) = message() {
                p { role: "status", {text} }
            }
        }
    }
}
