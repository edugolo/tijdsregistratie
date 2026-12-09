//! Pure helpers of the export and integration screens: period check, file names, checksum
//! display, how blocking problems are read from a server answer and the API key form. No browser
//! calls, so everything here is unit tested.

use chrono::NaiveDate;
use dioxus::prelude::ServerFnError;
use i18n_embed_fl::fl;
use uuid::Uuid;

use crate::api::export::{ExportProblemsDto, ExportProfileDto, ProfileProblemDto, TimeBasisDto};
use crate::api::integrations::ApiKeyDto;
use crate::client::i18n::LANGUAGE_LOADER;

/// Longest export period in days (the server refuses more).
pub const MAX_EXPORT_DAYS: i64 = 366;
/// Characters of the checksum shown to the person.
const CHECKSUM_SHOWN: usize = 12;
const FALLBACK_FILENAME: &str = "export";
const KEY_NAME_MAX_CHARS: usize = 100;

/// Largest profile TOML the server accepts, in bytes; the file picker refuses bigger files.
pub const PROFILE_TOML_MAX_BYTES: usize = 65_536;

/// Why a chosen profile file cannot be used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProfileFileError {
    TooLarge,
    NotUtf8,
}

/// Whether a file of `size` bytes is small enough to be read at all.
pub fn profile_file_size_ok(size: u64) -> bool {
    usize::try_from(size).is_ok_and(|size| size <= PROFILE_TOML_MAX_BYTES)
}

/// The text of a chosen profile file: at most [`PROFILE_TOML_MAX_BYTES`], valid UTF-8, without a
/// leading byte order mark.
pub fn decode_profile_file(bytes: &[u8]) -> Result<String, ProfileFileError> {
    if bytes.len() > PROFILE_TOML_MAX_BYTES {
        return Err(ProfileFileError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| ProfileFileError::NotUtf8)?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text).to_string())
}

/// The top-level `name = "..."` of a profile TOML (before the first table header), if any.
pub fn profile_name_from_toml(toml: &str) -> Option<String> {
    let value = toml
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| {
            let rest = line.strip_prefix("name")?.trim_start().strip_prefix('=')?;
            Some(rest.trim_start())
        })?;
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut name = String::new();
    let mut chars = value[1..].chars();
    loop {
        match chars.next()? {
            c if c == quote => break,
            '\\' if quote == '"' => name.push(chars.next()?),
            c => name.push(c),
        }
    }
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// A file name without its extension, as a fallback profile name.
pub fn profile_name_from_file_name(file: &str) -> Option<String> {
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem).trim();
    (!stem.is_empty()).then(|| stem.to_string())
}

/// `from` is not after `to` and the period is at most [`MAX_EXPORT_DAYS`] days.
pub fn export_range_valid(from: NaiveDate, to: NaiveDate) -> bool {
    (0..MAX_EXPORT_DAYS).contains(&(to - from).num_days())
}

/// The file name for the browser's download: no path parts, no control characters.
pub fn safe_filename(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    if clean.is_empty() {
        FALLBACK_FILENAME.to_string()
    } else {
        clean.to_string()
    }
}

/// The first characters of a SHA-256 hex digest, the "controlegetal".
pub fn short_checksum(sha256: &str) -> String {
    sha256.chars().take(CHECKSUM_SHOWN).collect()
}

/// One blocking problem, ready to show.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ProblemView {
    /// A school without validation for `from..=to`; links to Uren for that school and stretch.
    Unvalidated {
        site_id: Uuid,
        site_name: String,
        from: NaiveDate,
        to: NaiveDate,
    },
    /// A person with hours but no payroll number; opens the person panel.
    MissingPayroll { person_id: Uuid, name: String },
    /// A person with days that belong to no steering group, where the export needs one; opens the
    /// person panel.
    MissingSteeringGroup { person_id: Uuid, name: String },
    /// A person with a character the file encoding cannot hold; opens the person panel.
    Unencodable { person_id: Uuid, name: String },
}

