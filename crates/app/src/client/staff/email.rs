//! "E-mail" (admins, under Instellingen): the optional e-mail channel for notifications. The SMTP
//! password is never shown: the form says "Wachtwoord ingesteld" and offers to replace or remove
//! it. "Testmail sturen" sends to the admin's own address with the saved settings.

use dioxus::prelude::*;
use domain::{SmtpCheck, SmtpField, SmtpSecurity, check_smtp, is_valid_smtp_password};
use i18n_embed_fl::fl;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, report_error};
use super::icons::{Icon, IconKind};
use super::load::use_loaded;
use super::unsaved::use_unsaved;
use crate::api::email::{
    EmailSettingsDto, EmailSettingsInput, MailTestOutcome, PasswordInput, email_settings,
    save_email_settings, send_test_mail,
};
use crate::client::i18n::LANGUAGE_LOADER;

/// What is wrong in the form: the fields [`check_smtp`] names, and the new password.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct EmailErrors {
    pub fields: Vec<SmtpField>,
    pub password: bool,
}

/// The form as typed. The password is a new one only while `replacing` (or none is stored yet).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EmailForm {
    pub enabled: bool,
    pub host: String,
    pub port: String,
    pub security: SmtpSecurity,
    pub username: String,
    pub has_password: bool,
    pub replacing: bool,
    pub remove: bool,
    pub password: String,
    pub from_address: String,
    pub from_name: String,
}

impl EmailForm {
    pub fn of(stored: &EmailSettingsDto) -> Self {
        Self {
            enabled: stored.enabled,
            host: stored.host.clone(),
            port: stored.port.to_string(),
            security: stored.security,
            username: stored.username.clone(),
            has_password: stored.has_password,
            replacing: false,
            remove: false,
            password: String::new(),
            from_address: stored.from_address.clone(),
            from_name: stored.from_name.clone(),
        }
    }

    /// The new password is typed: none is stored yet, or the admin chose to replace it.
    pub fn typing_password(&self) -> bool {
        !self.has_password || self.replacing
    }

    /// Checks the form (with the same rules as the server) and builds what is saved.
    pub fn to_input(&self) -> Result<EmailSettingsInput, EmailErrors> {
        let host = self.host.trim().to_lowercase();
        let from_address = self.from_address.trim().to_string();
        let from_name = self.from_name.trim().to_string();
        let username = self.username.trim().to_string();
        // Not a number: 0, which the check refuses as a port.
        let port = self.port.trim().parse::<u16>().unwrap_or(0);
        let fields = check_smtp(&SmtpCheck {
            enabled: self.enabled,
            host: &host,
            port,
            security: self.security,
            from_address: &from_address,
            from_name: &from_name,
            username: &username,
        });
        let new_password = self.typing_password() && !self.password.is_empty();
        let password_wrong = new_password && !is_valid_smtp_password(&self.password);
        if !fields.is_empty() || password_wrong {
            return Err(EmailErrors {
                fields,
                password: password_wrong,
            });
        }
        let password = if self.remove {
            PasswordInput::Clear
        } else if new_password {
            PasswordInput::Set(self.password.clone())
        } else {
            PasswordInput::Keep
        };
        Ok(EmailSettingsInput {
            enabled: self.enabled,
            host,
            port,
            security: self.security,
            username,
            password,
            from_address,
            from_name,
        })
    }
}

/// What the admin is told about a test mail.
fn test_message(outcome: MailTestOutcome) -> String {
    match outcome {
        MailTestOutcome::Sent => fl!(LANGUAGE_LOADER, "email-test-sent"),
        MailTestOutcome::NotConfigured => fl!(LANGUAGE_LOADER, "email-test-not-configured"),
        MailTestOutcome::NoAddress => fl!(LANGUAGE_LOADER, "email-test-no-address"),
        MailTestOutcome::Failed => fl!(LANGUAGE_LOADER, "email-test-failed"),
        MailTestOutcome::TooSoon => fl!(LANGUAGE_LOADER, "email-test-too-soon"),
    }
}

fn field_error(field: SmtpField) -> String {
    match field {
        SmtpField::Host => fl!(LANGUAGE_LOADER, "email-err-host"),
        SmtpField::Port => fl!(LANGUAGE_LOADER, "email-err-port"),
        SmtpField::Security => fl!(LANGUAGE_LOADER, "email-err-security"),
        SmtpField::FromAddress => fl!(LANGUAGE_LOADER, "email-err-from-address"),
        SmtpField::FromName => fl!(LANGUAGE_LOADER, "email-err-from-name"),
        SmtpField::Username => fl!(LANGUAGE_LOADER, "email-err-username"),
    }
}

