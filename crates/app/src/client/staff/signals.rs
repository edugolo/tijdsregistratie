//! "Signalen": from when a missing start or stop needs attention. Admins set the organisation's
//! values under Instellingen › Organisatie; a school may override them, or switch the start signal
//! off, under Instellingen › Scholen ("Zoals de organisatie" by default).

use dioxus::prelude::*;
use domain::{FollowUpPeriod, MAX_DIFFERENCE_MARGIN_MINUTES};

use super::field::{Field, error_id};
use super::flow::{ErrorNotice, report_error};
use super::hours_fmt::{format_hhmm, parse_clock, parse_hhmm};
use super::icons::{Icon, IconKind};
use super::load::use_loaded;
use super::unsaved::use_unsaved;
use crate::api::setup::{SignalSettingsInput, save_signal_settings, signal_settings};
use crate::client::i18n::LANGUAGE_LOADER;
use i18n_embed_fl::fl;

/// Select value: the school follows the organisation.
pub const INHERIT: &str = "inherit";
/// Select value: the school sets its own value.
pub const OWN: &str = "own";
/// Select value of the start signal: the school switches it off.
pub const OFF: &str = "off";

/// What is wrong in the signal fields.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignalField {
    /// A start time is needed but the text is not a time.
    StartTime,
    /// The stop time is not between 1 minute and 24 hours.
    StopAfter,
    /// The margin on the difference is not a whole number of minutes from 0 to 60.
    Margin,
}

impl SignalField {
    fn error(self) -> String {
        match self {
            Self::StartTime => fl!(LANGUAGE_LOADER, "signal-err-start-time"),
            Self::StopAfter => fl!(LANGUAGE_LOADER, "signal-err-stop-after"),
            Self::Margin => fl!(LANGUAGE_LOADER, "signal-err-margin"),
        }
    }
}

/// The signal overrides a school stores. `missing_start_off` switches the start signal off; else
/// `missing_start_after` (`HH:MM`) is the school's own time; `missing_stop_after_minutes` its own
/// stop time; `None` means "as the organisation".
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SignalsForm {
    pub missing_start_off: bool,
    pub missing_start_after: Option<String>,
    pub missing_stop_after_minutes: Option<u32>,
    pub difference_margin_minutes: Option<u32>,
}

/// The organisation's signal values: the stop time is always set, a `None` start time switches
/// that signal off.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OrgSignalValues {
    pub missing_start_after: Option<String>,
    pub missing_stop_after_minutes: u32,
    pub difference_margin_minutes: u32,
}

/// A whole number of minutes from 0 to the largest margin.
pub fn parse_margin(text: &str) -> Option<u32> {
    text.trim()
        .parse::<u32>()
        .ok()
        .filter(|m| *m <= MAX_DIFFERENCE_MARGIN_MINUTES)
}

/// `12:00`-style text that is 1 minute to 24 hours, as minutes.
pub fn parse_stop_after(text: &str) -> Option<u32> {
    parse_hhmm(text).filter(|m| *m >= 1)
}

/// The time of a start signal as `<input type="time">` writes it, `HH:MM`.
pub fn parse_start_time(text: &str) -> Option<String> {
    parse_clock(text).map(|(h, m)| format!("{h:02}:{m:02}"))
}

/// The organisation's fields as typed: the start signal switched off, or on from a time.
#[derive(Clone, PartialEq, Debug)]
pub struct OrgSignals {
    pub start_off: bool,
    pub start_time: String,
    pub stop_after: String,
    pub margin: String,
}

impl OrgSignals {
    pub fn of(initial: &SignalSettingsInput) -> Self {
        Self {
            start_off: initial.missing_start_after.is_none(),
            start_time: initial
                .missing_start_after
                .clone()
                .unwrap_or_else(|| "10:00".to_string()),
            stop_after: format_hhmm(initial.missing_stop_after_minutes),
            margin: initial.difference_margin_minutes.to_string(),
        }
    }
}