/// Problems in reading order: unvalidated stretches by school name and date, then people without
/// a payroll number by name, then people without a steering group by name, then people with
/// unencodable data by name.
pub fn problem_views(problems: &ExportProblemsDto) -> Vec<ProblemView> {
    let mut unvalidated: Vec<_> = problems.unvalidated.iter().collect();
    unvalidated.sort_by(|a, b| (&a.site_name, a.from).cmp(&(&b.site_name, b.from)));
    let mut missing: Vec<_> = problems.missing_payroll.iter().collect();
    missing.sort_by(|a, b| a.name.cmp(&b.name));
    let mut no_group: Vec<_> = problems.missing_steering_group.iter().collect();
    no_group.sort_by(|a, b| a.name.cmp(&b.name));
    let mut unencodable: Vec<_> = problems.unencodable.iter().collect();
    unencodable.sort_by(|a, b| a.name.cmp(&b.name));
    unvalidated
        .into_iter()
        .map(|p| ProblemView::Unvalidated {
            site_id: p.site_id,
            site_name: p.site_name.clone(),
            from: p.from,
            to: p.to,
        })
        .chain(missing.into_iter().map(|p| ProblemView::MissingPayroll {
            person_id: p.person_id,
            name: p.name.clone(),
        }))
        .chain(
            no_group
                .into_iter()
                .map(|p| ProblemView::MissingSteeringGroup {
                    person_id: p.person_id,
                    name: p.name.clone(),
                }),
        )
        .chain(unencodable.into_iter().map(|p| ProblemView::Unencodable {
            person_id: p.person_id,
            name: p.name.clone(),
        }))
        .collect()
}

/// Why the server refused to generate an export right now, apart from the problems.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// Other exports are being generated (429): try again in a moment.
    Busy,
    /// More rows than one export may hold (413): choose less.
    TooLarge,
}

pub fn refusal(error: &ServerFnError) -> Option<Refusal> {
    match error {
        ServerFnError::ServerError { code: 429, .. } => Some(Refusal::Busy),
        ServerFnError::ServerError { code: 413, .. } => Some(Refusal::TooLarge),
        _ => None,
    }
}

/// The problems of a refused export (409, in the details of the answer).
pub fn blocked_problems(error: &ServerFnError) -> Option<ExportProblemsDto> {
    match error {
        ServerFnError::ServerError {
            code: 409,
            details: Some(details),
            ..
        } => serde_json::from_value(details.clone()).ok(),
        _ => None,
    }
}

