//! Dev-only preview of every employee screen with fake data.

use chrono::NaiveDate;
use dioxus::prelude::*;

use super::components::{StatusChip, Tone};
use super::fmt::monday_of;
use super::screens::employee::my_hours_fmt::{week_rows, week_totals};
use super::screens::employee::{
    CreateKey, Home, IosInstall, LocationExplain, Login, Message, MyHours, OutOfZone, Stopped,
    Welcome, Working,
};
use crate::api::my_hours::{MyDayDto, MyHoursDto, MyWeekDto};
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
const SCREENS: [&str; 11] = [
    "e1", "e1b", "e2", "e3", "e4", "e4busy", "e5", "e6", "e7", "e8", "e9",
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

/// A day of November 2026 for the "Mijn uren" preview.
fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, day).unwrap_or_default()
}

/// This week for the "Mijn uren" preview: a plain day and a day with every mark.
fn hours_preview() -> MyHoursDto {
    fn day(
        date: NaiveDate,
        start: Option<&str>,
        stop: Option<&str>,
        worked: u32,
        corrected: bool,
        missing_stop: bool,
        out_of_zone: bool,
    ) -> MyDayDto {
        MyDayDto {
            date,
            start: start.map(str::to_string),
            stop: stop.map(str::to_string),
            break_minutes: 30,
            worked_minutes: worked,
            contract_minutes: 456,
            corrected,
            missing_stop,
            out_of_zone,
        }
    }
    MyHoursDto {
        from: d(23),
        to: d(29),
        days: vec![
            day(
                d(23),
                Some("07:42"),
                Some("15:30"),
                438,
                false,
                false,
                false,
            ),
            day(d(24), Some("07:40"), None, 265, true, true, true),
        ],
        weeks: vec![MyWeekDto {
            monday: d(23),
            worked_minutes: 703,
            contract_minutes: 912,
            deviation_minutes: -209,
        }],
    }
}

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
        "e4" | "e4busy" => rsx! {
            Home {
                org_name: org(),
                person_name: person(),
                site_name: Some(SITE.to_string()),
                notice: None,
                failed: false,
                message: Some(Message { from: "Els".to_string(), text: "morgen start om 8u.".to_string() }),
                busy: id == "e4busy",
                on_start: noop(),
            }
        },
        "e5" => {
            rsx! { Working { org_name: org(), person_name: person(), started_time: started, elapsed_minutes: 135, break_rule_minutes: 30, break_after_minutes: 360, notice: None, failed: false, busy: false, on_stop: noop() } }
        }
        "e6" => {
            rsx! { OutOfZone { org_name: org(), person_name: person(), saved_time: started, on_note: Some(EventHandler::new(|_: String| {})), on_ok: noop() } }
        }
        "e7" => {
            rsx! { Stopped { org_name: org(), person_name: person(), started, stopped: format_time(15, 30), break_minutes: 30, worked_minutes: 438 } }
        }
        "e8" => rsx! { Login { org_name: org(), busy: false, error: None, on_login: noop() } },
        "e9" => {
            let hours = hours_preview();
            let monday = monday_of(d(24));
            rsx! {
                MyHours {
                    org_name: org(),
                    person_name: person(),
                    week_title: fl!(LANGUAGE_LOADER, "my-hours-this-week"),
                    rows: week_rows(&hours, monday),
                    totals: week_totals(&hours, monday),
                    has_older: true,
                    has_newer: false,
                    on_older: noop(),
                    on_newer: noop(),
                    on_back: noop(),
                }
            }
        }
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
