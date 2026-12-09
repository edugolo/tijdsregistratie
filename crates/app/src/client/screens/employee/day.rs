use std::collections::HashSet;

use dioxus::prelude::*;
use domain::{FREE_TEXT_MAX_CHARS, FreeTextError, StopDeviation, check_free_text};
use uuid::Uuid;

use super::MyHoursLink;

use crate::client::components::{
    ActionKind, DaySummaryCard, Icon, InstallHintCard, MainActionButton, NoticeCard, PrimaryButton,
    Screen, SecondaryButton, StatusChip, Tone,
};
use crate::client::employee::InstallHint;
use crate::client::i18n::{LANGUAGE_LOADER, break_rule_note, format_duration};
use crate::client::impersonation::use_view_only;
use i18n_embed_fl::fl;

/// An unread message on a day screen. `at` is "Els, di 10 mrt om 08:00" in the organisation
/// time zone; `text` is what the author typed, shown as it is.
#[derive(Clone, PartialEq)]
pub struct Message {
    pub id: Uuid,
    pub from: String,
    pub at: String,
    pub text: String,
}

/// The unread messages under a day screen: at most [`MESSAGES_SHOWN`] cards, oldest first, and
/// above them how many are new when more are waiting. They stand below the START or STOP button
/// and never hold up a registration.
///
/// The container is always there and a polite live region, so cards that arrive while the page
/// is open (back from the background) are announced.
#[component]
pub fn MessageList(
    messages: Vec<Message>,
    /// How many messages are new in total, only when more than the cards shown are waiting.
    #[props(default)]
    more: Option<usize>,
    /// The messages whose "Gelezen" is on its way to the server.
    #[props(default)]
    reading: HashSet<Uuid>,
    /// The messages whose "Gelezen" failed: their cards stay and say so.
    #[props(default)]
    failed: HashSet<Uuid>,
    on_read: EventHandler<Uuid>,
) -> Element {
    rsx! {
        div { class: "messages", "aria-live": "polite",
            if let Some(total) = more {
                p { class: "text-sub", role: "status",
                    {fl!(LANGUAGE_LOADER, "msg-new-count", count = total)}
                }
            }
            for message in messages {
                {
                    let id = message.id;
                    rsx! {
                        MessageCard {
                            key: "{id}",
                            message,
                            busy: reading.contains(&id),
                            failed: failed.contains(&id),
                            on_read,
                        }
                    }
                }
            }
        }
    }
}

/// Id of a message card's "Gelezen" button, to move the focus to it (`#` + this).
pub fn read_button_id(id: Uuid) -> String {
    format!("read-{id}")
}

/// One message in the look of a notice card: who wrote it and when, the text itself, and
/// "Gelezen", which removes the card once the server confirmed. While that is on its way the
/// button is not `disabled` (it would lose the focus) but says so and ignores a tap.
#[component]
fn MessageCard(message: Message, busy: bool, failed: bool, on_read: EventHandler<Uuid>) -> Element {
    let Message { id, from, at, text } = message;
    let button = read_button_id(id);
    rsx! {
        div { class: "notice-card message", role: "note",
            Icon { name: "message-square", size: 18 }
            div { class: "message-content",
                div { class: "message-head",
                    span { class: "text-sub", {at} }
                    button {
                        id: "{button}",
                        class: "btn-read",
                        r#type: "button",
                        "aria-disabled": "{busy}",
                        "aria-busy": "{busy}",
                        aria_label: fl!(LANGUAGE_LOADER, "msg-read-of", name = from.as_str()),
                        onclick: move |_| {
                            if !busy {
                                on_read.call(id);
                            }
                        },
                        {fl!(LANGUAGE_LOADER, "msg-read")}
                    }
                }
                // What the author typed, as text: never HTML, with its line breaks.
                p { class: "message-text", bdi { dir: "auto", {text} } }
                if failed {
                    p { class: "message-error", role: "alert",
                        Icon { name: "alert-triangle", size: 16 }
                        {fl!(LANGUAGE_LOADER, "error-generic")}
                    }
                }
            }
        }
    }
}

