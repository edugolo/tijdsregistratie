//! Catalogues of the organisation (time kinds and activities): the rules for the values that end
//! up in exports, in the API and in configuration files. Pure checks; the database enforces the
//! same shapes with CHECK constraints.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{ParseEnumError, single_line_allowed};

/// Longest key, in characters (database CHECK).
pub const KEY_MAX_CHARS: usize = 40;
/// Longest label, in characters (database CHECK).
pub const LABEL_MAX_CHARS: usize = 60;
/// Longest cost centre, in characters (database CHECK).
pub const COST_CENTRE_MAX_CHARS: usize = 50;
/// Longest export code, in characters (database CHECK).
pub const EXPORT_CODE_MAX_CHARS: usize = 20;

/// A stable key: trimmed, 1 to 40 lower-case ASCII letters, digits, `_` or `-`, the first a letter
/// or digit. Configuration files and imports match on it, so it never changes shape.
pub fn catalogue_key(key: &str) -> Option<String> {
    let key = key.trim();
    plain(key, KEY_MAX_CHARS, |c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-')
    })
    .then(|| key.to_string())
}

/// A colour as `#rrggbb`, returned in lower case. Surrounding whitespace is ignored.
pub fn colour(value: &str) -> Option<String> {
    let value = value.trim();
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

/// A code for a payroll or accounting system: trimmed, 1 to 20 ASCII letters, digits, `_`, `.` or
/// `-`, the first a letter or digit. The provider decides what the codes mean; this only checks
/// the shape.
pub fn export_code(code: &str) -> Option<String> {
    let code = code.trim();
    plain(code, EXPORT_CODE_MAX_CHARS, |c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
    })
    .then(|| code.to_string())
}

/// A label: trimmed, 1 to 60 characters on one line, with the character rule of free text.
pub fn catalogue_label(label: &str) -> Option<String> {
    line(label, LABEL_MAX_CHARS)
}

/// A cost centre: trimmed, 1 to 50 characters on one line, with the character rule of free text.
pub fn cost_centre(value: &str) -> Option<String> {
    line(value, COST_CENTRE_MAX_CHARS)
}

fn line(value: &str, max: usize) -> Option<String> {
    let value = value.trim();
    let chars = value.chars().count();
    ((1..=max).contains(&chars) && single_line_allowed(value)).then(|| value.to_string())
}

/// Whether `value` has 1 to `max` characters, the first a letter or digit, all `allowed`.
fn plain(value: &str, max: usize, allowed: impl Fn(char) -> bool) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() && allowed(c))
        && value.chars().count() <= max
        && chars.all(allowed)
}

/// What a time kind stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KindCategory {
    /// Time away from work: sickness, holiday, leave.
    Absence,
    /// Overtime taken back as time off.
    OvertimeTake,
    /// The overtime part of worked minutes.
    OvertimeAccrue,
    /// Work that was planned on top of the schedule.
    PlannedExtra,
}

impl KindCategory {
    pub const ALL: [KindCategory; 4] = [
        Self::Absence,
        Self::OvertimeTake,
        Self::OvertimeAccrue,
        Self::PlannedExtra,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Absence => "absence",
            Self::OvertimeTake => "overtime_take",
            Self::OvertimeAccrue => "overtime_accrue",
            Self::PlannedExtra => "planned_extra",
        }
    }

    /// Whether `pay` and `entered_by` mean something for this category.
    pub fn has_pay_and_entry(self) -> bool {
        matches!(self, Self::Absence | Self::OvertimeTake)
    }
}

impl FromStr for KindCategory {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .ok_or_else(|| ParseEnumError {
                kind: "kind_category",
                value: s.to_string(),
            })
    }
}

/// How an absence is paid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pay {
    #[default]
    Paid,
    /// Paid from a leave balance.
    Leave,
    Unpaid,
}

impl Pay {
    pub const ALL: [Pay; 3] = [Self::Paid, Self::Leave, Self::Unpaid];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paid => "paid",
            Self::Leave => "leave",
            Self::Unpaid => "unpaid",
        }
    }
}

impl FromStr for Pay {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|p| p.as_str() == s)
            .ok_or_else(|| ParseEnumError {
                kind: "pay",
                value: s.to_string(),
            })
    }
}

/// Who may enter a kind on a day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnteredBy {
    #[default]
    Manager,
    Employee,
}

