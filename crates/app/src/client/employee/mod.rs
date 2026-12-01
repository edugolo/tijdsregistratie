//! Employee wiring: routed pages with data loading and state, on top of `screens::employee`.

mod branding;
mod enroll;
mod env;
mod home;
mod logic;
mod login;
mod my_hours;

pub use branding::{provide_branding, use_org_name};
pub use enroll::{EnrollPage, LegacyCode, LegacyEnrollPage};
pub use env::init_install_prompt;
pub use home::HomePage;
pub use login::LoginPage;
pub use my_hours::MyHoursPage;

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
