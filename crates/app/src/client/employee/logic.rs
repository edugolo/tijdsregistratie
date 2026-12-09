//! Pure helpers for the employee flow (no UI, no browser).

use chrono::{DateTime, Timelike, Utc};
use dioxus::prelude::ServerFnError;
use domain::{EventKind, StopDeviation, ZoneStatus};
use uuid::Uuid;

use super::env::PasskeyError;
use crate::api::auth::Me;
use crate::client::i18n::{LANGUAGE_LOADER, format_distance, format_time};
use i18n_embed_fl::fl;

/// The enrollment code in a URL fragment (`#<code>`); `None` when there is none. The code lives
/// in the fragment because browsers never send it to servers, proxies or `Referer` headers.
pub fn token_from_hash(hash: &str) -> Option<String> {
    let code = hash.strip_prefix('#').unwrap_or(hash).trim();
    (!code.is_empty()).then(|| code.to_string())
}

/// Whole minutes between `started` and `now`; never negative.
pub fn elapsed_minutes(started: DateTime<Utc>, now: DateTime<Utc>) -> u32 {
    u32::try_from((now - started).num_minutes().max(0)).unwrap_or(u32::MAX)
}

/// `07:42` for any time of day.
pub fn clock_text(time: &impl Timelike) -> String {
    format_time(time.hour(), time.minute())
}

/// `07:42` in the browser's local time zone.
pub fn local_text(at: DateTime<Utc>) -> String {
    clock_text(&at.with_timezone(&chrono::Local))
}

/// Which standard warning to show after an accepted registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneNotice {
    OutOfZone,
    NoLocation,
    /// A reading came, but too coarse to tell where the person is.
    Inaccurate {
        /// The accuracy radius of the reading that was sent, in whole metres.
        accuracy_m: u32,
    },
}

/// `None` when the person was in the zone. `accuracy_m` is the accuracy of the reading the app
/// sent: a coarse reading says so (with the how-to), no reading at all is "we do not know where
/// you are".
pub fn zone_notice(status: ZoneStatus, accuracy_m: Option<f64>) -> Option<ZoneNotice> {
    match status {
        ZoneStatus::InZone => None,
        ZoneStatus::OutOfZone => Some(ZoneNotice::OutOfZone),
        ZoneStatus::Uncertain => Some(match accuracy_m {
            // The cast saturates: a negative or NaN accuracy becomes 0.
            Some(accuracy) => ZoneNotice::Inaccurate {
                accuracy_m: accuracy.round() as u32,
            },
            None => ZoneNotice::NoLocation,
        }),
        ZoneStatus::NoLocation => Some(ZoneNotice::NoLocation),
    }
}

/// How to get a precise reading: on an iPhone through the Safari-websites setting, elsewhere in
/// the device settings.
pub fn locate_howto(ios: bool) -> String {
    if ios {
        fl!(LANGUAGE_LOADER, "locate-howto-ios")
    } else {
        fl!(LANGUAGE_LOADER, "locate-howto")
    }
}

/// "Je locatie is maar tot op 3,0 km nauwkeurig."
pub fn inaccurate_text(accuracy_m: u32) -> String {
    fl!(
        LANGUAGE_LOADER,
        "zone-inaccurate",
        accuracy = format_distance(accuracy_m)
    )
}

/// Where to go after signing in or enrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Home,
    Staff,
}

/// Managers and admins without employee sites have nothing to clock: they start in the staff area.
pub fn destination(is_staff: bool, employee_site_count: usize) -> Destination {
    if is_staff && employee_site_count == 0 {
        Destination::Staff
    } else {
        Destination::Home
    }
}

pub fn destination_for(me: &Me) -> Destination {
    destination(me.is_staff, me.employee_site_ids.len())
}

/// Steps of the enrollment flow before the passkey is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrollStep {
    Welcome,
    IosSteps,
    Key,
    Location,
}