/// Checks the organisation's fields; every problem is returned so all errors show at once.
pub fn validate_org(raw: &OrgSignals) -> Result<OrgSignalValues, Vec<SignalField>> {
    let mut wrong = Vec::new();
    let missing_start_after = if raw.start_off {
        None
    } else {
        match parse_start_time(&raw.start_time) {
            Some(time) => Some(time),
            None => {
                wrong.push(SignalField::StartTime);
                None
            }
        }
    };
    let missing_stop_after_minutes = parse_stop_after(&raw.stop_after).or_else(|| {
        wrong.push(SignalField::StopAfter);
        None
    });
    let difference_margin_minutes = parse_margin(&raw.margin).or_else(|| {
        wrong.push(SignalField::Margin);
        None
    });
    match (
        wrong.is_empty(),
        missing_stop_after_minutes,
        difference_margin_minutes,
    ) {
        (true, Some(missing_stop_after_minutes), Some(difference_margin_minutes)) => {
            Ok(OrgSignalValues {
                missing_start_after,
                missing_stop_after_minutes,
                difference_margin_minutes,
            })
        }
        _ => Err(wrong),
    }
}

/// A school's fields as typed: the start signal "as the organisation" ([`INHERIT`]), its own
/// value ([`OWN`]) or off ([`OFF`]); the stop signal and the margin on the difference "as the
/// organisation" or their own value.
#[derive(Clone, PartialEq, Debug)]
pub struct SchoolSignals {
    pub start: String,
    pub start_time: String,
    pub stop: String,
    pub stop_after: String,
    pub margin: String,
    pub margin_minutes: String,
}

impl Default for SchoolSignals {
    /// Everything as the organisation.
    fn default() -> Self {
        Self::of(false, None, None, None)
    }
}

impl SchoolSignals {
    /// The stored overrides of a school as the form shows them.
    pub fn of(
        missing_start_off: bool,
        missing_start_after: Option<&str>,
        missing_stop_after_minutes: Option<u32>,
        difference_margin_minutes: Option<u32>,
    ) -> Self {
        let start = if missing_start_off {
            OFF
        } else if missing_start_after.is_some() {
            OWN
        } else {
            INHERIT
        };
        Self {
            start: start.to_string(),
            start_time: missing_start_after.unwrap_or("10:00").to_string(),
            stop: if missing_stop_after_minutes.is_some() {
                OWN
            } else {
                INHERIT
            }
            .to_string(),
            stop_after: missing_stop_after_minutes.map_or_else(|| "12:00".to_string(), format_hhmm),
            margin: if difference_margin_minutes.is_some() {
                OWN
            } else {
                INHERIT
            }
            .to_string(),
            margin_minutes: difference_margin_minutes.unwrap_or(0).to_string(),
        }
    }

    /// Whether at least one value follows the organisation.
    pub fn follows_partly(&self) -> bool {
        self.start == INHERIT || self.stop == INHERIT || self.margin == INHERIT
    }
}

/// Checks a school's fields; a value that follows the organisation is not checked. Every problem
/// is returned so all errors show at once.
pub fn validate_school(raw: &SchoolSignals) -> Result<SignalsForm, Vec<SignalField>> {
    let mut wrong = Vec::new();
    let (missing_start_off, missing_start_after) = match raw.start.as_str() {
        OFF => (true, None),
        OWN => (
            false,
            match parse_start_time(&raw.start_time) {
                Some(time) => Some(time),
                None => {
                    wrong.push(SignalField::StartTime);
                    None
                }
            },
        ),
        _ => (false, None),
    };
    let missing_stop_after_minutes = match raw.stop.as_str() {
        OWN => parse_stop_after(&raw.stop_after).or_else(|| {
            wrong.push(SignalField::StopAfter);
            None
        }),
        _ => None,
    };
    let difference_margin_minutes = match raw.margin.as_str() {
        OWN => parse_margin(&raw.margin_minutes).or_else(|| {
            wrong.push(SignalField::Margin);
            None
        }),
        _ => None,
    };
    match wrong.is_empty() {
        true => Ok(SignalsForm {
            missing_start_off,
            missing_start_after,
            missing_stop_after_minutes,
            difference_margin_minutes,
        }),
        false => Err(wrong),
    }
}

/// The time from which a missing start counts, as `<input type="time">` writes it. A complete
/// time is written back as it is typed (so Enter submits what was typed) and again when the
/// browser commits it; an empty value never is: clearing one segment of a time input empties its
/// value, and writing that back would wipe the whole field.
#[component]
pub fn StartTimeInput(
    id: &'static str,
    value: String,
    #[props(default)] disabled: bool,
    #[props(default)] invalid: bool,
    #[props(default)] aria_label: Option<String>,
    on_change: EventHandler<String>,
) -> Element {
    rsx! {
        input {
            id,
            class: "st-input",
            r#type: "time",
            value,
            disabled,
            aria_label: aria_label.map(|l| l.to_string()),
            aria_invalid: invalid,
            aria_describedby: invalid.then(|| error_id(id)),
            oninput: move |e| {
                let text = e.value();
                if !text.is_empty() {
                    on_change.call(text);
                }
            },
            onchange: move |e| on_change.call(e.value()),
        }
    }
}