/// Inline feedback under the main button: a server message and/or a failed attempt with a retry.
#[component]
fn Feedback(notice: Option<String>, failed: bool, on_retry: EventHandler<()>) -> Element {
    rsx! {
        if let Some(notice) = notice {
            NoticeCard { icon: "alert-triangle", {notice} }
        }
        if failed {
            NoticeCard { icon: "alert-triangle", {fl!(LANGUAGE_LOADER, "error-network")} }
            SecondaryButton { label: fl!(LANGUAGE_LOADER, "error-retry"), onclick: move |_| on_retry.call(()) }
        }
    }
}

/// E4: greeting, site chip, START, optional install hint, the notifications card, then the unread
/// messages.
#[component]
pub fn Home(
    org_name: String,
    person_name: String,
    site_name: Option<String>,
    messages: Element,
    #[props(default)] notice: Option<String>,
    #[props(default)] failed: bool,
    busy: bool,
    /// What the registration is doing while `busy`; takes the place of the hint under the button.
    #[props(default)]
    progress: Option<String>,
    #[props(default)] install_hint: Option<InstallHint>,
    #[props(default)] on_install: EventHandler<()>,
    #[props(default)] on_install_later: EventHandler<()>,
    /// The "Meldingen" card, when this browser can offer notifications.
    #[props(default)]
    notifications: Option<Element>,
    on_start: EventHandler<()>,
) -> Element {
    // While an admin looks along, only the looking-along text sits under the button.
    let view_only = use_view_only();
    rsx! {
        Screen { org_name, person_name: Some(person_name),
            h1 { {fl!(LANGUAGE_LOADER, "home-greeting")} }
            if let Some(site_name) = site_name {
                StatusChip { tone: Tone::Ok, icon: "map-pin", label: site_name }
            }
            MainActionButton { kind: ActionKind::Start, busy, onclick: move |_| on_start.call(()) }
            if let Some(progress) = progress {
                p { class: "text-sub", role: "status", {progress} }
            } else if !view_only {
                p { class: "text-sub", {fl!(LANGUAGE_LOADER, "home-start-hint")} }
            }
            Feedback { notice, failed, on_retry: on_start }
            if let Some(hint) = install_hint {
                InstallHintCard { hint, on_install, on_install_later }
            }
            if let Some(notifications) = notifications {
                {notifications}
            }
            div { class: "spacer" }
            {messages}
            MyHoursLink {}
        }
    }
}

/// E5: confirmation with the time, elapsed time and STOP.
#[component]
pub fn Working(
    org_name: String,
    person_name: String,
    started_time: String,
    elapsed_minutes: u32,
    break_rule_minutes: u32,
    break_after_minutes: u32,
    messages: Element,
    #[props(default)] notice: Option<String>,
    #[props(default)] failed: bool,
    busy: bool,
    /// What the registration is doing while `busy`; takes the place of the hint under the button.
    #[props(default)]
    progress: Option<String>,
    on_stop: EventHandler<()>,
) -> Element {
    let view_only = use_view_only();
    let chip = fl!(
        LANGUAGE_LOADER,
        "chip-started-at",
        time = started_time.as_str()
    );
    rsx! {
        Screen { org_name, person_name: Some(person_name),
            StatusChip { tone: Tone::Ok, icon: "check", label: chip }
            p { class: "text-sub",
                {fl!(LANGUAGE_LOADER, "working-elapsed")}
                " "
                b { class: "text-strong", {format_duration(elapsed_minutes)} }
            }
            MainActionButton { kind: ActionKind::Stop, busy, onclick: move |_| on_stop.call(()) }
            if let Some(progress) = progress {
                p { class: "text-sub", role: "status", {progress} }
            } else if !view_only {
                p { class: "text-sub", {fl!(LANGUAGE_LOADER, "working-stop-hint")} }
            }
            Feedback { notice, failed, on_retry: on_stop }
            div { class: "spacer" }
            {messages}
            if let Some(note) = break_rule_note(break_rule_minutes, break_after_minutes) {
                p { class: "text-sub text-small", {note} }
            }
        }
    }
}

/// Where the optional note on the warning screen stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NoteState {
    #[default]
    Open,
    Saving,
    Saved,
    Failed,
}

