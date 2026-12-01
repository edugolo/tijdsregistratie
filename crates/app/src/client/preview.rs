//! Dev-only preview of every employee screen with fake data.

use dioxus::prelude::*;
use uuid::Uuid;

use super::components::{StatusChip, Tone};
use super::employee::InstallHint;
use super::screens::employee::{
    CreateKey, Home, IosInstall, LocationExplain, Login, Message, MessageList, OutOfZone, Stopped,
    Welcome, Working,
};
use crate::client::i18n::{LANGUAGE_LOADER, format_time};
use i18n_embed_fl::fl;

const ORG: &str = "Voorbeeld tijd";
const PERSON: &str = "Fatima";
const SITE: &str = "BS De Linde";

fn noop() -> EventHandler<()> {
    EventHandler::new(|_| {})
}

fn org() -> String {
    ORG.to_string()
}

fn person() -> String {
    PERSON.to_string()
}

/// Screen ids accepted by `/preview/:screen`.
const SCREENS: [&str; 13] = [
    "e1",
    "e1b",
    "e2",
    "e3",
    "e4",
    "e4busy",
    "e4install",
    "e4messages",
    "e5",
    "e6",
    "e7",
    "e7install",
    "e8",
];

/// A validated screen id. A fallible type is needed as route parameter: the router derive emits
/// unreachable code (a compiler warning) for infallible ones such as `String`.
#[derive(Clone, PartialEq, Debug)]
pub struct ScreenId(String);

impl std::str::FromStr for ScreenId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if SCREENS.contains(&s) {
            Ok(Self(s.to_string()))
        } else {
            Err(format!("unknown screen: {s}"))
        }
    }
}

impl std::fmt::Display for ScreenId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The message cards of the preview: `(who, when, text)` per unread message. Their ids are
/// fixed (1, 2, ...), so the keys of the cards stay the same between renders.
fn messages(unread: &[(&str, &str, &str)], more: Option<usize>) -> Element {
    rsx! {
        MessageList {
            messages: unread
                .iter()
                .enumerate()
                .map(|(n, (from, at, text))| Message {
                    id: Uuid::from_u128(n as u128 + 1),
                    from: from.to_string(),
                    at: at.to_string(),
                    text: text.to_string(),
                })
                .collect(),
            more,
            on_read: EventHandler::new(|_: Uuid| {}),
        }
    }
}

const FIRST_MESSAGE: (&str, &str, &str) = (
    "Els",
    "Els, di 10 mrt om 08:00",
    "Morgen speelpleinwerking om 9 uur.\nTot dan!",
);

fn screen(id: &str) -> Element {
    let started = format_time(7, 42);
    match id {
        "e1" => {
            rsx! { Welcome { org_name: org(), person_name: person(), can_prompt_install: true, ios_steps: true, on_install: noop(), on_show_steps: noop(), on_continue: noop() } }
        }
        "e1b" => rsx! { IosInstall { org_name: org(), on_done: noop() } },
        "e2" => {
            rsx! { CreateKey { org_name: org(), busy: false, error: None, on_create_key: noop() } }
        }
        "e3" => rsx! { LocationExplain { org_name: org(), on_continue: noop() } },
        "e4" | "e4busy" | "e4install" => rsx! {
            Home {
                org_name: org(),
                person_name: person(),
                site_name: Some(SITE.to_string()),
                notice: None,
                failed: false,
                messages: if id == "e4busy" {
                    messages(&[], None)
                } else {
                    messages(&[FIRST_MESSAGE], None)
                },
                busy: id == "e4busy",
                install_hint: (id == "e4install").then_some(InstallHint::Prompt),
                on_install: noop(),
                on_install_later: noop(),
                on_start: noop(),
            }
        },
        "e4messages" => rsx! {
            Home {
                org_name: org(),
                person_name: person(),
                site_name: Some(SITE.to_string()),
                notice: None,
                failed: false,
                messages: messages(
                    &[
                        FIRST_MESSAGE,
                        ("Els", "Els, di 10 mrt om 07:30", "Vergeet je badge niet."),
                        ("Beheerder", "Beheerder, ma 9 mrt om 16:12", "Wie morgen aanwezig is op de vergadering, meldt zich aan bij Els."),
                        ("Els", "Els, ma 9 mrt om 09:05", "Bedankt voor gisteren."),
                        ("Els", "Els, vr 6 mrt om 14:40", "Volgende week starten we om 8u."),
                    ],
                    Some(5),
                ),
                busy: false,
                install_hint: None,
                on_install: noop(),
                on_install_later: noop(),
                on_start: noop(),
            }
        },
        "e5" => {
            rsx! { Working { org_name: org(), person_name: person(), started_time: started, elapsed_minutes: 135, break_rule_minutes: 30, break_after_minutes: 360, messages: messages(&[FIRST_MESSAGE], None), notice: None, failed: false, busy: false, on_stop: noop() } }
        }
        "e6" => {
            rsx! { OutOfZone { org_name: org(), person_name: person(), saved_time: started, on_note: Some(EventHandler::new(|_: String| {})), on_ok: noop() } }
        }
        "e7" | "e7install" => rsx! {
            Stopped {
                org_name: org(),
                person_name: person(),
                started,
                stopped: format_time(15, 30),
                break_minutes: 30,
                worked_minutes: 438,
                messages: messages(&[FIRST_MESSAGE], None),
                install_hint: (id == "e7install").then_some(InstallHint::IosSteps),
                on_install: noop(),
                on_install_later: noop(),
            }
        },
        "e8" => rsx! { Login { org_name: org(), busy: false, error: None, on_login: noop() } },
        _ => rsx! { p { "Unknown screen" } },
    }
}

#[component]
fn Frame(id: &'static str) -> Element {
    rsx! {
        div { class: "preview-item",
            div { class: "phone-frame",
                div { class: "phone-screen", {screen(id)} }
            }
            p { class: "preview-caption", {id.to_uppercase()} }
        }
    }
}

#[component]
pub fn PreviewAll() -> Element {
    if !cfg!(debug_assertions) {
        return rsx! { p { "Not available" } };
    }
    rsx! {
        div { class: "preview",
            div { class: "preview-chips",
                StatusChip { tone: Tone::Ok, icon: "check", label: fl!(LANGUAGE_LOADER, "chip-paired") }
                StatusChip { tone: Tone::Warn, icon: "alert-triangle", label: fl!(LANGUAGE_LOADER, "chip-no-device") }
                StatusChip { tone: Tone::Neutral, icon: "smartphone", label: fl!(LANGUAGE_LOADER, "chip-not-started") }
            }
            h2 { "Employee screens" }
            div { class: "preview-grid",
                for id in SCREENS {
                    Frame { key: "{id}", id }
                }
            }
        }
    }
}

/// A single screen at full width, for screenshots at phone size.
#[component]
pub fn PreviewOne(screen: ScreenId) -> Element {
    if !cfg!(debug_assertions) {
        return rsx! { p { "Not available" } };
    }
    rsx! { {self::screen(&screen.0)} }
}
