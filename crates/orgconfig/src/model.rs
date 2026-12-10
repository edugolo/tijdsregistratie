//! The shape of an organisation file. Every section is optional: an absent section means "leave
//! that part of the configuration alone". People, roles, schedules and agreements are personal
//! data and never part of the file.

use std::fmt;
use std::str::FromStr;

use domain::{EnteredBy, KindCategory, Pay};
use serde::{Deserialize, Serialize};

/// The only file format version this code reads and writes.
pub const FORMAT_VERSION: u32 = 1;
/// Longest name of a site, site group or steering group, in characters (database CHECK).
pub const NAME_MAX_CHARS: usize = 100;
/// Longest address of a site, in characters.
pub const ADDRESS_MAX_CHARS: usize = 200;
/// Longest contract type code, in characters (database CHECK).
pub const CONTRACT_CODE_MAX_CHARS: usize = 20;

/// A part of the configuration that a file can describe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    SiteGroup,
    Site,
    SteeringGroup,
    ContractType,
    TimeKind,
    Activity,
}

impl Section {
    /// In the order a file is written and applied: groups before the sites that refer to them.
    pub const ALL: [Section; 6] = [
        Self::SiteGroup,
        Self::Site,
        Self::SteeringGroup,
        Self::ContractType,
        Self::TimeKind,
        Self::Activity,
    ];

    /// The name of the table in the file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SiteGroup => "site_group",
            Self::Site => "site",
            Self::SteeringGroup => "steering_group",
            Self::ContractType => "contract_type",
            Self::TimeKind => "time_kind",
            Self::Activity => "activity",
        }
    }
}

impl fmt::Display for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An unknown section name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseSectionError(pub String);

impl fmt::Display for ParseSectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown section {:?}", self.0)
    }
}

impl std::error::Error for ParseSectionError {}

impl FromStr for Section {
    type Err = ParseSectionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|section| section.as_str() == s)
            .ok_or_else(|| ParseSectionError(s.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrgConfig {
    #[serde(default = "version")]
    pub format_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_group: Option<Vec<SiteGroupEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<Vec<SiteEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steering_group: Option<Vec<SteeringGroupEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_type: Option<Vec<ContractTypeEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_kind: Option<Vec<TimeKindEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<Vec<ActivityEntry>>,
}

impl Default for OrgConfig {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            site_group: None,
            site: None,
            steering_group: None,
            contract_type: None,
            time_kind: None,
            activity: None,
        }
    }
}

impl OrgConfig {
    /// The sections the file describes, in file order.
    pub fn sections(&self) -> Vec<Section> {
        Section::ALL
            .into_iter()
            .filter(|s| match s {
                Section::SiteGroup => self.site_group.is_some(),
                Section::Site => self.site.is_some(),
                Section::SteeringGroup => self.steering_group.is_some(),
                Section::ContractType => self.contract_type.is_some(),
                Section::TimeKind => self.time_kind.is_some(),
                Section::Activity => self.activity.is_some(),
            })
            .collect()
    }
}

fn version() -> u32 {
    FORMAT_VERSION
}

fn yes() -> bool {
    true
}

fn default_break_minutes() -> i32 {
    30
}

fn default_break_after_minutes() -> i32 {
    360
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ZonePolicy {
    #[default]
    Flag,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteGroupEntry {
    pub key: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_centre: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteEntry {
    pub key: String,
    pub name: String,
    /// The key of a `site_group`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lng: Option<f64>,
    pub radius_m: f64,
    #[serde(default)]
    pub zone_policy: ZonePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_centre: Option<String>,
    #[serde(default = "default_break_minutes")]
    pub break_minutes: i32,
    #[serde(default = "default_break_after_minutes")]
    pub break_after_minutes: i32,
    /// Omitted: as the organisation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub difference_margin_minutes: Option<i32>,
    #[serde(default = "yes")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteeringGroupEntry {
    pub code: String,
    pub name: String,
    #[serde(default = "yes")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractTypeEntry {
    pub code: String,
    pub label: String,
    #[serde(default = "yes")]
    pub clocks: bool,
    #[serde(default = "yes")]
    pub accrues_overtime: bool,
    #[serde(default = "yes")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeKindEntry {
    pub key: String,
    pub label: String,
    pub category: KindCategory,
    pub colour: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_code: Option<String>,
    /// Only meant for absences and overtime taken; other categories are stored with the defaults.
    #[serde(default)]
    pub pay: Pay,
    #[serde(default)]
    pub entered_by: EnteredBy,
    /// False: the payroll provider fills the kind itself.
    #[serde(default = "yes")]
    pub exported: bool,
    /// Omitted: keep the stored order (0 for a new entry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i16>,
    #[serde(default = "yes")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityEntry {
    pub key: String,
    pub label: String,
    pub colour: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_centre: Option<String>,
    /// Omitted: keep the stored order (0 for a new entry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i16>,
    #[serde(default = "yes")]
    pub active: bool,
}
