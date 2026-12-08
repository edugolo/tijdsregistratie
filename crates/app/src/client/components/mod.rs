//! Presentational components: props in, callbacks out. No data fetching.

mod appearance;
mod buttons;
mod cards;
mod header;
mod icon;
mod install_hint;
mod notifications;

pub use appearance::{AppearancePicker, apply_stored as apply_stored_appearance};
pub use buttons::{ActionKind, MainActionButton, PrimaryButton, SecondaryButton};
pub use cards::{DaySummaryCard, NoticeCard, StatusChip, Tone};
pub use header::{Screen, StaffLinkVisible};
pub use icon::Icon;
pub use install_hint::{
    InstallHintCard, dismissed_at as install_hint_dismissed_at,
    store_dismissed as store_install_hint_dismissed,
};
pub use notifications::{NotificationsAudience, NotificationsCard, NotificationsView};
