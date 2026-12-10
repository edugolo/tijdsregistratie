//! "Berichten" view next to the people list: write a message to one person, one school or
//! everyone, and the list of sent messages with how many recipients read them. The pure helpers
//! come first; the server checks everything again.

use dioxus::prelude::*;
use uuid::Uuid;

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, report_error};
use super::free_text::FreeText;
use super::icons::{Icon, IconKind};
use super::layout::use_staff_context;
use super::load::{Skeleton, use_loaded};
use super::map::{matches_query, school_names};
use super::people::Confirmable;
use super::timing::{date_label, time_label};
use crate::api::messages::{
    AudienceDto, SentMessageDto, send_message, sent_messages, withdraw_message,
};
use crate::api::staff::{PersonRowDto, people as fetch_people};
use crate::client::i18n::LANGUAGE_LOADER;
use domain::{FreeTextError, MESSAGE_MAX_CHARS, check_message};
use i18n_embed_fl::fl;

/// The URL of the people list, and of the messages view next to it.
pub const LIST_VIEW: &str = "/beheer/mensen";
pub const MESSAGES_VIEW: &str = "/beheer/mensen?view=berichten";

/// The `view` query value of the messages view.
const VIEW: &str = "berichten";

/// Whether the `view` query asks for the messages view.
pub fn is_messages_view(view: Option<&str>) -> bool {
    view == Some(VIEW)
}

/// Who a new message goes to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum To {
    Person,
    Site,
    Everyone,
}

impl To {
    /// The choices in display order; "Iedereen" only for HR and admins (the server refuses it
    /// for a manager).
    pub fn choices(everyone: bool) -> Vec<To> {
        let mut choices = vec![To::Person, To::Site];
        if everyone {
            choices.push(To::Everyone);
        }
        choices
    }

    pub fn label(self) -> String {
        match self {
            To::Person => fl!(LANGUAGE_LOADER, "msg-to-person"),
            To::Site => fl!(LANGUAGE_LOADER, "msg-to-site"),
            To::Everyone => fl!(LANGUAGE_LOADER, "msg-to-all"),
        }
    }
}

/// What is wrong with a message the server would refuse.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Problem {
    Person,
    Site,
    Empty,
    Long,
    Chars,
}

impl Problem {
    /// In plain words.
    pub fn text(self) -> String {
        match self {
            Problem::Person => fl!(LANGUAGE_LOADER, "msg-err-person"),
            Problem::Site => fl!(LANGUAGE_LOADER, "msg-err-site"),
            Problem::Empty => fl!(LANGUAGE_LOADER, "msg-err-empty"),
            Problem::Long => fl!(LANGUAGE_LOADER, "msg-err-long"),
            Problem::Chars => fl!(LANGUAGE_LOADER, "free-text-invalid"),
        }
    }
}

/// The audience as the server takes it, or what is missing.
pub fn audience(to: To, person: Option<Uuid>, site: Option<Uuid>) -> Result<AudienceDto, Problem> {
    match to {
        To::Person => person
            .map(|person_id| AudienceDto::Person { person_id })
            .ok_or(Problem::Person),
        To::Site => site
            .map(|site_id| AudienceDto::Site { site_id })
            .ok_or(Problem::Site),
        To::Everyone => Ok(AudienceDto::Organisation),
    }
}

/// Characters of the body as the server counts them: after trimming.
pub fn char_count(body: &str) -> usize {
    body.trim().chars().count()
}

/// The body trimmed, when the server accepts it.
pub fn check_body(body: &str) -> Result<String, Problem> {
    check_message(body)
        .map(str::to_string)
        .map_err(|e| match e {
            FreeTextError::TooShort => Problem::Empty,
            FreeTextError::TooLong => Problem::Long,
            FreeTextError::InvalidCharacters => Problem::Chars,
        })
}

/// What is wrong with a message as typed: the audience, the body, or both at once.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Problems {
    pub to: Option<Problem>,
    pub body: Option<Problem>,
}

/// The checked message, or everything that is wrong with it.
pub fn check(
    to: To,
    person: Option<Uuid>,
    site: Option<Uuid>,
    body: &str,
) -> Result<(AudienceDto, String), Problems> {
    match (audience(to, person, site), check_body(body)) {
        (Ok(who), Ok(text)) => Ok((who, text)),
        (who, text) => Err(Problems {
            to: who.err(),
            body: text.err(),
        }),
    }
}

