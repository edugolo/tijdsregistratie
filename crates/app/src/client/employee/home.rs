//! `/`: E4 start, E5 working, E6 warning, E7 day summary.

use chrono::{DateTime, Utc};
use dioxus::prelude::*;
use domain::EventKind;
use uuid::Uuid;

use super::logic::{
    Aftermath, Destination, ZoneNotice, after_accepted, after_zone_ok, destination_for,
    elapsed_minutes, install_hint, local_text, refusal_needs_message, server_message,
};
use super::{env, go, use_can_prompt_install, use_org_name};
use crate::api::auth::{Me, me};
use crate::api::clock::{ClockResult, TodayDto, add_clock_note, clock, my_today};
use crate::client::Route;
use crate::client::components::{
    StaffLinkVisible, install_hint_dismissed_at, store_install_hint_dismissed,
};
use crate::client::screens::employee::{
    Home, IosInstall, LoadFailed, Loading, NoteState, OutOfZone, Stopped, Working,
};

const TICK_MS: u32 = 30_000;
const FIX_TIMEOUT_MS: u32 = 10_000;
const VIBRATE_MS: u32 = 30;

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
        busy: bool,
        notice: Option<String>,
        failed: bool,
    },
    Zone {
        notice: ZoneNotice,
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
    fn ready(busy: bool, notice: Option<String>, failed: bool) -> Self {
        Self::Ready {
            busy,
            notice,
            failed,
        }
    }

    fn idle() -> Self {
        Self::ready(false, None, false)
    }

    fn from_aftermath(aftermath: Aftermath, event_id: Option<Uuid>) -> Self {
        match aftermath {
            Aftermath::Ready => Self::idle(),
            Aftermath::Zone { notice, kind, at } => Self::Zone {
                notice,
                kind,
                at,
                event_id,
                note: NoteState::Open,
            },
            Aftermath::Summary { stopped } => Self::Summary { stopped },
        }
    }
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
    today: Signal<Option<TodayDto>>,
) -> Phase {
    let Ok(result) = result else {
        return Phase::ready(false, None, true);
    };
    let loaded = load(today).await;
    if result.accepted {
        env::vibrate(VIBRATE_MS);
        return Phase::from_aftermath(
            after_accepted(kind, result.zone_status, result.at),
            result.event_id,
        );
    }
    let next_now = today.peek().as_ref().map(|t| t.next);
    let notice = next_now
        .is_some_and(|next| refusal_needs_message(kind, next))
        .then_some(result.code.as_deref().map(server_message))
        .flatten();
    Phase::ready(false, notice, !loaded)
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
    // facts do not change while the page is open.
    let standalone = use_hook(env::is_standalone);
    let ios_safari = use_hook(env::is_ios_safari);
    let mut can_install = use_can_prompt_install();
    let mut dismissed_at = use_signal(install_hint_dismissed_at);
    let mut ios_steps = use_signal(|| false);

    // The primary button: the browser's install dialog where there is one, else the iPhone steps.
    let install = move |_| {
        if env::can_prompt_install() {
            spawn(async move {
                env::prompt_install().await;
                can_install.set(env::can_prompt_install());
            });
        } else {
            ios_steps.set(true);
        }
    };
    let install_later = move |_| {
        let at = Utc::now().timestamp();
        store_install_hint_dismissed(at);
        dismissed_at.set(Some(at));
    };

    let reload = move || {
        spawn(async move {
            phase.set(if load(today).await {
                Phase::idle()
            } else {
                Phase::LoadFailed
            });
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

    let mut tap = move |kind: EventKind| {
        if matches!(phase(), Phase::Ready { busy: true, .. }) {
            return;
        }
        phase.set(Phase::ready(true, None, false));
        spawn(async move {
            let fix = env::current_fix(FIX_TIMEOUT_MS).await;
            let result = clock(kind, fix, Some(Utc::now())).await;
            phase.set(settle(kind, result, today).await);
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
            IosInstall { org_name, on_done: move |_| ios_steps.set(false) }
        };
    }

    let hint = install_hint(
        standalone,
        can_install(),
        ios_safari,
        dismissed_at(),
        now().timestamp(),
    );

    match phase() {
        Phase::Loading | Phase::LoadFailed => rsx! { Loading { org_name } },
        Phase::Zone {
            notice,
            kind,
            at,
            event_id,
            note,
        } => rsx! {
            OutOfZone {
                org_name,
                person_name,
                saved_time: local_text(at),
                no_location: notice == ZoneNotice::NoLocation,
                stopped: kind == EventKind::Stop,
                note,
                on_note: event_id.map(|id| EventHandler::new(move |text: String| save_note(id, text))),
                on_ok: move |_| phase.set(Phase::from_aftermath(after_zone_ok(kind, at), None)),
            }
        },
        Phase::Summary { stopped } => rsx! {
            Stopped {
                org_name,
                person_name,
                started: day.started_at.map(local_text).unwrap_or_default(),
                stopped: local_text(stopped),
                break_minutes: day.break_minutes,
                worked_minutes: day.worked_minutes,
                install_hint: hint,
                on_install: install,
                on_install_later: install_later,
            }
        },
        Phase::Ready {
            busy,
            notice,
            failed,
        } => match day.next {
            EventKind::Start => rsx! {
                Home {
                    org_name,
                    person_name,
                    site_name: day.site_name,
                    message: None,
                    notice,
                    failed,
                    busy,
                    // Not while a tap is being processed.
                    install_hint: hint.filter(|_| !busy),
                    on_install: install,
                    on_install_later: install_later,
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
                    notice,
                    failed,
                    busy,
                    on_stop: move |_| tap(EventKind::Stop),
                }
            },
        },
    }
}