/// An installed app has nothing left to install: skip the welcome screen.
pub fn first_step(standalone: bool) -> EnrollStep {
    if standalone {
        EnrollStep::Key
    } else {
        EnrollStep::Welcome
    }
}

/// The iPhone steps are offered in Safari when the app is not installed yet.
pub fn ios_steps_offered(ios_safari: bool, standalone: bool) -> bool {
    ios_safari && !standalone
}

/// How the home screens help someone who skipped the install button at enrollment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallHint {
    /// The browser has an install prompt (Android Chrome and similar): one button.
    Prompt,
    /// iOS Safari has no prompt: the steps of E1b.
    IosSteps,
}

/// What this device can offer right now to install the app: `None` when it is installed already
/// or has no way to install (desktop Firefox and the like). The hint's button follows this when
/// tapped, so Android and desktop browsers, where the prompt may be used up, never get the
/// iPhone steps.
pub fn install_offer(standalone: bool, can_prompt: bool, ios_safari: bool) -> Option<InstallHint> {
    if standalone {
        return None;
    }
    match (can_prompt, ios_safari) {
        (true, _) => Some(InstallHint::Prompt),
        (false, true) => Some(InstallHint::IosSteps),
        (false, false) => None,
    }
}

/// Days that "Niet nu" keeps the install hint away.
const INSTALL_HINT_DISMISSED_DAYS: i64 = 30;
const SECONDS_PER_DAY: i64 = 24 * 60 * 60;

/// The install hint for the Home and Stopped screens: the offer, unless "Niet nu" was chosen in
/// the last 30 days. Times are unix seconds.
pub fn install_hint(
    standalone: bool,
    can_prompt: bool,
    ios_safari: bool,
    dismissed_at: Option<i64>,
    now: i64,
) -> Option<InstallHint> {
    // A dismissal in the future (clock changed) also counts as recent.
    let recently_dismissed = dismissed_at
        .is_some_and(|at| now.saturating_sub(at) < INSTALL_HINT_DISMISSED_DAYS * SECONDS_PER_DAY);
    install_offer(standalone, can_prompt, ios_safari).filter(|_| !recently_dismissed)
}

/// The location explanation is shown to people who clock, and only when the browser has not
/// been given permission yet.
pub fn needs_location_step(destination: Destination, permission_granted: bool) -> bool {
    destination == Destination::Home && !permission_granted
}

/// Plain-language text for a passkey ceremony that did not complete.
pub fn passkey_message(error: PasskeyError) -> String {
    match error {
        PasskeyError::Cancelled => fl!(LANGUAGE_LOADER, "key-cancelled"),
        PasskeyError::Unsupported => fl!(LANGUAGE_LOADER, "key-unsupported"),
        PasskeyError::Failed => fl!(LANGUAGE_LOADER, "key-failed"),
    }
}

/// Plain-language text for a stable server code (`clock-*`, `token-invalid`, `login-failed`).
/// Unknown codes get the generic text.
pub fn server_message(code: &str) -> String {
    match code {
        "clock-blocked" => fl!(LANGUAGE_LOADER, "clock-blocked"),
        "clock-no-location" => fl!(LANGUAGE_LOADER, "clock-no-location"),
        "clock-uncertain" => fl!(LANGUAGE_LOADER, "clock-uncertain"),
        "clock-already-started" => fl!(LANGUAGE_LOADER, "clock-already-started"),
        "clock-not-started" => fl!(LANGUAGE_LOADER, "clock-not-started"),
        "clock-day-closed" => fl!(LANGUAGE_LOADER, "clock-day-closed"),
        "token-invalid" => fl!(LANGUAGE_LOADER, "token-invalid"),
        "login-failed" => fl!(LANGUAGE_LOADER, "login-failed"),
        _ => fl!(LANGUAGE_LOADER, "error-generic"),
    }
}

