//! `/`: E4 start, E5 working, E6 warning, E7 day summary.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use dioxus::prelude::*;
use domain::{EventKind, StopDeviation};
use uuid::Uuid;

use super::logic::{
    Aftermath, Cards, ClockStep, Destination, InstallHint, ZoneNotice, after_accepted,
    after_zone_ok, card_after_read, day_refresh_due, destination_for, elapsed_minutes,
    inaccurate_text, install_hint, install_offer, local_text, locate_howto, message_cards,
    progress_text, refusal_message, refusal_needs_message,
};
use super::{
    InstallState, Notifications, env, go, use_install_state, use_org_name, use_visible_interval,
};
use crate::api::auth::{Me, me};
use crate::api::clock::{ClockResult, TodayDto, add_clock_note, clock, my_today};
use crate::api::messages::{InboxMessageDto, mark_messages_read, my_unread_messages};
use crate::client::Route;
use crate::client::components::{
    StaffLinkVisible, install_hint_dismissed_at, store_install_hint_dismissed,
};
use crate::client::i18n::LANGUAGE_LOADER;
use crate::client::impersonation::use_view_only;
use crate::client::screens::employee::{
    EarlyLateStop, Home, IosInstall, LoadFailed, Loading, Message, MessageList, NoteState,
    OutOfZone, Stopped, Working, read_button_id,
};
use crate::client::staff::timing::{date_label, set_org_timezone, time_label};
use i18n_embed_fl::fl;

const TICK_MS: u32 = 30_000;
/// How often the day is fetched again while the page is on screen.
const REFRESH_MS: u32 = 120_000;
/// How long a registration waits for a position, at most.
const FIX_TIMEOUT_MS: u32 = 10_000;
/// A reading this accurate (radius in metres) ends the wait at once; a coarser one is kept while
/// a better one is still awaited. Well inside what the zone check accepts, because the first
/// reading on a phone is often coarse.
const GOOD_ENOUGH_ACCURACY_M: f64 = 100.0;
const VIBRATE_MS: u32 = 30;
/// Where focus goes after the install hint closes or the last message card went away: the START
/// or STOP button, or on the day summary the heading, since there is no button there.
const MAIN_ACTION: &str = ".main-action";
const SCREEN_TITLE: &str = ".screen-title";

/// `/`: needs a session; sends everyone else to where they belong.
#[component]
pub fn HomePage() -> Element {
    let org_name = use_org_name();
    let nav = use_navigator();
    let mut session = use_resource(|| async { me().await });

    use_effect(move || match &*session.read() {
        Some(Ok(None)) => {
            nav.replace(Route::LoginPage {});
        }
        Some(Ok(Some(me))) if destination_for(me) == Destination::Staff => {
            go(nav, Destination::Staff);
        }
        _ => {}
    });

    let state = session.read().clone();
    match state {
        Some(Ok(Some(me))) if destination_for(&me) == Destination::Home => {
            rsx! { Clocking { me } }
        }
        Some(Err(_)) => rsx! { LoadFailed { org_name, on_retry: move |_| session.restart() } },
        _ => rsx! { Loading { org_name } },
    }
}

#[derive(Clone, PartialEq)]
enum Phase {
    Loading,
    LoadFailed,
    Ready {
        /// Set while a registration is under way.
        step: Option<ClockStep>,
        notice: Option<String>,
        failed: bool,
    },
    Zone {
        notice: Option<ZoneNotice>,
        deviation: Option<StopDeviation>,
        kind: EventKind,
        at: DateTime<Utc>,
        /// The recorded event, to attach the optional note to.
        event_id: Option<Uuid>,
        note: NoteState,
    },
    Summary {
        stopped: DateTime<Utc>,
    },
}

impl Phase {
    fn ready(step: Option<ClockStep>, notice: Option<String>, failed: bool) -> Self {
        Self::Ready {
            step,
            notice,
            failed,
        }
    }

    fn idle() -> Self {
        Self::ready(None, None, false)
    }

    /// A registration is under way.
    fn is_busy(&self) -> bool {
        matches!(self, Self::Ready { step: Some(_), .. })
    }

    fn from_aftermath(aftermath: Aftermath, event_id: Option<Uuid>) -> Self {
        match aftermath {
            Aftermath::Ready => Self::idle(),
            Aftermath::Zone {
                notice,
                deviation,
                kind,
                at,
            } => Self::Zone {
                notice,
                deviation,
                kind,
                at,
                event_id,
                note: NoteState::Open,
            },
            Aftermath::Summary { stopped } => Self::Summary { stopped },
        }
    }
}

/// The unread messages of the day screens. Only the newest load may write them: a slow answer
/// must not bring back a card that was marked read meanwhile.
#[derive(Clone, Copy)]
struct Inbox {
    list: Signal<Vec<InboxMessageDto>>,
    loads: Signal<u32>,
}