/// The problems of a refused profile (400, in the details of the answer); empty when the answer
/// has none or they cannot be read.
pub fn profile_problems(error: &ServerFnError) -> Vec<ProfileProblemDto> {
    match error {
        ServerFnError::ServerError {
            code: 400,
            details: Some(details),
            ..
        } => serde_json::from_value(details.clone()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// One profile problem as shown to staff: a Flemish sentence, plus the parser's own technical
/// text (multi-line, untranslated) when there is one.
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileMessage {
    pub text: String,
    pub detail: Option<String>,
}

impl ProfileMessage {
    pub fn plain(text: String) -> Self {
        Self { text, detail: None }
    }
}

/// The problems of a refused profile (400) as Flemish messages.
pub fn profile_messages(error: &ServerFnError) -> Vec<ProfileMessage> {
    profile_problems(error)
        .iter()
        .map(|problem| ProfileMessage {
            text: profile_problem_text(problem),
            detail: profile_problem_detail(problem).map(str::to_owned),
        })
        .collect()
}

/// The technical text of a parse or format problem, shown apart from the sentence.
pub fn profile_problem_detail(problem: &ProfileProblemDto) -> Option<&str> {
    match problem {
        ProfileProblemDto::Parse { detail } | ProfileProblemDto::Format { detail } => {
            Some(detail.as_str())
        }
        _ => None,
    }
}

/// One profile problem as a Flemish sentence.
pub fn profile_problem_text(problem: &ProfileProblemDto) -> String {
    use ProfileProblemDto as P;
    match problem {
        P::UnsupportedVersion { found, expected } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-unsupported-version",
            found = found.to_string(),
            expected = expected.to_string()
        ),
        P::EmptyName => fl!(LANGUAGE_LOADER, "profile-problem-empty-name"),
        P::NoColumns => fl!(LANGUAGE_LOADER, "profile-problem-no-columns"),
        P::BadSeparator { found } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-bad-separator",
            found = found.as_str()
        ),
        P::BadDecimalSeparator { found } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-bad-decimal-separator",
            found = found.as_str()
        ),
        P::SeparatorsEqual => fl!(LANGUAGE_LOADER, "profile-problem-separators-equal"),
        P::EncodingOnlyCsv => fl!(LANGUAGE_LOADER, "profile-problem-encoding-only-csv"),
        P::BomOnlyUtf8 => fl!(LANGUAGE_LOADER, "profile-problem-bom-only-utf8"),
        P::BadSheetName { found } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-bad-sheet-name",
            found = found.as_str()
        ),
        P::FieldNotPerPeriod {
            column,
            header,
            field,
        } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-field-not-per-period",
            column = column.to_string(),
            header = header.as_str(),
            field = field.as_str()
        ),
        P::BadDatePattern { field, pattern } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-bad-date-pattern",
            field = field.as_str(),
            pattern = pattern.as_str()
        ),
        P::BadTimePattern { field, pattern } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-bad-time-pattern",
            field = field.as_str(),
            pattern = pattern.as_str()
        ),
        P::BadDurationFormat { field, format } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-bad-duration-format",
            field = field.as_str(),
            format = format.as_str()
        ),
        P::FormatNotAllowed { field, format } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-format-not-allowed",
            field = field.as_str(),
            format = format.as_str()
        ),
        P::CodeColumnNeedsWorked => {
            fl!(LANGUAGE_LOADER, "profile-problem-code-column-needs-worked")
        }
        P::EmptyCodeMapping => fl!(LANGUAGE_LOADER, "profile-problem-empty-code-mapping"),
        P::Parse { .. } => fl!(LANGUAGE_LOADER, "profile-problem-parse"),
        P::MissingCode { kind } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-missing-code",
            kind = kind.as_str()
        ),
        P::Unencodable { encoding } => fl!(
            LANGUAGE_LOADER,
            "profile-problem-unencodable",
            encoding = encoding.as_str()
        ),
        P::Format { .. } => fl!(LANGUAGE_LOADER, "profile-problem-format"),
    }
}

/// The Flemish name and description of a shipped profile, by its key.
fn shipped_profile_texts(key: &str) -> Option<(String, String)> {
    match key {
        "generic-csv" => Some((
            fl!(LANGUAGE_LOADER, "profile-shipped-generic-csv-name"),
            fl!(LANGUAGE_LOADER, "profile-shipped-generic-csv-description"),
        )),
        "generic-xlsx" => Some((
            fl!(LANGUAGE_LOADER, "profile-shipped-generic-xlsx-name"),
            fl!(LANGUAGE_LOADER, "profile-shipped-generic-xlsx-description"),
        )),
        _ => None,
    }
}

/// The Flemish texts of a shipped profile; `None` for custom profiles and unknown keys.
fn shipped_texts(profile: &ExportProfileDto) -> Option<(String, String)> {
    profile
        .shipped
        .then(|| shipped_profile_texts(&profile.key))
        .flatten()
}

/// The name to show for a profile: Flemish for a shipped one, otherwise the stored name.
pub fn profile_name(profile: &ExportProfileDto) -> String {
    shipped_texts(profile).map_or_else(|| profile.name.clone(), |(name, _)| name)
}

/// The profile name of an earlier export: Flemish for a shipped profile, otherwise the name stored
/// with the export. `None` when the profile is gone.
pub fn history_profile_name(key: &str, stored: Option<&str>) -> Option<String> {
    shipped_profile_texts(key)
        .map(|(name, _)| name)
        .or_else(|| stored.map(str::to_owned))
}