/// The time after which a missing stop counts, as `12:00` (hours and minutes).
#[component]
pub fn StopAfterInput(
    id: &'static str,
    value: String,
    #[props(default)] invalid: bool,
    #[props(default)] aria_label: Option<String>,
    on_input: EventHandler<String>,
) -> Element {
    rsx! {
        input {
            id,
            class: "st-input",
            r#type: "text",
            inputmode: "numeric",
            autocomplete: "off",
            placeholder: fl!(LANGUAGE_LOADER, "signal-stop-placeholder"),
            value,
            aria_label: aria_label.map(|l| l.to_string()),
            aria_invalid: invalid,
            aria_describedby: invalid.then(|| error_id(id)),
            oninput: move |e| on_input.call(e.value()),
        }
    }
}

/// The margin on the daily difference, in whole minutes.
#[component]
pub fn MarginInput(
    id: &'static str,
    value: String,
    #[props(default)] invalid: bool,
    #[props(default)] aria_label: Option<String>,
    on_input: EventHandler<String>,
) -> Element {
    rsx! {
        input {
            id,
            class: "st-input",
            r#type: "text",
            inputmode: "numeric",
            autocomplete: "off",
            value,
            aria_label: aria_label.map(|l| l.to_string()),
            aria_invalid: invalid,
            aria_describedby: invalid.then(|| error_id(id)),
            oninput: move |e| on_input.call(e.value()),
        }
    }
}

/// The translated name of a follow-up frequency.
pub fn follow_up_label(period: FollowUpPeriod) -> String {
    match period {
        FollowUpPeriod::Week => fl!(LANGUAGE_LOADER, "follow-up-week"),
        FollowUpPeriod::TwoWeeks => fl!(LANGUAGE_LOADER, "follow-up-two-weeks"),
        FollowUpPeriod::Month => fl!(LANGUAGE_LOADER, "follow-up-month"),
    }
}

/// The follow-up frequency of a select value; [`INHERIT`] and anything unknown is `None`.
pub fn parse_follow_up(value: &str) -> Option<FollowUpPeriod> {
    value.parse().ok()
}

/// The select of the follow-up frequency. With `inherit` a first option "as the organisation"
/// stands for `None`.
#[component]
pub fn FollowUpSelect(
    id: &'static str,
    value: Option<FollowUpPeriod>,
    #[props(default)] inherit: bool,
    on_change: EventHandler<Option<FollowUpPeriod>>,
) -> Element {
    rsx! {
        select {
            id,
            class: "st-input",
            onchange: move |e| on_change.call(parse_follow_up(&e.value())),
            // `selected` per option, like the other selects: a `value` on the select is applied
            // before its options exist and is lost.
            if inherit {
                option {
                    value: INHERIT,
                    selected: value.is_none(),
                    {fl!(LANGUAGE_LOADER, "signal-inherit")}
                }
            }
            for period in FollowUpPeriod::ALL {
                option {
                    key: "{period:?}",
                    value: period.as_str(),
                    selected: value == Some(period),
                    {follow_up_label(period)}
                }
            }
        }
    }
}

/// "Signalen" of the organisation (A0): a card with its own save button.
#[component]
pub fn SignalsCard() -> Element {
    let loaded = use_loaded(signal_settings);
    match loaded.get() {
        Some(initial) => rsx! { OrgSignalsForm { initial } },
        None if loaded.failed() => rsx! {
            p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} }
        },
        None => rsx! { p { class: "st-sub", {fl!(LANGUAGE_LOADER, "common-loading")} } },
    }
}

