//! Manager, HR and admin screens: a persistent shell (`layout`) around Vandaag, Mensen, Uren and
//! Instellingen.

mod contract;
mod contract_types;
mod days_off;
mod devices;
mod download;
mod email;
pub mod enroll;
mod export;
mod export_fmt;
mod field;
mod flow;
mod follow_up;
mod free_text;
mod groups;
mod hours;
mod hours_fmt;
pub(crate) mod icons;
mod impersonate;
mod integrations;
pub mod layout;
mod load;
mod location_hint;
mod managed_groups;
mod map;
mod messages;
mod modal;
pub mod people;
mod person_steering;
mod profiles;
pub mod settings;
pub mod signals;
mod site_chip;
pub mod sites;
mod steering_groups;
pub(crate) mod timing;
pub mod today;
#[cfg(any(feature = "web", test))]
mod tz;
pub(crate) mod unsaved;

pub use hours::StaffHoursPage;
pub use layout::StaffLayout;
pub use people::StaffPeoplePage;
pub use settings::StaffSettingsPage;
pub use today::StaffTodayPage;