/// The description to show for a profile: Flemish for a shipped one, otherwise the stored one.
pub fn profile_description(profile: &ExportProfileDto) -> String {
    shipped_texts(profile).map_or_else(
        || profile.description.clone(),
        |(_, description)| description,
    )
}

/// The basis the person chose, for the server.
pub fn basis_choice(contract: bool) -> TimeBasisDto {
    if contract {
        TimeBasisDto::Contract
    } else {
        TimeBasisDto::Registered
    }
}

/// How the last preview relates to the current choices.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PreviewState {
    /// No preview was made yet.
    Missing,
    /// A preview exists, but the choices changed since.
    Stale,
    /// A preview of exactly the current choices.
    Fresh { row_count: u32, has_problems: bool },
}

/// Why Downloaden is disabled, when the person needs to be told.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DownloadHint {
    /// No preview of these choices yet.
    NeedPreview,
    /// The preview holds no validated hours.
    NoRows,
}

/// Whether Downloaden can be pressed and, if not, why.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DownloadGate {
    pub enabled: bool,
    /// `None` while working and for problems: those show their own text.
    pub hint: Option<DownloadHint>,
}

/// Downloaden needs a fresh preview with rows and without problems, and nothing running.
pub fn download_gate(preview: PreviewState, busy: bool) -> DownloadGate {
    let (enabled, hint) = match preview {
        PreviewState::Missing | PreviewState::Stale => (false, Some(DownloadHint::NeedPreview)),
        PreviewState::Fresh {
            has_problems: true, ..
        } => (false, None),
        PreviewState::Fresh { row_count: 0, .. } => (false, Some(DownloadHint::NoRows)),
        PreviewState::Fresh { .. } => (true, None),
    };
    DownloadGate {
        enabled: enabled && !busy,
        hint: if busy { None } else { hint },
    }
}

/// Expiry choices of a new API key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Expiry {
    Days30,
    Days90,
    Days365,
    Never,
}

impl Expiry {
    pub const ALL: [Self; 4] = [Self::Days30, Self::Days90, Self::Days365, Self::Never];