#[component]
fn OrgSignalsForm(initial: SignalSettingsInput) -> Element {
    let mut raw = use_signal(|| OrgSignals::of(&initial));
    let mut follow_up = use_signal(|| initial.follow_up_period);
    // What the server has, to tell unsaved input from saved.
    let mut saved_raw = use_signal(|| OrgSignals::of(&initial));
    let mut saved_follow_up = use_signal(|| initial.follow_up_period);
    use_unsaved("signal-settings", move || {
        *raw.read() != *saved_raw.read() || follow_up() != saved_follow_up()
    });
    let mut errors = use_signal(Vec::new);
    let mut busy = use_signal(|| false);
    let mut saved = use_signal(|| false);
    let message = use_signal(|| None::<String>);
    let has = |field| errors().contains(&field);
    rsx! {
        ErrorNotice { message }
        section { class: "st-card st-signals", aria_labelledby: "signals-title",
            h2 { id: "signals-title", {fl!(LANGUAGE_LOADER, "signal-title")} }
            p { class: "st-sub", {fl!(LANGUAGE_LOADER, "signal-intro")} }
            form {
                class: "st-form",
                novalidate: true,
                onsubmit: move |e| {
                    e.prevent_default();
                    saved.set(false);
                    match validate_org(&raw.read()) {
                        Ok(values) => {
                            errors.set(Vec::new());
                            busy.set(true);
                            let submitted = raw.read().clone();
                            let submitted_follow_up = follow_up();
                            spawn(async move {
                                match save_signal_settings(SignalSettingsInput {
                                    missing_start_after: values.missing_start_after,
                                    missing_stop_after_minutes: values.missing_stop_after_minutes,
                                    difference_margin_minutes: values.difference_margin_minutes,
                                    follow_up_period: follow_up(),
                                })
                                .await
                                {
                                    Ok(()) => {
                                        saved_raw.set(submitted);
                                        saved_follow_up.set(submitted_follow_up);
                                        saved.set(true);
                                    }
                                    Err(e) => report_error(&e, message),
                                }
                                busy.set(false);
                            });
                        }
                        Err(wrong) => errors.set(wrong),
                    }
                },
                div { class: "st-grid",
                    Field {
                        control_id: "signal-start-time",
                        label: fl!(LANGUAGE_LOADER, "signal-missing-start-after"),
                        error: has(SignalField::StartTime).then(|| SignalField::StartTime.error()),
                        div { class: "st-signal-start",
                            StartTimeInput {
                                id: "signal-start-time",
                                value: raw.read().start_time.clone(),
                                disabled: raw.read().start_off,
                                invalid: has(SignalField::StartTime),
                                on_change: move |text: String| {
                                    saved.set(false);
                                    raw.write().start_time = text;
                                },
                            }
                            label { class: "st-check-inline",
                                input {
                                    r#type: "checkbox",
                                    checked: raw.read().start_off,
                                    aria_label: fl!(LANGUAGE_LOADER, "signal-off-name"),
                                    oninput: move |e| {
                                        // Off has no time to get wrong.
                                        errors.write().retain(|f| *f != SignalField::StartTime);
                                        saved.set(false);
                                        raw.write().start_off = e.checked();
                                    },
                                }
                                {fl!(LANGUAGE_LOADER, "signal-off")}
                            }
                        }
                        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "signal-missing-start-hint")} }
                    }
                    Field {
                        control_id: "signal-stop-after",
                        label: fl!(LANGUAGE_LOADER, "signal-missing-stop-after"),
                        error: has(SignalField::StopAfter).then(|| SignalField::StopAfter.error()),
                        StopAfterInput {
                            id: "signal-stop-after",
                            value: raw.read().stop_after.clone(),
                            invalid: has(SignalField::StopAfter),
                            on_input: move |text: String| {
                                saved.set(false);
                                raw.write().stop_after = text;
                            },
                        }
                        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "signal-missing-stop-hint")} }
                    }
                    Field {
                        control_id: "signal-margin",
                        label: fl!(LANGUAGE_LOADER, "signal-margin"),
                        error: has(SignalField::Margin).then(|| SignalField::Margin.error()),
                        MarginInput {
                            id: "signal-margin",
                            value: raw.read().margin.clone(),
                            invalid: has(SignalField::Margin),
                            on_input: move |text: String| {
                                saved.set(false);
                                raw.write().margin = text;
                            },
                        }
                        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "signal-margin-hint")} }
                    }
                    Field {
                        control_id: "signal-follow-up",
                        label: fl!(LANGUAGE_LOADER, "follow-up-setting"),
                        FollowUpSelect {
                            id: "signal-follow-up",
                            value: Some(follow_up()),
                            on_change: move |period: Option<FollowUpPeriod>| {
                                saved.set(false);
                                follow_up.set(period.unwrap_or_default());
                            },
                        }
                        p { class: "st-sub", {fl!(LANGUAGE_LOADER, "follow-up-setting-hint")} }
                    }
                }
                div { class: "st-inline",
                    button {
                        class: "st-btn st-btn-tonal",
                        r#type: "submit",
                        disabled: busy(),
                        {fl!(LANGUAGE_LOADER, "setup-org-save")}
                    }
                    if saved() {
                        span { class: "st-sub", role: "status",
                            Icon { kind: IconKind::Check, size: 16 }
                            {fl!(LANGUAGE_LOADER, "setup-org-saved")}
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

    #[test]
    fn the_stop_time_reads_as_hours_and_minutes_from_one_minute() {
        assert_eq!(parse_stop_after("12:00"), Some(720));
        assert_eq!(parse_stop_after("0:01"), Some(1));
        assert_eq!(parse_stop_after("24:00"), Some(1440));
        assert_eq!(parse_stop_after("0:00"), None);
        assert_eq!(parse_stop_after(""), None);
        assert_eq!(
            parse_stop_after("12"),
            Some(720),
            "hours without minutes count"
        );
        assert_eq!(parse_stop_after("25:00"), None);
        assert_eq!(parse_stop_after("abc"), None);
    }

    #[test]
    fn a_start_time_has_two_digits_each() {
        assert_eq!(parse_start_time("07:05"), Some("07:05".into()));
        assert_eq!(parse_start_time(" 9:30 "), None);
        assert_eq!(parse_start_time("24:00"), None);
        assert_eq!(parse_start_time(""), None);
    }

    fn org(start_off: bool, start_time: &str, stop_after: &str) -> OrgSignals {
        OrgSignals {
            start_off,
            start_time: start_time.to_string(),
            stop_after: stop_after.to_string(),
            margin: "0".to_string(),
        }
    }

    #[test]
    fn the_margin_is_whole_minutes_from_zero_to_sixty() {
        assert_eq!(parse_margin("0"), Some(0));
        assert_eq!(parse_margin(" 5 "), Some(5));
        assert_eq!(parse_margin("60"), Some(60));
        for bad in ["61", "-1", "", "5.5", "abc"] {
            assert_eq!(parse_margin(bad), None, "{bad}");
        }
        let with = |margin: &str| OrgSignals {
            margin: margin.to_string(),
            ..org(false, "10:00", "12:00")
        };
        assert_eq!(
            validate_org(&with("5")).map(|v| v.difference_margin_minutes),
            Ok(5)
        );
        assert_eq!(validate_org(&with("61")), Err(vec![SignalField::Margin]));
        let school = SchoolSignals {
            margin: OWN.to_string(),
            margin_minutes: "7".into(),
            ..SchoolSignals::default()
        };
        assert_eq!(
            validate_school(&school).map(|s| s.difference_margin_minutes),
            Ok(Some(7))
        );
        let school = SchoolSignals {
            margin_minutes: "61".into(),
            ..school
        };
        assert_eq!(validate_school(&school), Err(vec![SignalField::Margin]));
        let inherit = SchoolSignals {
            margin: INHERIT.to_string(),
            ..school
        };
        assert_eq!(validate_school(&inherit), Ok(SignalsForm::default()));
        let raw = SchoolSignals::of(false, None, None, Some(0));
        assert_eq!(
            (raw.margin.as_str(), raw.margin_minutes.as_str()),
            (OWN, "0")
        );
    }

    #[test]
    fn the_organisation_form_validates_both_fields_at_once() {
        assert_eq!(
            validate_org(&org(false, "09:30", "10:00")),
            Ok(OrgSignalValues {
                missing_start_after: Some("09:30".into()),
                missing_stop_after_minutes: 600,
                difference_margin_minutes: 0,
            })
        );
        assert_eq!(
            validate_org(&org(true, "", "1:00")),
            Ok(OrgSignalValues {
                missing_start_after: None,
                missing_stop_after_minutes: 60,
                difference_margin_minutes: 0,
            }),
            "off ignores the time"
        );
        assert_eq!(
            validate_org(&org(false, "", "0:00")),
            Err(vec![SignalField::StartTime, SignalField::StopAfter])
        );
        assert_eq!(
            validate_org(&org(false, "10:00", "abc")),
            Err(vec![SignalField::StopAfter])
        );
    }

    #[test]
    fn a_school_follows_the_organisation_sets_its_own_values_or_switches_the_start_off() {
        assert_eq!(
            validate_school(&SchoolSignals::default()),
            Ok(SignalsForm::default())
        );
        let own = SchoolSignals {
            start: OWN.to_string(),
            start_time: "08:45".into(),
            stop: OWN.to_string(),
            stop_after: "11:30".into(),
            margin: INHERIT.to_string(),
            margin_minutes: "0".into(),
        };
        assert_eq!(
            validate_school(&own),
            Ok(SignalsForm {
                missing_start_off: false,
                missing_start_after: Some("08:45".into()),
                missing_stop_after_minutes: Some(690),
                difference_margin_minutes: None,
            })
        );
        let own = SchoolSignals {
            stop: INHERIT.to_string(),
            stop_after: "wrong".into(),
            ..own
        };
        assert_eq!(
            validate_school(&own),
            Ok(SignalsForm {
                missing_start_off: false,
                missing_start_after: Some("08:45".into()),
                missing_stop_after_minutes: None,
                difference_margin_minutes: None,
            }),
            "an inherited value is not checked"
        );
        let own = SchoolSignals {
            start_time: "x".into(),
            ..own
        };
        assert_eq!(validate_school(&own), Err(vec![SignalField::StartTime]));
        let own = SchoolSignals {
            start: INHERIT.to_string(),
            start_time: "x".into(),
            ..own
        };
        assert_eq!(validate_school(&own), Ok(SignalsForm::default()));
        let off = SchoolSignals {
            start: OFF.to_string(),
            start_time: "x".into(),
            ..own
        };
        assert_eq!(
            validate_school(&off),
            Ok(SignalsForm {
                missing_start_off: true,
                ..SignalsForm::default()
            }),
            "off ignores the time"
        );
        let both = SchoolSignals {
            start: OFF.to_string(),
            stop: OWN.to_string(),
            stop_after: "10:00".into(),
            margin: OWN.to_string(),
            ..off
        };
        assert!(!both.follows_partly(), "nothing follows the organisation");
        assert!(SchoolSignals::default().follows_partly());
    }

    #[test]
    fn stored_overrides_come_back_as_the_school_fields() {
        let raw = SchoolSignals::of(false, None, None, None);
        assert_eq!(raw, SchoolSignals::default());
        assert_eq!(
            (raw.start_time.as_str(), raw.stop_after.as_str()),
            ("10:00", "12:00")
        );
        let raw = SchoolSignals::of(false, Some("09:15"), Some(600), None);
        assert_eq!((raw.start.as_str(), raw.stop.as_str()), (OWN, OWN));
        assert_eq!(
            (raw.start_time.as_str(), raw.stop_after.as_str()),
            ("09:15", "10:00")
        );
        let raw = SchoolSignals::of(false, None, Some(30), None);
        assert_eq!((raw.start.as_str(), raw.stop.as_str()), (INHERIT, OWN));
        let raw = SchoolSignals::of(true, None, None, None);
        assert_eq!(raw.start.as_str(), OFF);
        assert!(
            raw.follows_partly(),
            "the stop still follows the organisation"
        );
        assert!(!SchoolSignals::of(true, None, Some(30), Some(5)).follows_partly());
    }

    #[test]
    fn the_organisation_fields_come_back_from_the_settings() {
        let on = SignalSettingsInput {
            missing_start_after: Some("09:15".into()),
            missing_stop_after_minutes: 600,
            difference_margin_minutes: 0,
            follow_up_period: FollowUpPeriod::Week,
        };
        assert_eq!(OrgSignals::of(&on), org(false, "09:15", "10:00"));
        let off = SignalSettingsInput {
            missing_start_after: None,
            missing_stop_after_minutes: 720,
            difference_margin_minutes: 5,
            follow_up_period: FollowUpPeriod::Month,
        };
        assert_eq!(
            OrgSignals {
                margin: "0".into(),
                ..OrgSignals::of(&off)
            },
            org(true, "10:00", "12:00")
        );
        assert_eq!(OrgSignals::of(&off).margin, "5");
    }

    #[test]
    fn a_follow_up_select_value_is_a_period_or_the_organisation() {
        assert_eq!(parse_follow_up("two_weeks"), Some(FollowUpPeriod::TwoWeeks));
        assert_eq!(parse_follow_up("month"), Some(FollowUpPeriod::Month));
        assert_eq!(parse_follow_up(INHERIT), None);
        assert_eq!(parse_follow_up(""), None);
    }
}