/// The optional free-text field of the warning screens with its save button: a note on the
/// registration (E6) or the reason of an early or late stop. Nothing typed is not a mistake: the
/// text is optional and "OK" on the screen always skips it.
#[component]
fn NoteField(
    note: NoteState,
    label: String,
    placeholder: String,
    save_label: String,
    saved: String,
    on_note: EventHandler<String>,
) -> Element {
    let mut text = use_signal(String::new);
    let checked = check_free_text(&text.read()).map(|_| ());
    let can_save = note != NoteState::Saving && checked.is_ok();
    let hint = checked
        .err()
        .filter(|_| !text.read().trim().is_empty())
        .map(free_text_hint);
    let invalid = hint.is_some();
    rsx! {
        if note == NoteState::Saved {
            NoticeCard { icon: "check", {saved} }
        } else {
            div { class: "note-field",
                label { r#for: "clock-note", {label} }
                textarea {
                    id: "clock-note",
                    class: "note-input",
                    rows: "2",
                    maxlength: "{FREE_TEXT_MAX_CHARS}",
                    placeholder,
                    disabled: note == NoteState::Saving,
                    value: "{text}",
                    aria_invalid: invalid,
                    aria_describedby: invalid.then_some("clock-note-hint"),
                    oninput: move |e| text.set(e.value()),
                }
                if let Some(hint) = hint {
                    p { id: "clock-note-hint", class: "text-sub text-small", role: "status", {hint} }
                }
            }
            if note == NoteState::Failed {
                NoticeCard { icon: "alert-triangle", {fl!(LANGUAGE_LOADER, "clock-note-failed")} }
            }
            SecondaryButton {
                label: save_label,
                disabled: !can_save,
                onclick: move |_| on_note.call(text.read().trim().to_string()),
            }
        }
    }
}

/// "25 min vroeger dan je contract" for a stop outside the margin.
fn deviation_line(deviation: StopDeviation) -> String {
    let duration = format_duration(deviation.minutes());
    match deviation {
        StopDeviation::Early(_) => fl!(LANGUAGE_LOADER, "stop-dev-early-line", duration = duration),
        StopDeviation::Late(_) => fl!(LANGUAGE_LOADER, "stop-dev-late-line", duration = duration),
    }
}

/// E6: out-of-zone or no-location warning. Never blocks; the registration is kept. With
/// `on_note`, the employee may add one short explanation; "OK" always skips it. A stop that was
/// also early or late (`deviation`) says so on the same screen: one explanation covers both.
#[component]
pub fn OutOfZone(
    org_name: String,
    person_name: String,
    saved_time: String,
    #[props(default)] no_location: bool,
    /// For a reading that was too coarse: what its accuracy was, and how to get a precise one.
    #[props(default)]
    inaccurate: Option<String>,
    #[props(default)] howto: Option<String>,
    #[props(default)] stopped: bool,
    #[props(default)] deviation: Option<StopDeviation>,
    #[props(default)] note: NoteState,
    #[props(default)] on_note: Option<EventHandler<String>>,
    on_ok: EventHandler<()>,
) -> Element {
    let title = if no_location {
        fl!(LANGUAGE_LOADER, "zone-no-location-title")
    } else {
        fl!(LANGUAGE_LOADER, "zone-title")
    };
    let saved = if stopped {
        fl!(
            LANGUAGE_LOADER,
            "zone-saved-stop",
            time = saved_time.as_str()
        )
    } else {
        fl!(LANGUAGE_LOADER, "zone-saved-at", time = saved_time.as_str())
    };
    rsx! {
        Screen { org_name, person_name: Some(person_name),
            div { class: "icon-tile warn", Icon { name: "alert-triangle", size: 36 } }
            h1 { {title} }
            p { class: "text-sub", {saved} }
            if let Some(inaccurate) = inaccurate {
                p { class: "text-sub", {inaccurate} }
            }
            if let Some(howto) = howto {
                p { class: "text-sub", {howto} }
            }
            if let Some(deviation) = deviation {
                p { class: "text-sub", {deviation_line(deviation)} }
            }
            p { class: "text-sub", {fl!(LANGUAGE_LOADER, "zone-manager")} }
            if let Some(on_note) = on_note {
                NoteField {
                    note,
                    label: fl!(LANGUAGE_LOADER, "clock-note-label"),
                    placeholder: fl!(LANGUAGE_LOADER, "clock-note-placeholder"),
                    save_label: fl!(LANGUAGE_LOADER, "clock-note-save"),
                    saved: fl!(LANGUAGE_LOADER, "clock-note-saved"),
                    on_note,
                }
            }
            div { class: "spacer" }
            div { class: "actions",
                PrimaryButton { label: fl!(LANGUAGE_LOADER, "action-ok"), onclick: move |_| on_ok.call(()) }
            }
        }
    }
}

/// E6 variant: a stop in the zone that was early or late against the contract. The stop is kept;
/// the employee may say why, "OK" skips it.
#[component]
pub fn EarlyLateStop(
    org_name: String,
    person_name: String,
    deviation: StopDeviation,
    #[props(default)] note: NoteState,
    #[props(default)] on_note: Option<EventHandler<String>>,
    on_ok: EventHandler<()>,
) -> Element {
    let duration = format_duration(deviation.minutes());
    let title = match deviation {
        StopDeviation::Early(_) => {
            fl!(LANGUAGE_LOADER, "stop-dev-early-title", duration = duration)
        }
        StopDeviation::Late(_) => fl!(LANGUAGE_LOADER, "stop-dev-late-title", duration = duration),
    };
    rsx! {
        Screen { org_name, person_name: Some(person_name),
            div { class: "icon-tile warn", Icon { name: "alert-triangle", size: 36 } }
            h1 { {title} }
            p { class: "text-sub", {fl!(LANGUAGE_LOADER, "stop-dev-manager")} }
            if let Some(on_note) = on_note {
                NoteField {
                    note,
                    label: fl!(LANGUAGE_LOADER, "stop-dev-reason-label"),
                    placeholder: fl!(LANGUAGE_LOADER, "stop-dev-reason-placeholder"),
                    save_label: fl!(LANGUAGE_LOADER, "stop-dev-reason-save"),
                    saved: fl!(LANGUAGE_LOADER, "stop-dev-reason-saved"),
                    on_note,
                }
            }
            div { class: "spacer" }
            div { class: "actions",
                PrimaryButton { label: fl!(LANGUAGE_LOADER, "action-ok"), onclick: move |_| on_ok.call(()) }
            }
        }
    }
}

/// What to change about a note the server would refuse.
fn free_text_hint(error: FreeTextError) -> String {
    match error {
        FreeTextError::TooShort => fl!(LANGUAGE_LOADER, "free-text-too-short"),
        FreeTextError::TooLong => fl!(LANGUAGE_LOADER, "free-text-too-long"),
        FreeTextError::InvalidCharacters => fl!(LANGUAGE_LOADER, "free-text-invalid"),
    }
}

/// E7: day summary after STOP, with the optional install hint and the unread messages. The
/// heading is where the focus goes when the hint closes or the last message card goes away
/// (`.screen-title`), so it must be focusable.
#[component]
pub fn Stopped(
    org_name: String,
    person_name: String,
    started: String,
    stopped: String,
    break_minutes: u32,
    worked_minutes: u32,
    messages: Element,
    #[props(default)] install_hint: Option<InstallHint>,
    #[props(default)] on_install: EventHandler<()>,
    #[props(default)] on_install_later: EventHandler<()>,
) -> Element {
    let title = fl!(LANGUAGE_LOADER, "stopped-title", time = stopped.as_str());
    rsx! {
        Screen { org_name, person_name: Some(person_name),
            div { class: "icon-tile ok", Icon { name: "check", size: 36 } }
            h1 { class: "screen-title", tabindex: "-1", {title} }
            DaySummaryCard { started, stopped, break_minutes, worked_minutes }
            if let Some(hint) = install_hint {
                InstallHintCard { hint, on_install, on_install_later }
            }
            div { class: "spacer" }
            {messages}
            p { class: "text-sub", {fl!(LANGUAGE_LOADER, "stopped-bye")} }
            MyHoursLink {}
        }
    }
}

/// Shown while data is loading.
#[component]
pub fn Loading(org_name: String) -> Element {
    rsx! {
        Screen { org_name,
            Icon { name: "loader", size: 36 }
            p { class: "text-sub", role: "status", {fl!(LANGUAGE_LOADER, "common-loading")} }
        }
    }
}

/// Shown when loading failed: one sentence and one action.
#[component]
pub fn LoadFailed(org_name: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        Screen { org_name,
            div { class: "icon-tile warn", Icon { name: "alert-triangle", size: 36 } }
            p { class: "text-sub", role: "alert", {fl!(LANGUAGE_LOADER, "error-network")} }
            div { class: "spacer" }
            div { class: "actions",
                PrimaryButton { label: fl!(LANGUAGE_LOADER, "error-retry"), onclick: move |_| on_retry.call(()) }
            }
        }
    }
}