/// The people the picker offers: active, within the sender's sites (a person only reached
/// through a steering group gets no message), and not the sender (nobody writes to themselves).
pub fn pickable(people: &[PersonRowDto], me: Uuid) -> Vec<PersonRowDto> {
    people
        .iter()
        .filter(|p| p.active && p.site_reach && p.id != me)
        .cloned()
        .collect()
}

/// The most names the picker shows.
pub const PICKER_SHOWN: usize = 8;

/// Id of the character counter under the body, which describes the field.
const COUNT_ID: &str = "message-body-count";
/// The compose title names the form; the visible "Aan" names the radiogroup.
const TITLE_ID: &str = "message-title";
const AUDIENCE_ID: &str = "message-audience-label";

/// The people the picker shows for `query`: who match, in the order of the list, at most
/// [`PICKER_SHOWN`].
pub fn picker_matches(people: &[PersonRowDto], query: &str) -> Vec<PersonRowDto> {
    people
        .iter()
        .filter(|p| matches_query(&p.name, query))
        .take(PICKER_SHOWN)
        .cloned()
        .collect()
}

/// "Aan Fatima El Amrani", "Aan BS De Linde" or "Aan iedereen".
pub fn audience_label(message: &SentMessageDto) -> String {
    let name = match message.audience {
        AudienceDto::Person { .. } => message.person_name.as_deref().unwrap_or_default(),
        AudienceDto::Site { .. } => message.site_name.as_deref().unwrap_or_default(),
        AudienceDto::Organisation => return fl!(LANGUAGE_LOADER, "msg-to-everyone"),
    };
    fl!(LANGUAGE_LOADER, "msg-to-name", name = name)
}

/// Whether the signed-in person may withdraw a message now: the author, HR and admins, and
/// only a message that still stands.
pub fn may_withdraw(message: &SentMessageDto, me: Uuid, everywhere: bool) -> bool {
    message.withdrawn_at.is_none() && (message.author_id == me || everywhere)
}

/// The "Berichten" view: the compose card, then the school filter and the sent messages.
#[component]
pub fn MessagesView(
    filter: Element,
    site_filter: Signal<Option<Uuid>>,
    /// A person the "Bericht sturen" button of the panel chose.
    preselected: Option<Uuid>,
) -> Element {
    let mut generation = use_signal(|| 0u32);
    rsx! {
        ComposeForm { preselected, on_sent: move |_| generation += 1 }
        SentList { filter, site_filter, generation }
    }
}

