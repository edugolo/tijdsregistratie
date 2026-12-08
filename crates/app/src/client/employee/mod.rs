//! Employee wiring: routed pages with data loading and state, on top of `screens::employee`.

mod branding;
mod email_address;
mod enroll;
mod env;
mod home;
mod logic;
mod login;
mod my_hours;
mod notifications;
mod refresh;

pub use branding::{provide_branding, use_org_name};
pub use email_address::EmailAddress;
pub use enroll::{EnrollPage, LegacyCode, LegacyEnrollPage};
pub use env::foreground;
pub use env::init_foreground_listener;
pub use env::init_install_prompt;
pub use home::HomePage;
pub use logic::InstallHint;
pub use login::LoginPage;
pub use my_hours::MyHoursPage;
pub use notifications::Notifications;
pub use refresh::use_visible_interval;

use dioxus::prelude::*;
use dioxus::router::Navigator;
use logic::Destination;

use crate::client::Route;

/// Navigates to the first screen for a person who just signed in.
fn go(nav: Navigator, destination: Destination) {
    match destination {
        Destination::Home => nav.replace(Route::HomePage {}),
        Destination::Staff => nav.replace(Route::StaffTodayPage {}),
    };
}

/// What the browser says about installing the app right now, for the install hint.
#[derive(Clone, Copy)]
struct InstallState {
    /// This is the installed app.
    standalone: Signal<bool>,
    /// An install prompt is waiting to be shown.
    can_prompt: Signal<bool>,
}

/// The `beforeinstallprompt` event can arrive a moment after the page has loaded, so the prompt
/// is polled for ten seconds for its first value. From then on the browser's own events keep both
/// signals current (a late prompt, `appinstalled`, the standalone display mode), so the hint
/// disappears the moment the app gets installed while the page is open.
fn use_install_state() -> InstallState {
    let standalone = use_signal(env::is_standalone);
    let mut can_prompt = use_signal(env::can_prompt_install);
    use_effect(move || {
        spawn(async move {
            for _ in 0..20 {
                if can_prompt() {
                    break;
                }
                env::sleep_ms(500).await;
                can_prompt.set(env::can_prompt_install());
            }
        });
    });
    use_hook(|| {
        env::on_install_change(move || {
            // Once this screen is closed its signals are gone; writing to them is then skipped.
            let mut standalone = standalone;
            let mut can_prompt = can_prompt;
            let _ = standalone
                .try_write()
                .map(|mut value| *value = env::is_standalone());
            let _ = can_prompt
                .try_write()
                .map(|mut value| *value = env::can_prompt_install());
        })
    });
    InstallState {
        standalone,
        can_prompt,
    }
}