fn security_label(security: SmtpSecurity) -> String {
    match security {
        SmtpSecurity::StartTls => fl!(LANGUAGE_LOADER, "email-security-starttls"),
        SmtpSecurity::Tls => fl!(LANGUAGE_LOADER, "email-security-tls"),
        SmtpSecurity::None => fl!(LANGUAGE_LOADER, "email-security-none"),
    }
}

/// The card of Instellingen › E-mail.
#[component]
pub fn EmailSettingsCard() -> Element {
    let loaded = use_loaded(email_settings);
    match loaded.get() {
        Some(stored) => rsx! { EmailSettingsView { stored } },
        None if loaded.failed() => rsx! {
            p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
        },
        None => rsx! { p { class: "st-sub", {fl!(LANGUAGE_LOADER, "common-loading")} } },
    }
}

#[component]
fn EmailSettingsView(stored: EmailSettingsDto) -> Element {
    let mut form = use_signal(|| EmailForm::of(&stored));
    // What the server has, to tell unsaved input from saved.
    let mut saved_form = use_signal(|| EmailForm::of(&stored));
    use_unsaved("email-settings", move || *form.read() != *saved_form.read());
    let mut errors = use_signal(EmailErrors::default);
    let mut busy = use_signal(|| false);
    let mut saved = use_signal(|| false);
    let mut test = use_signal(|| None::<MailTestOutcome>);
    let message = use_signal(|| None::<String>);
    let has = move |field: SmtpField| errors.read().fields.contains(&field);
    let error_of = move |field: SmtpField| has(field).then(|| field_error(field));
    let describe = move |field: SmtpField, id: &str| has(field).then(|| error_id(id));

    let submit = move |e: FormEvent| {
        e.prevent_default();
        saved.set(false);
        test.set(None);
        let input = form.read().to_input();
        match input {
            Ok(input) => {
                errors.set(EmailErrors::default());
                busy.set(true);
                spawn(async move {
                    match save_email_settings(input).await {
                        Ok(()) => match email_settings().await {
                            Ok(stored) => {
                                form.set(EmailForm::of(&stored));
                                saved_form.set(EmailForm::of(&stored));
                                saved.set(true);
                            }
                            Err(e) => report_error(&e, message),
                        },
                        Err(e) => report_error(&e, message),
                    }
                    busy.set(false);
                });
            }
            Err(wrong) => errors.set(wrong),
        }
    };
    let send_test = move |_| {
        test.set(None);
        busy.set(true);
        spawn(async move {
            match send_test_mail().await {
                Ok(outcome) => test.set(Some(outcome)),
                Err(e) => report_error(&e, message),
            }
            busy.set(false);
        });
    };

    rsx! {
        ErrorNotice { message }
        section { class: "st-card st-email", aria_labelledby: "email-title",
            h2 { id: "email-title", {fl!(LANGUAGE_LOADER, "email-title")} }
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "email-intro")} }
            form { class: "st-form", novalidate: true, onsubmit: submit,
                label { class: "st-check-inline",
                    input {
                        r#type: "checkbox",
                        checked: form.read().enabled,
                        oninput: move |e| {
                            saved.set(false);
                            form.write().enabled = e.checked();
                        },
                    }
                    {fl!(LANGUAGE_LOADER, "email-enabled")}
                }
                div { class: "st-grid",
                    Field {
                        control_id: "email-host",
                        label: fl!(LANGUAGE_LOADER, "email-host"),
                        error: error_of(SmtpField::Host),
                        input {
                            id: "email-host",
                            class: "st-input",
                            r#type: "text",
                            autocomplete: "off",
                            placeholder: "smtp.example.org",
                            value: form.read().host.clone(),
                            aria_invalid: has(SmtpField::Host),
                            aria_describedby: describe(SmtpField::Host, "email-host"),
                            oninput: move |e| {
                                saved.set(false);
                                form.write().host = e.value();
                            },
                        }
                    }
                    Field {
                        control_id: "email-security",
                        label: fl!(LANGUAGE_LOADER, "email-security"),
                        error: error_of(SmtpField::Security),
                        select {
                            id: "email-security",
                            class: "st-input",
                            aria_invalid: has(SmtpField::Security),
                            aria_describedby: describe(SmtpField::Security, "email-security"),
                            onchange: move |e| {
                                saved.set(false);
                                if let Ok(security) = e.value().parse::<SmtpSecurity>() {
                                    let mut form = form.write();
                                    // The usual port follows the security, unless one of their own is set.
                                    if form.port.trim() == form.security.default_port().to_string() {
                                        form.port = security.default_port().to_string();
                                    }
                                    form.security = security;
                                }
                            },
                            // `selected` per option: a `value` on the select is applied before its
                            // options exist and is lost.
                            for security in SmtpSecurity::ALL {
                                option {
                                    key: "{security:?}",
                                    value: security.as_str(),
                                    selected: form.read().security == security,
                                    {security_label(security)}
                                }
                            }
                        }
                    }
                    Field {
                        control_id: "email-port",
                        label: fl!(LANGUAGE_LOADER, "email-port"),
                        error: error_of(SmtpField::Port),
                        input {
                            id: "email-port",
                            class: "st-input",
                            r#type: "text",
                            inputmode: "numeric",
                            autocomplete: "off",
                            value: form.read().port.clone(),
                            aria_invalid: has(SmtpField::Port),
                            aria_describedby: describe(SmtpField::Port, "email-port"),
                            oninput: move |e| {
                                saved.set(false);
                                form.write().port = e.value();
                            },
                        }
                    }
                    Field {
                        control_id: "email-username",
                        label: fl!(LANGUAGE_LOADER, "email-username"),
                        error: error_of(SmtpField::Username),
                        input {
                            id: "email-username",
                            class: "st-input",
                            r#type: "text",
                            autocomplete: "off",
                            value: form.read().username.clone(),
                            aria_invalid: has(SmtpField::Username),
                            aria_describedby: describe(SmtpField::Username, "email-username"),
                            oninput: move |e| {
                                saved.set(false);
                                form.write().username = e.value();
                            },
                        }
                    }
                    PasswordField { form, errors, saved }
                    Field {
                        control_id: "email-from-address",
                        label: fl!(LANGUAGE_LOADER, "email-from-address"),
                        error: error_of(SmtpField::FromAddress),
                        input {
                            id: "email-from-address",
                            class: "st-input",
                            r#type: "email",
                            autocomplete: "off",
                            placeholder: "tijd@example.org",
                            value: form.read().from_address.clone(),
                            aria_invalid: has(SmtpField::FromAddress),
                            aria_describedby: describe(SmtpField::FromAddress, "email-from-address"),
                            oninput: move |e| {
                                saved.set(false);
                                form.write().from_address = e.value();
                            },
                        }
                    }
                    Field {
                        control_id: "email-from-name",
                        label: fl!(LANGUAGE_LOADER, "email-from-name"),
                        error: error_of(SmtpField::FromName),
                        input {
                            id: "email-from-name",
                            class: "st-input",
                            r#type: "text",
                            autocomplete: "off",
                            value: form.read().from_name.clone(),
                            aria_invalid: has(SmtpField::FromName),
                            aria_describedby: describe(SmtpField::FromName, "email-from-name"),
                            oninput: move |e| {
                                saved.set(false);
                                form.write().from_name = e.value();
                            },
                        }
                    }
                }
                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "email-hint-deliverability")} }
                div { class: "st-inline",
                    button {
                        class: "st-btn st-btn-tonal",
                        r#type: "submit",
                        disabled: busy(),
                        {fl!(LANGUAGE_LOADER, "setup-org-save")}
                    }
                    button {
                        class: "st-btn",
                        r#type: "button",
                        disabled: busy(),
                        onclick: send_test,
                        {fl!(LANGUAGE_LOADER, "email-test")}
                    }
                    if saved() {
                        span { class: "st-sub", role: "status",
                            Icon { kind: IconKind::Check, size: 16 }
                            {fl!(LANGUAGE_LOADER, "setup-org-saved")}
                        }
                    }
                }
                if let Some(outcome) = test() {
                    p {
                        class: "st-sub",
                        role: if outcome == MailTestOutcome::Sent { "status" } else { "alert" },
                        {test_message(outcome)}
                    }
                }
            }
        }
    }
}