#[component]
fn ComposeForm(preselected: Option<Uuid>, on_sent: EventHandler<()>) -> Element {
    let ctx = use_staff_context();
    let everyone = ctx.can_view_all_sites();
    // Everyone in scope for the picker: the school filter of the page limits the list, not who
    // may get a message.
    let people = use_loaded(move || fetch_people(None, None));
    let mut preselected = use_signal(|| preselected);
    let mut to = use_signal(|| To::Person);
    let mut person = use_signal(|| None::<PersonRowDto>);
    let mut query = use_signal(String::new);
    // One school in scope needs no choice.
    let mut site = use_signal(|| match ctx.sites.as_slice() {
        [only] => Some(only.id),
        _ => None,
    });
    let mut body = use_signal(String::new);
    // Each half has its own problem and clears it when its own field changes, so everything
    // that is wrong shows at once.
    let mut to_problem = use_signal(|| None::<Problem>);
    let mut body_problem = use_signal(|| None::<Problem>);
    let mut busy = use_signal(|| false);
    let mut sent = use_signal(|| false);
    let message = use_signal(|| None::<String>);

    let offered = pickable(&people.get().unwrap_or_default(), ctx.person_id);
    let chosen = person()
        .or_else(|| preselected().and_then(|id| offered.iter().find(|p| p.id == id).cloned()));
    let matches = picker_matches(&offered, &query.read());
    let used = char_count(&body.read());
    let to_error = to_problem().map(Problem::text);
    let body_error = body_problem().map(Problem::text);
    let to_invalid = to_error.is_some();
    let body_invalid = body_error.is_some();

    rsx! {
        ErrorNotice { message }
        form {
            class: "st-card st-form",
            novalidate: true,
            aria_labelledby: TITLE_ID,
            onsubmit: move |e| {
                e.prevent_default();
                // A second submit while the message is on its way is ignored.
                if busy() {
                    return;
                }
                sent.set(false);
                let checked = check(to(), chosen.as_ref().map(|p| p.id), site(), &body.read());
                let found = checked.as_ref().err().copied().unwrap_or_default();
                to_problem.set(found.to);
                body_problem.set(found.body);
                let Ok((who, text)) = checked else {
                    return;
                };
                busy.set(true);
                spawn(async move {
                    match send_message(who, text).await {
                        Ok(_) => {
                            body.set(String::new());
                            person.set(None);
                            preselected.set(None);
                            sent.set(true);
                            on_sent.call(());
                        }
                        Err(e) => report_error(&e, message),
                    }
                    busy.set(false);
                });
            },
            h2 { id: TITLE_ID, {fl!(LANGUAGE_LOADER, "msg-compose-title")} }
            // Always in the page, so a screen reader announces "Verstuurd." when it appears.
            div { class: "st-status", role: "status", aria_atomic: "true",
                if sent() {
                    div { class: "st-notice st-notice-ok",
                        Icon { kind: IconKind::Check, size: 20 }
                        p { {fl!(LANGUAGE_LOADER, "msg-sent")} }
                    }
                }
            }
            div { class: "st-field", role: "radiogroup", aria_labelledby: AUDIENCE_ID,
                span { id: AUDIENCE_ID, {fl!(LANGUAGE_LOADER, "msg-audience")} }
                div { class: "st-segmented",
                    for option in To::choices(everyone) {
                        label {
                            key: "{option:?}",
                            class: if option == to() { "st-seg st-seg-on" } else { "st-seg" },
                            input {
                                r#type: "radio",
                                name: "message-to",
                                checked: option == to(),
                                onchange: move |_| {
                                    to.set(option);
                                    to_problem.set(None);
                                    sent.set(false);
                                },
                            }
                            if option == to() {
                                Icon { kind: IconKind::Check, size: 14 }
                            }
                            {option.label()}
                        }
                    }
                }
            }
            match to() {
                To::Person => rsx! {
                    PersonPicker {
                        chosen: chosen.clone(),
                        matches,
                        loading: people.get().is_none() && !people.failed(),
                        failed: people.failed(),
                        query,
                        on_query: move |text| query.set(text),
                        on_choose: move |picked| {
                            person.set(Some(picked));
                            to_problem.set(None);
                        },
                        on_clear: move |_| {
                            person.set(None);
                            preselected.set(None);
                            query.set(String::new());
                        },
                    }
                    if let Some(text) = to_error {
                        span { class: "st-error", role: "alert",
                            Icon { kind: IconKind::Alert, size: 14 }
                            {text}
                        }
                    }
                },
                To::Site => rsx! {
                    Field {
                        control_id: "message-site",
                        label: fl!(LANGUAGE_LOADER, "people-add-site"),
                        error: to_error.clone(),
                        select {
                            id: "message-site",
                            class: "st-input",
                            aria_invalid: to_invalid,
                            aria_describedby: to_invalid.then(|| error_id("message-site")),
                            onchange: move |e| {
                                site.set(Uuid::parse_str(&e.value()).ok());
                                to_problem.set(None);
                            },
                            if ctx.sites.len() != 1 {
                                option { value: "", selected: site().is_none(),
                                    {fl!(LANGUAGE_LOADER, "msg-pick-site")}
                                }
                            }
                            for option in ctx.sites.iter() {
                                option {
                                    key: "{option.id}",
                                    value: "{option.id}",
                                    selected: site() == Some(option.id),
                                    "{option.name}"
                                }
                            }
                        }
                    }
                },
                To::Everyone => rsx! {
                    p { class: "st-sub", {fl!(LANGUAGE_LOADER, "msg-to-all-hint")} }
                },
            }
            Field {
                control_id: "message-body",
                label: fl!(LANGUAGE_LOADER, "msg-body-label"),
                error: body_error.clone(),
                textarea {
                    id: "message-body",
                    class: "st-input st-textarea",
                    rows: "5",
                    autocomplete: "off",
                    aria_invalid: body_invalid,
                    aria_describedby: if body_invalid {
                        format!("{} {COUNT_ID}", error_id("message-body"))
                    } else {
                        COUNT_ID.to_string()
                    },
                    value: "{body}",
                    oninput: move |e| {
                        body.set(e.value());
                        body_problem.set(None);
                        sent.set(false);
                    },
                }
            }
            p {
                id: "{COUNT_ID}",
                class: if used > MESSAGE_MAX_CHARS { "st-sub st-error st-count" } else { "st-sub st-count" },
                "aria-live": "polite",
                {fl!(LANGUAGE_LOADER, "msg-char-count", used = used, max = MESSAGE_MAX_CHARS)}
            }
            div { class: "st-inline",
                button {
                    class: "st-btn",
                    r#type: "submit",
                    // Not `disabled`, which would drop the focus: it says so, and the form
                    // ignores a submit meanwhile. `aria-busy` while the message is on its way,
                    // like the "Gelezen" of a card.
                    "aria-disabled": "{busy()}",
                    "aria-busy": "{busy()}",
                    {fl!(LANGUAGE_LOADER, "msg-send")}
                }
            }
        }
    }
}