impl EnteredBy {
    pub const ALL: [EnteredBy; 2] = [Self::Manager, Self::Employee];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manager => "manager",
            Self::Employee => "employee",
        }
    }
}

impl FromStr for EnteredBy {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|e| e.as_str() == s)
            .ok_or_else(|| ParseEnumError {
                kind: "entered_by",
                value: s.to_string(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_short_lower_case_and_plain() {
        assert_eq!(
            catalogue_key(" sick-leave_2 ").as_deref(),
            Some("sick-leave_2")
        );
        assert_eq!(catalogue_key("a").as_deref(), Some("a"));
        assert_eq!(catalogue_key("0x").as_deref(), Some("0x"));
        let longest = "a".repeat(KEY_MAX_CHARS);
        assert_eq!(catalogue_key(&longest), Some(longest));
        for bad in [
            "",
            "  ",
            "Sick",
            "-a",
            "_a",
            "a b",
            "a.b",
            "é",
            "a\nb",
            "a/b",
            &"a".repeat(KEY_MAX_CHARS + 1),
        ] {
            assert_eq!(catalogue_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn colours_are_six_hex_digits_in_lower_case() {
        assert_eq!(colour("#A1b2C3").as_deref(), Some("#a1b2c3"));
        assert_eq!(colour(" #00ff00 ").as_deref(), Some("#00ff00"));
        for bad in [
            "",
            "#fff",
            "a1b2c3",
            "#a1b2c",
            "#a1b2c34",
            "#gggggg",
            "rgb(0,0,0)",
            "# a1b2c3",
        ] {
            assert_eq!(colour(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn export_codes_are_short_and_plain() {
        assert_eq!(export_code(" X-12.b_c ").as_deref(), Some("X-12.b_c"));
        assert_eq!(export_code("7").as_deref(), Some("7"));
        let longest = "A".repeat(EXPORT_CODE_MAX_CHARS);
        assert_eq!(export_code(&longest), Some(longest));
        for bad in [
            "",
            " ",
            ".a",
            "-a",
            "_a",
            "a b",
            "a;b",
            "a,b",
            "é",
            "a\nb",
            &"A".repeat(EXPORT_CODE_MAX_CHARS + 1),
        ] {
            assert_eq!(export_code(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn labels_and_cost_centres_are_one_trimmed_line_of_limited_length() {
        assert_eq!(catalogue_label("  Ziekte ").as_deref(), Some("Ziekte"));
        assert_eq!(cost_centre(" 4100/a ").as_deref(), Some("4100/a"));
        let longest = "x".repeat(LABEL_MAX_CHARS);
        assert_eq!(catalogue_label(&longest), Some(longest));
        let longest = "x".repeat(COST_CENTRE_MAX_CHARS);
        assert_eq!(cost_centre(&longest), Some(longest));
        assert_eq!(catalogue_label(&"x".repeat(LABEL_MAX_CHARS + 1)), None);
        assert_eq!(cost_centre(&"x".repeat(COST_CENTRE_MAX_CHARS + 1)), None);
        for bad in ["", "  ", "a\nb", "a\tb", "a\u{200b}b", "a\u{202e}b"] {
            assert_eq!(catalogue_label(bad), None, "{bad:?}");
            assert_eq!(cost_centre(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn enums_round_trip_and_refuse_unknown_values() {
        for c in KindCategory::ALL {
            assert_eq!(c.as_str().parse::<KindCategory>(), Ok(c));
        }
        for p in Pay::ALL {
            assert_eq!(p.as_str().parse::<Pay>(), Ok(p));
        }
        for e in EnteredBy::ALL {
            assert_eq!(e.as_str().parse::<EnteredBy>(), Ok(e));
        }
        assert!("Absence".parse::<KindCategory>().is_err());
        assert!("".parse::<Pay>().is_err());
        assert!("admin".parse::<EnteredBy>().is_err());
    }

    #[test]
    fn pay_and_entry_only_matter_for_absence_and_overtime_take() {
        assert!(KindCategory::Absence.has_pay_and_entry());
        assert!(KindCategory::OvertimeTake.has_pay_and_entry());
        assert!(!KindCategory::OvertimeAccrue.has_pay_and_entry());
        assert!(!KindCategory::PlannedExtra.has_pay_and_entry());
    }
}