/// [`server_message`] for a refused tap: a location that is too coarse comes with the how-to for
/// this device.
pub fn refusal_message(code: &str, ios: bool) -> String {
    if code == "clock-uncertain" && ios {
        fl!(LANGUAGE_LOADER, "clock-uncertain-ios")
    } else {
        server_message(code)
    }
}

/// Text for a failed server call: the translated code it carries, or the generic text when the
/// call never reached the server's error handling.
pub fn server_error_message(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError { message, .. } => server_message(message),
        _ => fl!(LANGUAGE_LOADER, "error-generic"),
    }
}

/// Text for a typed enrollment code that was refused: one message for every unknown, used or
/// expired code (the server does not tell them apart), another when there were too many tries.
pub fn code_error_message(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError { code: 429, .. } => {
            fl!(LANGUAGE_LOADER, "enroll-code-rate-limited")
        }
        ServerFnError::ServerError { message, .. } if message == "token-invalid" => {
            fl!(LANGUAGE_LOADER, "enroll-code-invalid")
        }
        _ => fl!(LANGUAGE_LOADER, "error-generic"),
    }
}

/// The most unread message cards one day screen shows.
pub const MESSAGES_SHOWN: usize = 3;

/// The message cards of a day screen and the line above them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cards<T> {
    /// The oldest unread messages, at most [`MESSAGES_SHOWN`].
    pub shown: Vec<T>,
    /// How many new messages there are in total, only when more than [`MESSAGES_SHOWN`] wait.
    pub more: Option<usize>,
}

/// Which unread messages the day screens show as cards, and whether the line "Je hebt N nieuwe
/// berichten" is needed above them. The inbox comes oldest first.
pub fn message_cards<T: Clone>(unread: &[T]) -> Cards<T> {
    let (shown, waiting) = unread.split_at(unread.len().min(MESSAGES_SHOWN));
    Cards {
        shown: shown.to_vec(),
        more: (!waiting.is_empty()).then_some(unread.len()),
    }
}

/// The unread message whose card takes the place of `read` once that card is gone: the one at
/// the same position among the cards shown (a fourth message steps forward). Was `read` the
/// last card shown while cards remain, then the one before it: the focus stays on a card instead
/// of jumping to START or STOP. `None` when no card remains or `read` is not among those shown.
pub fn card_after_read(unread: &[Uuid], read: Uuid) -> Option<Uuid> {
    let shown = message_cards(unread).shown;
    let position = shown.iter().position(|id| *id == read)?;
    let remaining: Vec<Uuid> = unread.iter().copied().filter(|id| *id != read).collect();
    let after = message_cards(&remaining).shown;
    match after.get(position) {
        Some(next) => Some(*next),
        None => position
            .checked_sub(1)
            .and_then(|before| after.get(before))
            .copied(),
    }
}

/// What the home screen shows after the server accepted a tap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aftermath {
    /// Back to the home screen, which now shows the new state.
    Ready,
    /// The warning screen (E6) for a registration outside the zone, for a stop that was early or
    /// late, or both on one screen; then `after_zone_ok`.
    Zone {
        notice: Option<ZoneNotice>,
        deviation: Option<StopDeviation>,
        kind: EventKind,
        at: DateTime<Utc>,
    },
    /// The day summary (E7).
    Summary { stopped: DateTime<Utc> },
}

pub fn after_accepted(
    kind: EventKind,
    zone: ZoneStatus,
    accuracy_m: Option<f64>,
    deviation: Option<StopDeviation>,
    at: DateTime<Utc>,
) -> Aftermath {
    let notice = zone_notice(zone, accuracy_m);
    if notice.is_none() && deviation.is_none() {
        return after_zone_ok(kind, at);
    }
    Aftermath::Zone {
        notice,
        deviation,
        kind,
        at,
    }
}

/// After the warning is acknowledged: a stop still ends in the day summary.
pub fn after_zone_ok(kind: EventKind, at: DateTime<Utc>) -> Aftermath {
    match kind {
        EventKind::Stop => Aftermath::Summary { stopped: at },
        EventKind::Start => Aftermath::Ready,
    }
}