/// Chooses one person: a name search over everyone in scope, or the chosen name with "Wijzigen".
#[component]
fn PersonPicker(
    chosen: Option<PersonRowDto>,
    matches: Vec<PersonRowDto>,
    loading: bool,
    failed: bool,
    query: Signal<String>,
    on_query: EventHandler<String>,
    on_choose: EventHandler<PersonRowDto>,
    on_clear: EventHandler<()>,
) -> Element {
    let Some(chosen) = chosen else {
        return rsx! {
            div { class: "st-field",
                label { r#for: "message-person", {fl!(LANGUAGE_LOADER, "msg-person-label")} }
                input {
                    id: "message-person",
                    class: "st-input st-search",
                    r#type: "search",
                    autocomplete: "off",
                    placeholder: fl!(LANGUAGE_LOADER, "people-search"),
                    value: "{query}",
                    oninput: move |e| on_query.call(e.value()),
                }
                if loading {
                    Skeleton { rows: 3 }
                } else if failed {
                    p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
                } else if matches.is_empty() {
                    p { class: "st-sub", {fl!(LANGUAGE_LOADER, "people-empty")} }
                } else {
                    ul { class: "st-list st-card",
                        for person in matches {
                            li { key: "{person.id}", class: "st-row-item",
                                button {
                                    class: "st-row st-row-button",
                                    r#type: "button",
                                    onclick: move |_| on_choose.call(person.clone()),
                                    span { class: "st-row-name", "{person.name}" }
                                    span { class: "st-row-school", {school_names(&person)} }
                                }
                            }
                        }
                    }
                }
            }
        };
    };
    rsx! {
        div { class: "st-field",
            span { {fl!(LANGUAGE_LOADER, "msg-person-label")} }
            div { class: "st-inline",
                span { class: "st-chip st-chip-secondary",
                    Icon { kind: IconKind::Check, size: 14 }
                    {chosen.name}
                }
                button {
                    class: "st-btn st-btn-text",
                    r#type: "button",
                    onclick: move |_| on_clear.call(()),
                    {fl!(LANGUAGE_LOADER, "msg-person-change")}
                }
            }
        }
    }
}

/// The sent messages, newest first, with the school filter above them.
#[component]
fn SentList(
    filter: Element,
    site_filter: Signal<Option<Uuid>>,
    generation: Signal<u32>,
) -> Element {
    let ctx = use_staff_context();
    // Loads again after every send or withdrawal.
    let sent = use_loaded(move || {
        generation();
        sent_messages(site_filter())
    });
    rsx! {
        h2 { {fl!(LANGUAGE_LOADER, "msg-sent-list")} }
        {filter}
        match sent.get() {
            Some(list) if list.is_empty() => rsx! {
                p { class: "st-sub", {fl!(LANGUAGE_LOADER, "msg-sent-empty")} }
            },
            Some(list) => rsx! {
                ul { class: "st-list st-card",
                    for message in list {
                        SentRow {
                            key: "{message.id}",
                            message,
                            me: ctx.person_id,
                            everywhere: ctx.can_view_all_sites(),
                            on_changed: move |_| {
                                let mut next = generation;
                                next += 1;
                            },
                        }
                    }
                }
            },
            None if sent.failed() => rsx! {
                p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
            },
            None => rsx! { Skeleton { rows: 4 } },
        }
    }
}

/// One sent message: who it goes to, by whom and when, how many read it, the text, and
/// "Intrekken" for whoever may.
#[component]
fn SentRow(
    message: SentMessageDto,
    me: Uuid,
    everywhere: bool,
    on_changed: EventHandler<()>,
) -> Element {
    let mut asking = use_signal(|| false);
    let mut withdrawing = use_signal(|| false);
    let error = use_signal(|| None::<String>);
    let id = message.id;
    rsx! {
        li { class: "st-row st-sent",
            div { class: "st-sent-head",
                strong { {audience_label(&message)} }
                span { class: "st-chip st-chip-neutral",
                    {fl!(
                        LANGUAGE_LOADER,
                        "msg-read-count",
                        read = message.read_count,
                        total = message.recipient_count
                    )}
                }
                if let Some(at) = message.withdrawn_at {
                    span { class: "st-chip st-chip-warn",
                        Icon { kind: IconKind::Alert, size: 14 }
                        {fl!(LANGUAGE_LOADER, "msg-withdrawn", date = date_label(at), time = time_label(at))}
                    }
                }
            }
            p { class: "st-sub",
                {fl!(
                    LANGUAGE_LOADER,
                    "msg-by",
                    name = message.author_name.as_str(),
                    date = date_label(message.created_at),
                    time = time_label(message.created_at)
                )}
            }
            match &message.body {
                Some(text) => rsx! {
                    FreeText { class: "st-sent-text", text: text.clone() }
                },
                None => rsx! {
                    p { class: "st-sub", {fl!(LANGUAGE_LOADER, "msg-purged")} }
                },
            }
            if may_withdraw(&message, me, everywhere) {
                ErrorNotice { message: error }
                Confirmable {
                    label: fl!(LANGUAGE_LOADER, "msg-withdraw"),
                    asking: asking(),
                    on_ask: move |_| asking.set(true),
                    on_cancel: move |_| asking.set(false),
                    on_confirm: move |_| {
                        // A second confirm while the withdrawal is on its way does nothing.
                        if withdrawing() {
                            return;
                        }
                        asking.set(false);
                        withdrawing.set(true);
                        spawn(async move {
                            match withdraw_message(id).await {
                                Ok(()) => on_changed.call(()),
                                Err(e) => report_error(&e, error),
                            }
                            withdrawing.set(false);
                        });
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn person(name: &str, n: u128, active: bool) -> PersonRowDto {
        PersonRowDto {
            id: id(n),
            name: name.to_string(),
            active,
            device_linked: false,
            can_manage: true,
            can_schedule: true,
            site_reach: true,
            roles: vec![],
        }
    }

    fn sent(audience: AudienceDto, author: u128, withdrawn: bool) -> SentMessageDto {
        SentMessageDto {
            id: id(0xAA00),
            audience,
            person_name: Some("Fatima El Amrani".to_string()),
            site_name: Some("BS De Linde".to_string()),
            author_id: id(author),
            author_name: "Hanna Hr".to_string(),
            created_at: 0,
            withdrawn_at: withdrawn.then_some(0),
            recipient_count: 12,
            read_count: 3,
            body: Some("Morgen speelpleinwerking om 9 uur.".to_string()),
        }
    }

    #[test]
    fn the_view_is_named_in_the_query() {
        assert!(is_messages_view(Some("berichten")));
        assert!(!is_messages_view(Some("Berichten")));
        assert!(!is_messages_view(Some("")));
        assert!(!is_messages_view(None));
    }

    #[test]
    fn only_hr_and_admin_choose_everyone() {
        assert_eq!(To::choices(false), vec![To::Person, To::Site]);
        assert_eq!(To::choices(true), vec![To::Person, To::Site, To::Everyone]);
        assert_eq!(To::Person.label(), "Eén persoon");
        assert_eq!(To::Site.label(), "Eén vestiging");
        assert_eq!(To::Everyone.label(), "Iedereen");
    }

    #[test]
    fn a_person_message_needs_a_person_and_a_school_message_a_school() {
        let everyone = audience(To::Everyone, None, None);
        assert_eq!(everyone, Ok(AudienceDto::Organisation));
        assert_eq!(
            audience(To::Person, None, Some(id(7))),
            Err(Problem::Person)
        );
        assert_eq!(
            audience(To::Person, Some(id(5)), Some(id(7))),
            Ok(AudienceDto::Person { person_id: id(5) })
        );
        assert_eq!(audience(To::Site, Some(id(5)), None), Err(Problem::Site));
        assert_eq!(
            audience(To::Site, Some(id(5)), Some(id(7))),
            Ok(AudienceDto::Site { site_id: id(7) })
        );
    }

    #[test]
    fn the_body_follows_the_rule_of_the_server() {
        assert_eq!(check_body("   "), Err(Problem::Empty));
        assert_eq!(check_body("\n"), Err(Problem::Empty));
        assert_eq!(check_body(" abc\u{200B}"), Err(Problem::Chars));
        assert_eq!(check_body(&"x".repeat(1001)), Err(Problem::Long));
        assert_eq!(
            check_body("  Morgen om 9 uur.  "),
            Ok("Morgen om 9 uur.".to_string())
        );
        let longest = "x".repeat(1000);
        assert_eq!(check_body(&longest), Ok(longest));
        // Characters, not bytes.
        assert!(check_body(&"é".repeat(1000)).is_ok());
    }

    #[test]
    fn the_counter_counts_characters_after_trimming() {
        assert_eq!(char_count(""), 0);
        assert_eq!(char_count("  abc\n"), 3);
        assert_eq!(char_count(&"gé".repeat(500)), 1000);
        assert_eq!(char_count(&"x".repeat(1001)), MESSAGE_MAX_CHARS + 1);
    }

    #[test]
    fn problems_have_plain_words() {
        assert_eq!(Problem::Person.text(), "Kies een persoon.");
        assert_eq!(Problem::Site.text(), "Kies een vestiging.");
        assert_eq!(Problem::Empty.text(), "Schrijf een bericht.");
        assert_eq!(Problem::Long.text(), "Je bericht is te lang.");
        assert_eq!(
            Problem::Chars.text(),
            fl!(LANGUAGE_LOADER, "free-text-invalid")
        );
    }

    #[test]
    fn everything_that_is_wrong_shows_at_once() {
        assert_eq!(
            check(To::Person, None, Some(id(7)), "  "),
            Err(Problems {
                to: Some(Problem::Person),
                body: Some(Problem::Empty),
            })
        );
        assert_eq!(
            check(To::Site, Some(id(5)), None, &"x".repeat(1001)),
            Err(Problems {
                to: Some(Problem::Site),
                body: Some(Problem::Long),
            })
        );
        // Only what is wrong is reported.
        assert_eq!(
            check(To::Everyone, None, None, "\n"),
            Err(Problems {
                to: None,
                body: Some(Problem::Empty),
            })
        );
        assert_eq!(
            check(To::Site, Some(id(5)), Some(id(7)), "  "),
            Err(Problems {
                to: None,
                body: Some(Problem::Empty),
            })
        );
        assert_eq!(
            check(To::Site, Some(id(5)), Some(id(7)), "  Morgen.  "),
            Ok((AudienceDto::Site { site_id: id(7) }, "Morgen.".to_string(),))
        );
    }

    #[test]
    fn the_picker_offers_active_others_only() {
        let people = [
            person("Fatima El Amrani", 1, true),
            person("Ian Inactive", 2, false),
            person("Mia Manager", 3, true),
        ];
        let offered: Vec<Uuid> = pickable(&people, id(3)).iter().map(|p| p.id).collect();
        assert_eq!(offered, [id(1)]);
    }

    #[test]
    fn the_picker_shows_the_matching_people_up_to_eight() {
        let mut people: Vec<PersonRowDto> = (0..12)
            .map(|n| person(&format!("Piet {n}"), n + 1, true))
            .collect();
        people.push(person("Fatima El Amrani", 99, true));
        let shown = picker_matches(&people, "p");
        assert_eq!(shown.len(), PICKER_SHOWN);
        assert!(shown.iter().all(|p| p.name.starts_with("Piet")));
        let shown = picker_matches(&people, "fat");
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].name, "Fatima El Amrani");
        assert!(picker_matches(&people, "niemand").is_empty());
    }

    #[test]
    fn the_audience_has_a_short_label() {
        let m = sent(AudienceDto::Person { person_id: id(1) }, 2, false);
        assert_eq!(audience_label(&m), "Aan Fatima El Amrani");
        let m = sent(AudienceDto::Site { site_id: id(3) }, 2, false);
        assert_eq!(audience_label(&m), "Aan BS De Linde");
        let m = sent(AudienceDto::Organisation, 2, false);
        assert_eq!(audience_label(&m), "Aan iedereen");
    }

    #[test]
    fn only_the_author_hr_and_an_admin_withdraw_a_standing_message() {
        let me = id(10);
        let own = sent(AudienceDto::Organisation, 10, false);
        assert!(may_withdraw(&own, me, false));
        let foreign = sent(AudienceDto::Organisation, 20, false);
        assert!(!may_withdraw(&foreign, me, false), "another manager");
        assert!(may_withdraw(&foreign, me, true), "HR and admins");
        let withdrawn = sent(AudienceDto::Organisation, 10, true);
        assert!(!may_withdraw(&withdrawn, me, true));
    }
}