    pub fn days(self) -> Option<u32> {
        match self {
            Self::Days30 => Some(30),
            Self::Days90 => Some(90),
            Self::Days365 => Some(365),
            Self::Never => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyFormError {
    NameEmpty,
    NameTooLong,
    NoScopes,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyStatus {
    Active,
    Expired,
    Revoked,
}

/// Revoked wins over expired; a key expires at the moment `expires_at_ms` is reached.
pub fn key_status(key: &ApiKeyDto, now_ms: i64) -> KeyStatus {
    if key.revoked_at_ms.is_some() {
        KeyStatus::Revoked
    } else if key.expires_at_ms.is_some_and(|at| at <= now_ms) {
        KeyStatus::Expired
    } else {
        KeyStatus::Active
    }
}

/// The name is 1 to 100 characters once trimmed and at least one scope is chosen. Returns the
/// trimmed name.
pub fn check_key_form(name: &str, scopes: &[String]) -> Result<String, KeyFormError> {
    let name = name.trim();
    match name.chars().count() {
        0 => Err(KeyFormError::NameEmpty),
        n if n > KEY_NAME_MAX_CHARS => Err(KeyFormError::NameTooLong),
        _ if scopes.is_empty() => Err(KeyFormError::NoScopes),
        _ => Ok(name.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::export::{
        MissingPayrollDto, MissingSteeringGroupDto, UnencodablePersonDto, UnvalidatedPeriodDto,
    };
    use serde_json::json;

    #[test]
    fn profile_file_size_limit_is_the_server_limit() {
        assert!(profile_file_size_ok(65_536));
        assert!(!profile_file_size_ok(65_537));
    }

    #[test]
    fn decode_accepts_text_up_to_the_limit() {
        assert_eq!(
            decode_profile_file(b"name = \"x\"\n").as_deref(),
            Ok("name = \"x\"\n")
        );
        assert_eq!(
            decode_profile_file(&vec![b'a'; 65_536]).map(|t| t.len()),
            Ok(65_536)
        );
        assert_eq!(
            decode_profile_file(&vec![b'a'; 65_537]),
            Err(ProfileFileError::TooLarge)
        );
    }

    #[test]
    fn decode_strips_a_byte_order_mark() {
        assert_eq!(
            decode_profile_file(b"\xEF\xBB\xBFa = 1").as_deref(),
            Ok("a = 1")
        );
    }

    #[test]
    fn decode_refuses_other_encodings() {
        assert_eq!(
            decode_profile_file(&[0x6e, 0xff, 0xfe]),
            Err(ProfileFileError::NotUtf8)
        );
    }

    #[test]
    fn name_is_read_from_the_top_level_line() {
        let toml = "profile_version = 1\nname = \"Loon CSV\"\nformat = \"csv\"\n";
        assert_eq!(profile_name_from_toml(toml).as_deref(), Some("Loon CSV"));
        assert_eq!(
            profile_name_from_toml("  name=\"A\"  # c").as_deref(),
            Some("A")
        );
        assert_eq!(profile_name_from_toml("name = 'B'").as_deref(), Some("B"));
        assert_eq!(
            profile_name_from_toml("name = \"Zeg \\\"hoi\\\"\"").as_deref(),
            Some("Zeg \"hoi\"")
        );
    }

    #[test]
    fn name_ignores_other_keys_tables_and_blanks() {
        assert_eq!(profile_name_from_toml(""), None);
        assert_eq!(profile_name_from_toml("names = \"x\""), None);
        assert_eq!(
            profile_name_from_toml("description = \"name = \\\"x\\\"\""),
            None
        );
        assert_eq!(profile_name_from_toml("[[columns]]\nname = \"x\""), None);
        assert_eq!(profile_name_from_toml("name = \"  \""), None);
        assert_eq!(profile_name_from_toml("name = 5"), None);
    }

    #[test]
    fn name_from_file_name_drops_the_extension() {
        assert_eq!(
            profile_name_from_file_name("loon.toml").as_deref(),
            Some("loon")
        );
        assert_eq!(
            profile_name_from_file_name("a.b.toml").as_deref(),
            Some("a.b")
        );
        assert_eq!(profile_name_from_file_name("loon").as_deref(), Some("loon"));
        assert_eq!(profile_name_from_file_name(".toml"), None);
        assert_eq!(profile_name_from_file_name(""), None);
    }

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn fresh(row_count: u32, has_problems: bool) -> PreviewState {
        PreviewState::Fresh {
            row_count,
            has_problems,
        }
    }

    fn gate(enabled: bool, hint: Option<DownloadHint>) -> DownloadGate {
        DownloadGate { enabled, hint }
    }

    #[test]
    fn download_gate_without_preview_asks_for_one() {
        let want = gate(false, Some(DownloadHint::NeedPreview));
        assert_eq!(download_gate(PreviewState::Missing, false), want);
        assert_eq!(download_gate(PreviewState::Stale, false), want);
    }

    #[test]
    fn download_gate_with_problems_has_no_extra_hint() {
        assert_eq!(download_gate(fresh(5, true), false), gate(false, None));
        assert_eq!(download_gate(fresh(0, true), false), gate(false, None));
    }

    #[test]
    fn download_gate_with_zero_rows_says_so() {
        assert_eq!(
            download_gate(fresh(0, false), false),
            gate(false, Some(DownloadHint::NoRows))
        );
    }

    #[test]
    fn download_gate_is_open_for_a_clean_preview_with_rows() {
        assert_eq!(download_gate(fresh(42, false), false), gate(true, None));
    }

    #[test]
    fn download_gate_is_closed_without_hint_while_busy() {
        assert_eq!(download_gate(fresh(42, false), true), gate(false, None));
        assert_eq!(download_gate(PreviewState::Stale, true), gate(false, None));
        assert_eq!(download_gate(fresh(0, false), true), gate(false, None));
    }

    #[test]
    fn a_period_is_at_most_366_days() {
        assert!(export_range_valid(date(2026, 1, 1), date(2026, 1, 1)));
        assert!(export_range_valid(date(2026, 1, 1), date(2027, 1, 1)));
        assert!(!export_range_valid(date(2026, 1, 1), date(2027, 1, 2)));
        assert!(!export_range_valid(date(2026, 1, 2), date(2026, 1, 1)));
    }

    #[test]
    fn filenames_lose_paths_and_control_characters() {
        assert_eq!(safe_filename("uren-2026-10.csv"), "uren-2026-10.csv");
        assert_eq!(safe_filename("../../etc/passwd"), "passwd");
        assert_eq!(safe_filename("a\\b\\c.xlsx"), "c.xlsx");
        assert_eq!(safe_filename("uren\n2026.csv"), "uren2026.csv");
        assert_eq!(safe_filename("  "), "export");
        assert_eq!(safe_filename("dir/"), "export");
    }

    #[test]
    fn the_checksum_is_cut_to_twelve_characters() {
        assert_eq!(short_checksum("0123456789abcdef0123"), "0123456789ab");
        assert_eq!(short_checksum("abc"), "abc");
    }

    #[test]
    fn problems_are_listed_by_school_then_by_name() {
        let problems = ExportProblemsDto {
            unvalidated: vec![
                UnvalidatedPeriodDto {
                    site_id: id(2),
                    site_name: "Zuid".into(),
                    from: date(2026, 10, 1),
                    to: date(2026, 10, 31),
                },
                UnvalidatedPeriodDto {
                    site_id: id(1),
                    site_name: "Noord".into(),
                    from: date(2026, 10, 15),
                    to: date(2026, 10, 31),
                },
                UnvalidatedPeriodDto {
                    site_id: id(1),
                    site_name: "Noord".into(),
                    from: date(2026, 10, 1),
                    to: date(2026, 10, 5),
                },
            ],
            missing_payroll: vec![
                MissingPayrollDto {
                    person_id: id(11),
                    name: "Zoë Test".into(),
                },
                MissingPayrollDto {
                    person_id: id(12),
                    name: "Amira Test".into(),
                },
            ],
            unencodable: vec![
                UnencodablePersonDto {
                    person_id: id(22),
                    name: "日本 Zed".into(),
                },
                UnencodablePersonDto {
                    person_id: id(21),
                    name: "Bo".into(),
                },
            ],
            missing_steering_group: vec![
                MissingSteeringGroupDto {
                    person_id: id(32),
                    name: "Yara Test".into(),
                },
                MissingSteeringGroupDto {
                    person_id: id(31),
                    name: "Bram Test".into(),
                },
            ],
        };
        let views = problem_views(&problems);
        let names: Vec<String> = views
            .iter()
            .map(|v| match v {
                ProblemView::Unvalidated {
                    site_name, from, ..
                } => format!("{site_name} {from}"),
                ProblemView::MissingPayroll { name, .. }
                | ProblemView::MissingSteeringGroup { name, .. }
                | ProblemView::Unencodable { name, .. } => name.clone(),
            })
            .collect();
        assert_eq!(
            names,
            [
                "Noord 2026-10-01",
                "Noord 2026-10-15",
                "Zuid 2026-10-01",
                "Amira Test",
                "Zoë Test",
                "Bram Test",
                "Yara Test",
                "Bo",
                "日本 Zed"
            ]
        );
        assert!(problem_views(&ExportProblemsDto::default()).is_empty());
    }

    fn server_error(code: u16, details: Option<serde_json::Value>) -> ServerFnError {
        ServerFnError::ServerError {
            message: "x".into(),
            code,
            details,
        }
    }

    #[test]
    fn a_409_carries_the_problems() {
        let details = json!({
            "unvalidated": [{
                "site_id": id(1), "site_name": "Noord", "from": "2026-10-01", "to": "2026-10-31"
            }],
            "missing_payroll": [{ "person_id": id(2), "name": "Amira Test" }],
            "unencodable": [{ "person_id": id(3), "name": "Bo" }]
        });
        let problems = blocked_problems(&server_error(409, Some(details))).unwrap();
        assert_eq!(problems.unvalidated.len(), 1);
        assert_eq!(problems.missing_payroll[0].name, "Amira Test");
        assert_eq!(problems.unencodable[0].name, "Bo");
        // An answer without the list (older server) still reads.
        let older = json!({ "unvalidated": [], "missing_payroll": [] });
        assert!(
            blocked_problems(&server_error(409, Some(older)))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn busy_and_too_large_are_told_apart() {
        assert_eq!(refusal(&server_error(429, None)), Some(Refusal::Busy));
        assert_eq!(refusal(&server_error(413, None)), Some(Refusal::TooLarge));
        assert_eq!(refusal(&server_error(500, None)), None);
        assert_eq!(refusal(&ServerFnError::new("boom")), None);
    }

    #[test]
    fn other_answers_carry_no_problems() {
        assert_eq!(blocked_problems(&server_error(409, None)), None);
        assert_eq!(blocked_problems(&server_error(500, Some(json!([])))), None);
        assert_eq!(
            blocked_problems(&server_error(409, Some(json!("no")))),
            None
        );
        assert_eq!(blocked_problems(&ServerFnError::new("boom")), None);
    }

    #[test]
    fn a_400_carries_the_profile_problems() {
        let error = server_error(
            400,
            Some(json!([
                {"code": "bad_separator", "found": "ab"},
                {"code": "empty_name"}
            ])),
        );
        assert_eq!(
            profile_problems(&error),
            [
                ProfileProblemDto::BadSeparator { found: "ab".into() },
                ProfileProblemDto::EmptyName
            ]
        );
        assert_eq!(
            profile_messages(&error),
            [
                ProfileMessage::plain(
                    "De separator moet één ASCII-teken zijn, geen aanhalingsteken en geen nieuwe regel. Nu: “ab”.".into()
                ),
                ProfileMessage::plain("Geef het profiel een naam (name).".into())
            ]
        );
    }

    #[test]
    fn unreadable_profile_details_give_no_problems() {
        assert!(profile_problems(&server_error(400, None)).is_empty());
        assert!(profile_problems(&server_error(400, Some(json!({"a": 1})))).is_empty());
        assert!(profile_problems(&server_error(400, Some(json!(["plain text"])))).is_empty());
        assert!(
            profile_problems(&server_error(
                400,
                Some(json!([{"code": "from_the_future"}]))
            ))
            .is_empty()
        );
        assert!(
            profile_messages(&server_error(500, Some(json!([{"code": "empty_name"}])))).is_empty()
        );
    }

    #[test]
    fn problems_are_phrased_with_their_values() {
        assert_eq!(
            profile_problem_text(&ProfileProblemDto::FieldNotPerPeriod {
                column: 2,
                header: "Dag".into(),
                field: "date".into(),
            }),
            "Kolom 2 “Dag”: het veld “date” kan niet bij granularity per_period."
        );
        assert_eq!(
            profile_problem_text(&ProfileProblemDto::UnsupportedVersion {
                found: 2,
                expected: 1
            }),
            "Deze versie van het profiel (profile_version 2) wordt niet ondersteund. Gebruik 1."
        );
        assert_eq!(
            profile_problem_text(&ProfileProblemDto::BadDatePattern {
                field: "date".into(),
                pattern: "%Q".into()
            }),
            "Kolom “date”: “%Q” is geen geldig datumpatroon."
        );
        assert_eq!(
            profile_problem_text(&ProfileProblemDto::Parse {
                detail: "line 1".into()
            }),
            "De tekst van het profiel kan niet gelezen worden."
        );
        assert_eq!(
            profile_problem_detail(&ProfileProblemDto::Parse {
                detail: "line 1\n  | x".into()
            }),
            Some("line 1\n  | x")
        );
        assert_eq!(profile_problem_detail(&ProfileProblemDto::EmptyName), None);
    }

    fn profile_dto(key: &str, shipped: bool) -> ExportProfileDto {
        ExportProfileDto {
            key: key.into(),
            name: "Stored name".into(),
            description: "Stored description".into(),
            format: "csv".into(),
            shipped,
            active: true,
            toml: String::new(),
        }
    }

    #[test]
    fn shipped_profiles_show_flemish_texts() {
        let csv = profile_dto("generic-csv", true);
        assert_eq!(profile_name(&csv), "Algemeen CSV-bestand");
        assert_eq!(
            history_profile_name("generic-csv", Some("Generic CSV")).as_deref(),
            Some("Algemeen CSV-bestand")
        );
        assert_eq!(
            history_profile_name("0b0f6f3e-0000-4000-8000-000000000000", Some("Eigen")).as_deref(),
            Some("Eigen")
        );
        assert_eq!(history_profile_name("generic-csv-old", None), None);
        assert!(profile_description(&csv).starts_with("Alle velden, één rij per persoon per dag."));
        assert_eq!(
            profile_name(&profile_dto("generic-xlsx", true)),
            "Algemeen Excel-bestand"
        );
    }

    #[test]
    fn other_profiles_keep_their_stored_texts() {
        // An unknown shipped key, and a custom profile that happens to use a shipped key.
        for profile in [
            profile_dto("future-profile", true),
            profile_dto("generic-csv", false),
        ] {
            assert_eq!(profile_name(&profile), "Stored name");
            assert_eq!(profile_description(&profile), "Stored description");
        }
    }

    #[test]
    fn the_basis_follows_the_choice() {
        assert_eq!(basis_choice(false), TimeBasisDto::Registered);
        assert_eq!(basis_choice(true), TimeBasisDto::Contract);
    }

    #[test]
    fn expiry_presets_in_days() {
        let days: Vec<_> = Expiry::ALL.iter().map(|e| e.days()).collect();
        assert_eq!(days, [Some(30), Some(90), Some(365), None]);
    }

    fn key(expires: Option<i64>, revoked: Option<i64>) -> ApiKeyDto {
        ApiKeyDto {
            id: id(1),
            name: "Sync".into(),
            prefix: "tr_live_Ab3dEf9h".into(),
            scopes: vec!["people:read".into()],
            site_ids: None,
            created_at_ms: 0,
            expires_at_ms: expires,
            last_used_at_ms: None,
            revoked_at_ms: revoked,
        }
    }

    #[test]
    fn key_status_by_revocation_and_expiry() {
        assert_eq!(key_status(&key(None, None), 1000), KeyStatus::Active);
        assert_eq!(key_status(&key(Some(2000), None), 1000), KeyStatus::Active);
        assert_eq!(key_status(&key(Some(1000), None), 1000), KeyStatus::Expired);
        assert_eq!(
            key_status(&key(Some(2000), Some(500)), 1000),
            KeyStatus::Revoked
        );
        assert_eq!(
            key_status(&key(Some(500), Some(400)), 1000),
            KeyStatus::Revoked
        );
    }

    #[test]
    fn a_key_needs_a_name_and_a_scope() {
        let scopes = vec!["people:read".to_string()];
        assert_eq!(
            check_key_form("  Payroll sync ", &scopes).as_deref(),
            Ok("Payroll sync")
        );
        assert_eq!(check_key_form("  ", &scopes), Err(KeyFormError::NameEmpty));
        assert_eq!(
            check_key_form(&"x".repeat(101), &scopes),
            Err(KeyFormError::NameTooLong)
        );
        assert!(check_key_form(&"x".repeat(100), &scopes).is_ok());
        assert_eq!(check_key_form("Sync", &[]), Err(KeyFormError::NoScopes));
    }
}