impl Inbox {
    /// Loads again. Messages never hold up the clock screen: a failed load changes nothing.
    async fn load(mut self) {
        self.loads += 1;
        let ticket = *self.loads.peek();
        if let Ok(list) = my_unread_messages().await
            && *self.loads.peek() == ticket
        {
            self.list.set(list);
        }
    }

    /// Marks one message read. Its card goes away once the server confirmed. On success returns
    /// the unread messages in their order as they were at that moment, the read one still among
    /// them: the caller decides where the focus goes from the list as it is then, not as it was
    /// at the tap. `None` when it failed, so the card stays and says so.
    async fn read(mut self, id: Uuid) -> Option<Vec<Uuid>> {
        if mark_messages_read(vec![id]).await.is_err() {
            return None;
        }
        // Bumps the load ticket too: an inbox answer from before this confirmation must not
        // bring the card back.
        self.loads += 1;
        let unread: Vec<Uuid> = self.list.peek().iter().map(|m| m.id).collect();
        self.list.write().retain(|m| m.id != id);
        Some(unread)
    }
}

/// The card of an unread message: who wrote it and when, in the organisation time zone.
fn card(m: &InboxMessageDto) -> Message {
    Message {
        id: m.id,
        from: m.author_first_name.clone(),
        at: fl!(
            LANGUAGE_LOADER,
            "msg-from-at",
            name = m.author_first_name.as_str(),
            date = date_label(m.created_at),
            time = time_label(m.created_at)
        ),
        text: m.body.clone(),
    }
}

/// Which message cards the day screens show now.
fn cards(inbox: &Inbox) -> Cards<InboxMessageDto> {
    message_cards(&inbox.list.read())
}

/// Reloads the own day. Returns false when that failed.
async fn load(mut today: Signal<Option<TodayDto>>) -> bool {
    match my_today().await {
        Ok(loaded) => {
            today.set(Some(loaded));
            true
        }
        Err(_) => false,
    }
}

/// Turns the server's answer into the next phase and refreshes the day.
async fn settle(
    kind: EventKind,
    result: Result<ClockResult, dioxus::CapturedError>,
    accuracy_m: Option<f64>,
    today: Signal<Option<TodayDto>>,
) -> Phase {
    let Ok(result) = result else {
        return Phase::ready(None, None, true);
    };
    let loaded = load(today).await;
    if result.accepted {
        env::vibrate(VIBRATE_MS);
        return Phase::from_aftermath(
            after_accepted(
                kind,
                result.zone_status,
                accuracy_m,
                result.stop_deviation,
                result.at,
            ),
            result.event_id,
        );
    }
    let next_now = today.peek().as_ref().map(|t| t.next);
    let notice = next_now
        .is_some_and(|next| refusal_needs_message(kind, next))
        .then_some(
            result
                .code
                .as_deref()
                .map(|code| refusal_message(code, env::is_ios())),
        )
        .flatten();
    Phase::ready(None, notice, !loaded)
}

/// Sets the note state while the warning screen is still showing; a late answer after "OK"
/// changes nothing.
fn set_note(mut phase: Signal<Phase>, state: NoteState) {
    if let Phase::Zone { note, .. } = &mut *phase.write() {
        *note = state;
    }
}

