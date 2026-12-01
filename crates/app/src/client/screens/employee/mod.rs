//! Employee screens E1 to E9 (see DESIGN.md section 6).

mod day;
mod my_hours;
pub mod my_hours_fmt;
mod onboarding;

pub use day::{Home, LoadFailed, Loading, Message, NoteState, OutOfZone, Stopped, Working};
pub use my_hours::{MyHours, MyHoursLink, WEEK_TITLE_ID};
pub use onboarding::{
    CreateKey, EnterCode, InvalidCode, IosInstall, LocationExplain, Login, Welcome,
};