/// A refused tap is worth a message when the state did not change under the person (for example
/// a blocked start). When the other action is next now, the person had tapped twice or on
/// another device: the refreshed screen says it all.
pub fn refusal_needs_message(requested: EventKind, next_now: EventKind) -> bool {
    requested == next_now
}

/// Where a registration is while the big button is busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockStep {
    /// Waiting for the position fix.
    Locating,
    /// The server call runs.
    Sending,
}

/// The progress line under the big button while it is busy.
pub fn progress_text(step: ClockStep) -> String {
    match step {
        ClockStep::Locating => fl!(LANGUAGE_LOADER, "clock-locating"),
        ClockStep::Sending => fl!(LANGUAGE_LOADER, "clock-sending"),
    }
}

/// Whether the own day may be fetched again in the background: it is loaded already (the first
/// load has its own path) and no registration is under way, whose answer would be overwritten.
pub fn day_refresh_due(day_loaded: bool, registering: bool) -> bool {
    day_loaded && !registering
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn each_step_says_what_is_happening() {
        assert_eq!(progress_text(ClockStep::Locating), "Locatie zoeken\u{2026}");
        assert_eq!(progress_text(ClockStep::Sending), "Registreren\u{2026}");
    }

    #[test]
    fn the_day_refreshes_only_when_loaded_and_not_registering() {
        assert!(day_refresh_due(true, false));
        assert!(!day_refresh_due(true, true));
        assert!(!day_refresh_due(false, false));
    }

    fn server_error(code: u16, message: &str) -> ServerFnError {
        ServerFnError::ServerError {
            message: message.to_string(),
            code,
            details: None,
        }
    }

    #[test]
    fn refused_codes_get_one_message_and_too_many_tries_another() {
        let invalid = code_error_message(&server_error(400, "token-invalid"));
        assert_eq!(invalid, fl!(LANGUAGE_LOADER, "enroll-code-invalid"));
        let limited = code_error_message(&server_error(429, "HTTP 429: Te veel pogingen."));
        assert_eq!(limited, fl!(LANGUAGE_LOADER, "enroll-code-rate-limited"));
        assert_ne!(invalid, limited);
        assert_eq!(
            code_error_message(&server_error(500, "login-failed")),
            fl!(LANGUAGE_LOADER, "error-generic")
        );
    }

    fn at(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 19, h, m, 0).unwrap()
    }

    #[test]
    fn elapsed_counts_whole_minutes() {
        assert_eq!(elapsed_minutes(at(7, 42), at(9, 57)), 135);
        assert_eq!(elapsed_minutes(at(7, 42), at(7, 42)), 0);
    }

    #[test]
    fn elapsed_is_never_negative() {
        assert_eq!(elapsed_minutes(at(8, 0), at(7, 0)), 0);
    }

    #[test]
    fn clock_text_is_zero_padded() {
        assert_eq!(clock_text(&at(7, 5)), "07:05");
        assert_eq!(clock_text(&at(15, 30)), "15:30");
    }

    #[test]
    fn zone_notice_picks_the_message() {
        assert_eq!(zone_notice(ZoneStatus::InZone, Some(10.0)), None);
        assert_eq!(
            zone_notice(ZoneStatus::OutOfZone, Some(10.0)),
            Some(ZoneNotice::OutOfZone)
        );
        assert_eq!(
            zone_notice(ZoneStatus::NoLocation, None),
            Some(ZoneNotice::NoLocation)
        );
        assert_eq!(
            zone_notice(ZoneStatus::Uncertain, None),
            Some(ZoneNotice::NoLocation)
        );
    }

    #[test]
    fn a_coarse_reading_gets_its_own_notice_with_the_accuracy() {
        assert_eq!(
            zone_notice(ZoneStatus::Uncertain, Some(3000.0)),
            Some(ZoneNotice::Inaccurate { accuracy_m: 3000 })
        );
        assert_eq!(
            zone_notice(ZoneStatus::Uncertain, Some(449.6)),
            Some(ZoneNotice::Inaccurate { accuracy_m: 450 })
        );
    }

    #[test]
    fn the_inaccurate_text_names_the_accuracy() {
        assert_eq!(
            inaccurate_text(3000),
            "Je locatie is maar tot op 3,0 km nauwkeurig."
        );
        assert_eq!(
            inaccurate_text(450),
            "Je locatie is maar tot op 450 m nauwkeurig."
        );
    }

    #[test]
    fn the_howto_depends_on_the_platform() {
        assert!(locate_howto(true).starts_with("Zet ‘Exacte locatie’ aan"));
        assert!(locate_howto(false).starts_with("Geef je browser toegang"));
    }

    #[test]
    fn a_refused_coarse_location_gets_the_guidance_of_the_device() {
        assert_eq!(
            refusal_message("clock-uncertain", true),
            "Je locatie is niet nauwkeurig genoeg. Zet ‘Exacte locatie’ aan: Instellingen > Privacy en beveiliging > Locatievoorzieningen > Safari-websites."
        );
        assert_eq!(
            refusal_message("clock-uncertain", false),
            server_message("clock-uncertain")
        );
        assert_eq!(
            refusal_message("clock-blocked", true),
            server_message("clock-blocked")
        );
    }

    #[test]
    fn staff_without_employee_sites_goes_to_staff_area() {
        assert_eq!(destination(true, 0), Destination::Staff);
        assert_eq!(destination(true, 2), Destination::Home);
        assert_eq!(destination(false, 0), Destination::Home);
        assert_eq!(destination(false, 1), Destination::Home);
    }

    #[test]
    fn enrollment_code_comes_from_the_fragment() {
        assert_eq!(token_from_hash("#abc_-"), Some("abc_-".to_string()));
        assert_eq!(token_from_hash("abc"), Some("abc".to_string()));
        assert_eq!(token_from_hash("#"), None);
        assert_eq!(token_from_hash(""), None);
        assert_eq!(token_from_hash("  "), None);
    }

    #[test]
    fn installed_app_skips_the_welcome() {
        assert_eq!(first_step(true), EnrollStep::Key);
        assert_eq!(first_step(false), EnrollStep::Welcome);
    }

    #[test]
    fn ios_steps_only_in_safari_when_not_installed() {
        assert!(ios_steps_offered(true, false));
        assert!(!ios_steps_offered(true, true));
        assert!(!ios_steps_offered(false, false));
    }

    const DAY: i64 = 24 * 60 * 60;
    const NOW: i64 = 1_764_547_200;

    #[test]
    fn install_offer_follows_the_device() {
        assert_eq!(install_offer(true, true, false), None, "installed");
        assert_eq!(
            install_offer(false, true, false),
            Some(InstallHint::Prompt),
            "prompt waiting"
        );
        assert_eq!(
            install_offer(false, false, true),
            Some(InstallHint::IosSteps),
            "iOS Safari"
        );
        assert_eq!(
            install_offer(false, false, false),
            None,
            "prompt used up, or desktop"
        );
        assert_eq!(
            install_offer(false, true, true),
            Some(InstallHint::Prompt),
            "the prompt is the shortest path"
        );
    }

    #[test]
    fn installed_app_gets_no_install_hint() {
        assert_eq!(install_hint(true, true, true, None, NOW), None);
        assert_eq!(install_hint(true, false, false, None, NOW), None);
    }

    #[test]
    fn install_prompt_offers_the_button() {
        assert_eq!(
            install_hint(false, true, false, None, NOW),
            Some(InstallHint::Prompt)
        );
    }

    #[test]
    fn ios_safari_gets_the_steps() {
        assert_eq!(
            install_hint(false, false, true, None, NOW),
            Some(InstallHint::IosSteps)
        );
    }

    #[test]
    fn other_browsers_get_no_install_hint() {
        assert_eq!(install_hint(false, false, false, None, NOW), None);
    }

    #[test]
    fn recent_dismissal_hides_the_hint() {
        assert_eq!(
            install_hint(false, true, false, Some(NOW - 10 * DAY), NOW),
            None
        );
        assert_eq!(
            install_hint(false, false, true, Some(NOW - 10 * DAY), NOW),
            None
        );
    }

    #[test]
    fn old_dismissal_shows_the_hint_again() {
        assert_eq!(
            install_hint(false, true, false, Some(NOW - 31 * DAY), NOW),
            Some(InstallHint::Prompt)
        );
        // Thirty days exactly is over.
        assert_eq!(
            install_hint(false, false, true, Some(NOW - 30 * DAY), NOW),
            Some(InstallHint::IosSteps)
        );
    }

    #[test]
    fn install_prompt_wins_over_ios_steps() {
        // Cannot happen on a real device; the button is the shortest path.
        assert_eq!(
            install_hint(false, true, true, None, NOW),
            Some(InstallHint::Prompt)
        );
    }

    #[test]
    fn location_step_only_for_clocking_people_without_permission() {
        assert!(needs_location_step(Destination::Home, false));
        assert!(!needs_location_step(Destination::Home, true));
        assert!(!needs_location_step(Destination::Staff, false));
    }

    #[test]
    fn passkey_errors_have_plain_messages() {
        assert_eq!(
            passkey_message(PasskeyError::Cancelled),
            "Het is niet gelukt. Tik op de knop om opnieuw te proberen."
        );
        assert_ne!(
            passkey_message(PasskeyError::Failed),
            passkey_message(PasskeyError::Unsupported)
        );
    }

    #[test]
    fn server_codes_have_translated_text() {
        assert_eq!(
            server_message("clock-blocked"),
            "Je bent niet op de vestiging. Starten kan alleen op de vestiging."
        );
        assert_eq!(
            server_message("clock-no-location"),
            "We weten niet waar je bent. Starten kan alleen op de vestiging."
        );
        assert_eq!(
            server_message("clock-uncertain"),
            "Je locatie is niet nauwkeurig genoeg. Geef je browser toegang tot je exacte locatie (niet ‘bij benadering’) in de instellingen van je toestel."
        );
        assert_eq!(server_message("clock-already-started"), "Je dag loopt al.");
        assert_eq!(
            server_message("clock-not-started"),
            "Je dag is nog niet gestart."
        );
        assert_eq!(
            server_message("token-invalid"),
            "Deze code werkt niet meer. Vraag een nieuwe aan je verantwoordelijke."
        );
        assert_eq!(
            server_message("login-failed"),
            "Aanmelden is niet gelukt. Probeer opnieuw."
        );
    }

    #[test]
    fn unknown_server_code_falls_back_to_generic_text() {
        assert_eq!(
            server_message("something-new"),
            "Er ging iets mis. Probeer opnieuw."
        );
        assert_eq!(server_message(""), "Er ging iets mis. Probeer opnieuw.");
    }

    #[test]
    fn accepted_in_zone_start_returns_home() {
        assert_eq!(
            after_accepted(EventKind::Start, ZoneStatus::InZone, None, None, at(7, 42)),
            Aftermath::Ready
        );
    }

    #[test]
    fn accepted_in_zone_stop_shows_summary() {
        assert_eq!(
            after_accepted(EventKind::Stop, ZoneStatus::InZone, None, None, at(15, 30)),
            Aftermath::Summary {
                stopped: at(15, 30)
            }
        );
    }

    #[test]
    fn out_of_zone_shows_warning_first() {
        assert_eq!(
            after_accepted(
                EventKind::Start,
                ZoneStatus::OutOfZone,
                Some(10.0),
                None,
                at(7, 42)
            ),
            Aftermath::Zone {
                notice: Some(ZoneNotice::OutOfZone),
                deviation: None,
                kind: EventKind::Start,
                at: at(7, 42)
            }
        );
        assert_eq!(
            after_zone_ok(EventKind::Stop, at(15, 30)),
            Aftermath::Summary {
                stopped: at(15, 30)
            }
        );
        assert_eq!(after_zone_ok(EventKind::Start, at(7, 42)), Aftermath::Ready);
    }

    #[test]
    fn an_early_stop_in_the_zone_shows_the_reason_screen() {
        assert_eq!(
            after_accepted(
                EventKind::Stop,
                ZoneStatus::InZone,
                None,
                Some(StopDeviation::Early(25)),
                at(15, 5)
            ),
            Aftermath::Zone {
                notice: None,
                deviation: Some(StopDeviation::Early(25)),
                kind: EventKind::Stop,
                at: at(15, 5)
            }
        );
    }

    #[test]
    fn an_early_stop_outside_the_zone_shows_one_combined_screen() {
        assert_eq!(
            after_accepted(
                EventKind::Stop,
                ZoneStatus::OutOfZone,
                None,
                Some(StopDeviation::Late(40)),
                at(17, 0)
            ),
            Aftermath::Zone {
                notice: Some(ZoneNotice::OutOfZone),
                deviation: Some(StopDeviation::Late(40)),
                kind: EventKind::Stop,
                at: at(17, 0)
            }
        );
    }

    #[test]
    fn double_tap_refusal_is_silent() {
        // Tapped START twice: after the first one STOP is next.
        assert!(!refusal_needs_message(EventKind::Start, EventKind::Stop));
        // Blocked start: START is still next.
        assert!(refusal_needs_message(EventKind::Start, EventKind::Start));
    }

    #[test]
    fn up_to_three_message_cards_show_without_a_count_line() {
        let cards = message_cards(&["a", "b", "c"]);
        assert_eq!(cards.shown, ["a", "b", "c"]);
        assert_eq!(cards.more, None);
        assert!(message_cards::<&str>(&[]).shown.is_empty());
        assert_eq!(
            message_cards(&["a"]).shown,
            ["a"],
            "the oldest come first, in the order of the inbox"
        );
    }

    #[test]
    fn more_than_three_messages_show_three_cards_and_the_total() {
        let cards = message_cards(&["a", "b", "c", "d", "e"]);
        assert_eq!(cards.shown, ["a", "b", "c"]);
        assert_eq!(cards.more, Some(5));
        // One read: the next card takes its place and the line counts what is left.
        let cards = message_cards(&["b", "c", "d", "e"]);
        assert_eq!(cards.shown, ["b", "c", "d"]);
        assert_eq!(cards.more, Some(4));
        // Down to three: the line goes.
        let cards = message_cards(&["c", "d", "e"]);
        assert_eq!(cards.more, None);
    }

    #[test]
    fn the_next_card_takes_the_place_of_a_read_one() {
        let ids: Vec<Uuid> = (1..=5).map(Uuid::from_u128).collect();
        assert_eq!(card_after_read(&ids, ids[0]), Some(ids[1]));
        assert_eq!(card_after_read(&ids, ids[1]), Some(ids[2]));
        // The fourth, so far hidden behind the three cards, steps forward.
        assert_eq!(card_after_read(&ids, ids[2]), Some(ids[3]));
        // The last of the cards shown: the card before it, so the focus stays on a card and
        // does not jump to START or STOP.
        assert_eq!(card_after_read(&ids[..3], ids[2]), Some(ids[1]));
        assert_eq!(card_after_read(&ids[..2], ids[1]), Some(ids[0]));
        // Nothing else is shown.
        assert_eq!(card_after_read(&ids[..1], ids[0]), None);
        // Or the message was never among the cards shown.
        assert_eq!(card_after_read(&ids, Uuid::from_u128(99)), None);
    }
}
