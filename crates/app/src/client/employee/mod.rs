//! Employee wiring: routed pages with data loading and state, on top of `screens::employee`.

mod branding;
mod enroll;
mod env;
mod home;
mod logic;
mod login;

pub use branding::{provide_branding, use_org_name};
pub use enroll::{EnrollPage, LegacyCode, LegacyEnrollPage};
pub use env::init_install_prompt;
pub use home::HomePage;
pub use logic::InstallHint;
pub use login::LoginPage;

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

/// Whether the browser offers an install prompt. The `beforeinstallprompt` event can arrive a
/// moment after the page has loaded, so it is polled for ten seconds.
fn use_can_prompt_install() -> Signal<bool> {
    let mut can_install = use_signal(env::can_prompt_install);
    use_effect(move || {
        spawn(async move {
            for _ in 0..20 {
                if can_install() {
                    break;
                }
                env::sleep_ms(500).await;
                can_install.set(env::can_prompt_install());
            }
        });
    });
    can_install
}