#[component]
fn Clocking(me: Me) -> Element {
    use_context_provider(|| StaffLinkVisible(me.is_staff));
    let org_name = use_org_name();
    let today = use_signal(|| None::<TodayDto>);
    let mut phase = use_signal(|| Phase::Loading);
    let mut now = use_signal(Utc::now);
    // The install hint (E4, E7) is for a browser that is not the installed app. The device
    // facts do not change while the page is open; whether the app is installed can.
    let InstallState {
        standalone,
        mut can_prompt,
    } = use_install_state();
    let ios_safari = use_hook(env::is_ios_safari);
    let mut dismissed_at = use_signal(install_hint_dismissed_at);
    let view_only = use_view_only();
    let mut ios_steps = use_signal(|| false);
    // Counts the times the hint closed, to move focus after the DOM has changed.
    let mut hint_closed = use_signal(|| 0u32);
    // Background fetches of the day: one at a time, and a registration makes the ones under way
    // stale (counted like the inbox loads).
    let mut refreshing = use_signal(|| false);
    let mut day_loads = use_signal(|| 0u32);

    // The hint's button, decided again at tap time: the browser's install dialog while one is
    // waiting, else the iPhone steps on iOS Safari; Android and desktop browsers, where the
    // prompt gets used up, get nothing rather than the iPhone steps.
    let install =
        move |_| match install_offer(env::is_standalone(), env::can_prompt_install(), ios_safari) {
            Some(InstallHint::Prompt) => {
                spawn(async move {
                    env::prompt_install().await;
                    can_prompt.set(env::can_prompt_install());
                });
            }
            Some(InstallHint::IosSteps) => ios_steps.set(true),
            None => {}
        };
    let install_later = move |_| {
        let at = Utc::now().timestamp();
        store_install_hint_dismissed(at);
        dismissed_at.set(Some(at));
        hint_closed += 1;
    };

    let inbox = Inbox {
        list: use_signal(Vec::new),
        loads: use_signal(|| 0u32),
    };
    // Per message, so finishing one card's "Gelezen" never enables or clears another's.
    let mut reading = use_signal(HashSet::<Uuid>::new);
    let mut read_failed = use_signal(HashSet::<Uuid>::new);
    // Where focus goes after a message card went away, and how often it moved: the effect runs
    // once that DOM change is applied. It moves the focus only when it went with the card, i.e.
    // nothing has it now; the person may have moved on to something else meanwhile.
    let mut focus_moves = use_signal(|| 0u32);
    let mut focus_target = use_signal(String::new);
    use_effect(move || {
        if focus_moves() > 0 && env::focus_is_lost() {
            env::focus(&focus_target.read());
        }
    });
    // The message cards show their times in the organisation time zone, like the staff pages.
    let timezone = me.timezone.clone();
    use_effect(move || set_org_timezone(&timezone));

    let reload = move || {
        let inbox = inbox;
        spawn(async move {
            phase.set(if load(today).await {
                Phase::idle()
            } else {
                Phase::LoadFailed
            });
            // Only now: messages never delay the day state.
            inbox.load().await;
        });
    };

    use_effect(move || {
        reload();
        spawn(async move {
            loop {
                env::sleep_ms(TICK_MS).await;
                now.set(Utc::now());
            }
        });
    });

    // Fetches the day again without touching what the screen is doing: a warning or the summary
    // stays, a START/STOP screen follows the day. Not during a registration, which loads it itself.
    let mut refresh_day = move || {
        if *refreshing.peek() || !day_refresh_due(today.peek().is_some(), phase.peek().is_busy()) {
            return;
        }
        refreshing.set(true);
        day_loads += 1;
        let ticket = *day_loads.peek();
        spawn(async move {
            if let Ok(loaded) = my_today().await
                && *day_loads.peek() == ticket
            {
                let mut today = today;
                today.set(Some(loaded));
            }
            refreshing.set(false);
        });
    };
    use_visible_interval(REFRESH_MS, refresh_day);

    // After "Niet nu", and after "Klaar" on the iPhone steps, focus moves on from the button
    // that disappeared: to START, or on the day summary to the heading. The effect runs once the
    // DOM change is applied.
    use_effect(move || {
        if hint_closed() > 0 {
            let target = if matches!(*phase.peek(), Phase::Summary { .. }) {
                SCREEN_TITLE
            } else {
                MAIN_ACTION
            };
            env::focus(target);
        }
    });

    // Back from the background: the day may have changed (another device) and a manager may have
    // sent something meanwhile. The first run only subscribes; the day load brings the first
    // messages.
    use_effect(move || {
        if env::foreground() > 0 && today.peek().is_some() {
            refresh_day();
            spawn(async move { inbox.load().await });
        }
    });

    let mut tap = move |kind: EventKind| {
        if phase().is_busy() {
            return;
        }
        // Whatever a background fetch brings from before this registration is stale.
        day_loads += 1;
        phase.set(Phase::ready(Some(ClockStep::Locating), None, false));
        spawn(async move {
            let fix = env::best_fix(FIX_TIMEOUT_MS, GOOD_ENOUGH_ACCURACY_M).await;
            let accuracy_m = fix.map(|fix| fix.accuracy_m);
            phase.set(Phase::ready(Some(ClockStep::Sending), None, false));
            let result = clock(kind, fix, Some(Utc::now())).await;
            phase.set(settle(kind, result, accuracy_m, today).await);
            // After every registration, so a message that came in while working shows.
            inbox.load().await;
        });
    };

    let mut read = move |id: Uuid| {
        // A second tap on a "Gelezen" that is already on its way does nothing.
        if reading.peek().contains(&id) {
            return;
        }
        reading.write().insert(id);
        read_failed.write().remove(&id);
        spawn(async move {
            // Decided once the server confirmed, from the cards as they are then (another one
            // may have been read or arrived meanwhile): the card that takes its place gets the
            // focus, else the card before it, else the main action (the heading on the day
            // summary).
            if let Some(unread) = inbox.read(id).await {
                let on_summary = matches!(*phase.peek(), Phase::Summary { .. });
                let target = match card_after_read(&unread, id) {
                    Some(next) => format!("#{}", read_button_id(next)),
                    None if on_summary => SCREEN_TITLE.to_string(),
                    None => MAIN_ACTION.to_string(),
                };
                focus_target.set(target);
                focus_moves += 1;
            } else {
                read_failed.write().insert(id);
            }
            reading.write().remove(&id);
        });
    };

    let save_note = move |event_id: Uuid, text: String| {
        set_note(phase, NoteState::Saving);
        spawn(async move {
            let state = match add_clock_note(event_id, text).await {
                Ok(()) => NoteState::Saved,
                Err(_) => NoteState::Failed,
            };
            set_note(phase, state);
        });
    };

    let shown = cards(&inbox);
    let messages = rsx! {
        MessageList {
            messages: shown.shown.iter().map(card).collect(),
            more: shown.more,
            reading: reading(),
            failed: read_failed(),
            on_read: EventHandler::new(move |id: Uuid| read(id)),
        }
    };

    let person_name = me.first_name;
    let Some(day) = today.read().clone() else {
        return match phase() {
            Phase::LoadFailed => rsx! { LoadFailed { org_name, on_retry: move |_| reload() } },
            _ => rsx! { Loading { org_name } },
        };
    };

    // "Toon hoe" on the install hint (iOS Safari): the steps over the current screen, then back.
    if ios_steps() {
        return rsx! {
            IosInstall {
                org_name,
                on_done: move |_| {
                    ios_steps.set(false);
                    hint_closed += 1;
                },
            }
        };
    }

    // Looking along as someone else must not offer to install the app on the admin's device.
    let hint = install_hint(
        standalone(),
        can_prompt(),
        ios_safari,
        dismissed_at(),
        now().timestamp(),
    )
    .filter(|_| !view_only);

    match phase() {
        Phase::Loading | Phase::LoadFailed => rsx! { Loading { org_name } },
        Phase::Zone {
            notice,
            deviation,
            kind,
            at,
            event_id,
            note,
        } => {
            let on_note =
                event_id.map(|id| EventHandler::new(move |text: String| save_note(id, text)));
            let on_ok =
                move |_: ()| phase.set(Phase::from_aftermath(after_zone_ok(kind, at), None));
            match (notice, deviation) {
                (None, Some(deviation)) => rsx! {
                    EarlyLateStop { org_name, person_name, deviation, note, on_note, on_ok }
                },
                (notice, deviation) => rsx! {
                    OutOfZone {
                        org_name,
                        person_name,
                        saved_time: local_text(at),
                        no_location: matches!(
                            notice,
                            Some(ZoneNotice::NoLocation | ZoneNotice::Inaccurate { .. })
                        ),
                        inaccurate: match notice {
                            Some(ZoneNotice::Inaccurate { accuracy_m }) => {
                                Some(inaccurate_text(accuracy_m))
                            }
                            _ => None,
                        },
                        howto: matches!(notice, Some(ZoneNotice::Inaccurate { .. }))
                            .then(|| locate_howto(env::is_ios())),
                        stopped: kind == EventKind::Stop,
                        deviation,
                        note,
                        on_note,
                        on_ok,
                    }
                },
            }
        }
        Phase::Summary { stopped } => rsx! {
            Stopped {
                org_name,
                person_name,
                started: day.started_at.map(local_text).unwrap_or_default(),
                stopped: local_text(stopped),
                break_minutes: day.break_minutes,
                worked_minutes: day.worked_minutes,
                messages,
                install_hint: hint,
                on_install: install,
                on_install_later: install_later,
            }
        },
        Phase::Ready {
            step,
            notice,
            failed,
        } => {
            let busy = step.is_some();
            let progress = step.map(progress_text);
            match day.next {
                EventKind::Start => rsx! {
                    Home {
                        org_name,
                        person_name,
                        site_name: day.site_name,
                        messages,
                        notice,
                        failed,
                        busy,
                        progress,
                        // Not while a tap is being processed.
                        install_hint: hint.filter(|_| !busy),
                        on_install: install,
                        on_install_later: install_later,
                        notifications: Some(rsx! { Notifications {} }),
                        on_start: move |_| tap(EventKind::Start),
                    }
                },
                EventKind::Stop => rsx! {
                    Working {
                        org_name,
                        person_name,
                        started_time: day.started_at.map(local_text).unwrap_or_default(),
                        elapsed_minutes: day.started_at.map_or(0, |s| elapsed_minutes(s, now())),
                        break_rule_minutes: day.break_rule_minutes,
                        break_after_minutes: day.break_after_minutes,
                        messages,
                        notice,
                        failed,
                        busy,
                        progress,
                        on_stop: move |_| tap(EventKind::Stop),
                    }
                },
            }
        }
    }
}