/// The password: "Wachtwoord ingesteld" with the choice to replace or remove it, or a field for a
/// new one. What is stored is never shown.
#[component]
fn PasswordField(
    form: Signal<EmailForm>,
    errors: Signal<EmailErrors>,
    saved: Signal<bool>,
) -> Element {
    let mut form = form;
    let mut saved = saved;
    let wrong = errors.read().password;
    let (typing, has_password, remove) = {
        let f = form.read();
        (f.typing_password(), f.has_password, f.remove)
    };
    rsx! {
        div { class: "st-field",
            if typing {
                label { r#for: "email-password",
                    if has_password {
                        {fl!(LANGUAGE_LOADER, "email-password-new")}
                    } else {
                        {fl!(LANGUAGE_LOADER, "email-password")}
                    }
                }
                input {
                    id: "email-password",
                    class: "st-input",
                    r#type: "password",
                    autocomplete: "new-password",
                    value: form.read().password.clone(),
                    aria_invalid: wrong,
                    aria_describedby: wrong.then(|| error_id("email-password")),
                    oninput: move |e| {
                        saved.set(false);
                        form.write().password = e.value();
                    },
                }
                if wrong {
                    span { class: "st-error", id: error_id("email-password"), role: "alert",
                        Icon { kind: IconKind::Alert, size: 14 }
                        {fl!(LANGUAGE_LOADER, "email-err-password")}
                    }
                }
            } else {
                span { class: "st-label", {fl!(LANGUAGE_LOADER, "email-password")} }
                p { class: "st-sub st-icon-text", role: "status",
                    Icon { kind: IconKind::Lock, size: 16 }
                    if remove {
                        {fl!(LANGUAGE_LOADER, "email-password-removing")}
                    } else {
                        {fl!(LANGUAGE_LOADER, "email-password-set")}
                    }
                }
                div { class: "st-text-actions",
                    // The field's label already says "Wachtwoord": the visible text stays short so
                    // both actions fit on one line; the accessible name keeps the full action.
                    button {
                        class: "st-btn st-btn-text",
                        r#type: "button",
                        aria_label: fl!(LANGUAGE_LOADER, "email-password-replace"),
                        onclick: move |_| {
                            saved.set(false);
                            let mut form = form.write();
                            form.replacing = true;
                            form.remove = false;
                        },
                        {fl!(LANGUAGE_LOADER, "email-password-replace-short")}
                    }
                    if remove {
                        button {
                            class: "st-btn st-btn-text",
                            r#type: "button",
                            onclick: move |_| {
                                saved.set(false);
                                form.write().remove = false;
                            },
                            {fl!(LANGUAGE_LOADER, "email-password-keep")}
                        }
                    } else {
                        button {
                            class: "st-btn st-btn-text",
                            r#type: "button",
                            aria_label: fl!(LANGUAGE_LOADER, "email-password-remove"),
                            onclick: move |_| {
                                saved.set(false);
                                form.write().remove = true;
                            },
                            {fl!(LANGUAGE_LOADER, "email-password-remove-short")}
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

    fn stored() -> EmailSettingsDto {
        EmailSettingsDto {
            enabled: true,
            host: "smtp.example.org".into(),
            port: 587,
            security: SmtpSecurity::StartTls,
            username: "gebruiker".into(),
            has_password: true,
            from_address: "tijd@example.org".into(),
            from_name: String::new(),
        }
    }

    #[test]
    fn a_stored_form_is_saved_unchanged_and_keeps_its_password() {
        let input = EmailForm::of(&stored()).to_input().unwrap();
        assert_eq!(input.password, PasswordInput::Keep);
        assert_eq!((input.host.as_str(), input.port), ("smtp.example.org", 587));
    }

    #[test]
    fn a_typed_password_only_counts_while_replacing_or_when_none_is_stored() {
        let mut form = EmailForm::of(&stored());
        form.password = "nieuw".into();
        assert_eq!(form.to_input().unwrap().password, PasswordInput::Keep);
        form.replacing = true;
        assert_eq!(
            form.to_input().unwrap().password,
            PasswordInput::Set("nieuw".into())
        );
        form.replacing = false;
        form.remove = true;
        assert_eq!(form.to_input().unwrap().password, PasswordInput::Clear);

        let mut fresh = EmailForm::of(&EmailSettingsDto {
            has_password: false,
            ..stored()
        });
        assert_eq!(fresh.to_input().unwrap().password, PasswordInput::Keep);
        fresh.password = "geheim".into();
        assert_eq!(
            fresh.to_input().unwrap().password,
            PasswordInput::Set("geheim".into())
        );
    }

    #[test]
    fn every_wrong_field_is_reported_at_once() {
        let mut form = EmailForm::of(&stored());
        form.host = "niet geldig".into();
        form.port = "abc".into();
        form.from_address = "geen-adres".into();
        form.replacing = true;
        form.password = "a\nb".into();
        let wrong = form.to_input().unwrap_err();
        assert_eq!(
            wrong.fields,
            vec![SmtpField::Host, SmtpField::Port, SmtpField::FromAddress]
        );
        assert!(wrong.password);
    }

    #[test]
    fn the_host_is_lowercased_and_no_encryption_is_local_only() {
        let mut form = EmailForm::of(&stored());
        form.host = " SMTP.Example.org ".into();
        assert_eq!(form.to_input().unwrap().host, "smtp.example.org");
        form.security = SmtpSecurity::None;
        assert_eq!(
            form.to_input().unwrap_err().fields,
            vec![SmtpField::Security]
        );
        form.host = "localhost".into();
        assert!(form.to_input().is_ok());
    }
}
