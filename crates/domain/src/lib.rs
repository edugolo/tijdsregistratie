//! Pure domain logic: zone check, day totals and break deduction.
//!
//! This crate performs no IO, no database access and never reads the clock; callers pass time in.

pub mod catalogue;
pub mod correction;
pub mod day;
pub mod follow_up;
pub mod forgot_stop;
pub mod geo;
pub mod mail;
pub mod signals;
pub mod steering;
pub mod text;
pub mod zone;

pub use catalogue::{
    COST_CENTRE_MAX_CHARS, EXPORT_CODE_MAX_CHARS, EnteredBy, KEY_MAX_CHARS, KindCategory,
    LABEL_MAX_CHARS, Pay, catalogue_key, catalogue_label, colour, cost_centre, export_code,
};
pub use correction::{
    Correction, CorrectionHistory, EffectiveEvent, StopDeviation, apply_corrections,
    contract_minutes_on, correction_history, deviation_minutes, margined_deviation,
    personal_break_on, stop_deviation,
};
pub use day::{
    Anomaly, BreakRule, DaySummary, Event, EventKind, MAX_BREAK_MINUTES, next_action, summarize_day,
};
pub use follow_up::{FollowUpPeriod, period_containing, previous_period};
pub use forgot_stop::{FORGOT_STOP_GRACE_MINUTES, forgot_stop_since};
pub use geo::{Compass8, GeoPoint, bearing_and_distance, haversine_m, round_distance_m};
pub use mail::{
    MAX_EMAIL_CHARS, MAX_HOST_CHARS, MAX_SMTP_TEXT_CHARS, SmtpCheck, SmtpField, SmtpSecurity,
    check_smtp, is_blocked_smtp_ip, is_local_host, is_plain_smtp_text, is_valid_email,
    is_valid_smtp_host, is_valid_smtp_password,
};
pub use signals::{
    MAX_DIFFERENCE_MARGIN_MINUTES, MissingSignal, SignalOverrides, SignalSettings, missing_signal,
    most_lenient, parse_hhmm, settings_at,
};
pub use steering::{
    NAME_MAX_CHARS as STEERING_NAME_MAX_CHARS, SteeringLink, day_steering_group, has_link_in_force,
    in_groups_during, link_in_force, steering_code, steering_group_on, wholly_in_groups_on,
    within_reach,
};
pub use text::{
    FREE_TEXT_MAX_CHARS, FREE_TEXT_MIN_CHARS, FreeTextError, LOOK_ALONG_REASON_MIN_CHARS,
    MESSAGE_MAX_CHARS, characters_allowed, check_free_text, check_look_along_reason, check_message,
    free_text, single_line_allowed,
};
pub use zone::{Fix, SiteZone, ZoneConfig, ZoneResult, ZoneStatus, classify};

/// Error returned when a stored string does not map to a domain enum.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {kind} value: {value:?}")]
pub struct ParseEnumError {
    pub kind: &'static str,
    pub value: String,
}
