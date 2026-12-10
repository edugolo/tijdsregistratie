//! Validation and normalisation of a parsed file. The value rules come from `domain` (the same
//! ones the database and the server functions enforce); this module only collects the problems.

use std::collections::HashSet;

use domain::{
    KindCategory, catalogue_key, catalogue_label, colour, cost_centre, export_code,
    single_line_allowed, steering_code,
};

use crate::model::{
    ADDRESS_MAX_CHARS, CONTRACT_CODE_MAX_CHARS, FORMAT_VERSION, NAME_MAX_CHARS, OrgConfig, Section,
    SiteEntry, TimeKindEntry,
};

/// One thing wrong with a file: where, and what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// For example `site[2].radius_m` (entries count from 1); empty for the file as a whole.
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

/// Checks a config and returns it normalised: trimmed values, colours in lower case, blank
/// optional values removed, and pay and entry defaults on kinds that do not use them. Every
/// problem is reported, not only the first.
pub fn validate(mut config: OrgConfig) -> Result<OrgConfig, Vec<Problem>> {
    let mut p = Problems::default();
    if config.format_version != FORMAT_VERSION {
        p.add(
            "format_version",
            format!("must be {FORMAT_VERSION}, this is the only supported version"),
        );
    }
    let group_keys: Option<HashSet<String>> = config.site_group.as_ref().map(|groups| {
        groups
            .iter()
            .filter_map(|g| catalogue_key(&g.key))
            .collect()
    });
    if let Some(groups) = &mut config.site_group {
        for (i, e) in groups.iter_mut().enumerate() {
            let at = Path::new(Section::SiteGroup, i);
            p.text(&at, "key", &mut e.key, catalogue_key);
            p.text(&at, "name", &mut e.name, name);
            p.optional(&at, "cost_centre", &mut e.cost_centre, cost_centre);
        }
        p.duplicates(
            Section::SiteGroup,
            "key",
            groups.iter().map(|e| e.key.clone()),
        );
    }
    if let Some(sites) = &mut config.site {
        for (i, e) in sites.iter_mut().enumerate() {
            p.site(&Path::new(Section::Site, i), e, group_keys.as_ref());
        }
        p.duplicates(Section::Site, "key", sites.iter().map(|e| e.key.clone()));
    }
    if let Some(groups) = &mut config.steering_group {
        for (i, e) in groups.iter_mut().enumerate() {
            let at = Path::new(Section::SteeringGroup, i);
            p.text(&at, "code", &mut e.code, steering_code);
            p.text(&at, "name", &mut e.name, name);
        }
        p.duplicates(
            Section::SteeringGroup,
            "code",
            groups.iter().map(|e| e.code.to_lowercase()),
        );
    }
    if let Some(types) = &mut config.contract_type {
        for (i, e) in types.iter_mut().enumerate() {
            let at = Path::new(Section::ContractType, i);
            p.text(&at, "code", &mut e.code, contract_code);
            p.text(&at, "label", &mut e.label, catalogue_label);
        }
        p.duplicates(
            Section::ContractType,
            "code",
            types.iter().map(|e| e.code.to_lowercase()),
        );
    }
    if let Some(kinds) = &mut config.time_kind {
        for (i, e) in kinds.iter_mut().enumerate() {
            p.time_kind(&Path::new(Section::TimeKind, i), e);
        }
        p.duplicates(
            Section::TimeKind,
            "key",
            kinds.iter().map(|e| e.key.clone()),
        );
        // The database allows one active accrual kind: the second one in the file would clash.
        let mut accruing = kinds
            .iter()
            .enumerate()
            .filter(|(_, e)| e.active && e.category == KindCategory::OvertimeAccrue);
        accruing.next();
        for (i, _) in accruing {
            p.add(
                Path::new(Section::TimeKind, i).field("category"),
                "only one active overtime_accrue kind is allowed",
            );
        }
    }
    if let Some(activities) = &mut config.activity {
        for (i, e) in activities.iter_mut().enumerate() {
            let at = Path::new(Section::Activity, i);
            p.text(&at, "key", &mut e.key, catalogue_key);
            p.text(&at, "label", &mut e.label, catalogue_label);
            p.text(&at, "colour", &mut e.colour, colour);
            p.optional(&at, "cost_centre", &mut e.cost_centre, cost_centre);
        }
        p.duplicates(
            Section::Activity,
            "key",
            activities.iter().map(|e| e.key.clone()),
        );
    }
    if p.0.is_empty() { Ok(config) } else { Err(p.0) }
}

/// A key made from a name, for files and rows that predate keys: lower case ASCII letters and
/// digits, runs of anything else become one `-`, at most 40 characters. `None` when nothing is
/// left.
pub fn slug_key(name: &str) -> Option<String> {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(domain::KEY_MAX_CHARS);
    catalogue_key(slug.trim_matches('-'))
}

fn name(value: &str) -> Option<String> {
    plain_line(value, NAME_MAX_CHARS)
}

fn address(value: &str) -> Option<String> {
    plain_line(value, ADDRESS_MAX_CHARS)
}

fn plain_line(value: &str, max: usize) -> Option<String> {
    let value = value.trim();
    ((1..=max).contains(&value.chars().count()) && single_line_allowed(value))
        .then(|| value.to_string())
}

/// 1 to 20 ASCII letters, digits, `_` or `-`, the first a letter or digit (database CHECK).
fn contract_code(value: &str) -> Option<String> {
    let value = value.trim();
    let mut chars = value.chars();
    (chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && value.chars().count() <= CONTRACT_CODE_MAX_CHARS
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
    .then(|| value.to_string())
}

/// Where an entry sits in the file, for messages.
struct Path(String);

impl Path {
    fn new(section: Section, index: usize) -> Self {
        Self(format!("{section}[{}]", index + 1))
    }

    fn field(&self, field: &str) -> String {
        format!("{}.{field}", self.0)
    }
}

#[derive(Default)]
struct Problems(Vec<Problem>);

impl Problems {
    fn add(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.0.push(Problem {
            path: path.into(),
            message: message.into(),
        });
    }

    /// Replaces `value` with its normalised form, or reports it.
    fn text(
        &mut self,
        at: &Path,
        field: &str,
        value: &mut String,
        rule: impl Fn(&str) -> Option<String>,
    ) {
        match rule(value) {
            Some(v) => *value = v,
            None => self.add(at.field(field), "is missing or not valid"),
        }
    }

    /// Like [`Self::text`] for a value that may be left out: blank means none.
    fn optional(
        &mut self,
        at: &Path,
        field: &str,
        value: &mut Option<String>,
        rule: impl Fn(&str) -> Option<String>,
    ) {
        if let Some(text) = value.take().filter(|v| !v.trim().is_empty()) {
            match rule(&text) {
                Some(v) => *value = Some(v),
                None => self.add(at.field(field), "is not valid"),
            }
        }
    }

    fn duplicates(&mut self, section: Section, field: &str, ids: impl Iterator<Item = String>) {
        let mut seen = HashSet::new();
        for (i, id) in ids.enumerate() {
            if !seen.insert(id) {
                self.add(
                    Path::new(section, i).field(field),
                    "appears more than once in the file",
                );
            }
        }
    }

    fn site(&mut self, at: &Path, e: &mut SiteEntry, groups: Option<&HashSet<String>>) {
        self.text(at, "key", &mut e.key, catalogue_key);
        self.text(at, "name", &mut e.name, name);
        self.optional(at, "address", &mut e.address, address);
        self.optional(at, "cost_centre", &mut e.cost_centre, cost_centre);
        self.optional(at, "group", &mut e.group, catalogue_key);
        if let (Some(group), Some(groups)) = (&e.group, groups)
            && !groups.contains(group)
        {
            self.add(
                at.field("group"),
                "is not the key of a site_group in the file",
            );
        }
        match (e.lat, e.lng) {
            (None, None) => {}
            (Some(lat), Some(lng)) => {
                if !(-90.0..=90.0).contains(&lat) {
                    self.add(at.field("lat"), "must be between -90 and 90");
                }
                if !(-180.0..=180.0).contains(&lng) {
                    self.add(at.field("lng"), "must be between -180 and 180");
                }
            }
            (Some(_), None) => self.add(at.field("lat"), "lat and lng must be given together"),
            (None, Some(_)) => self.add(at.field("lng"), "lat and lng must be given together"),
        }
        if !e.radius_m.is_finite() || e.radius_m <= 0.0 {
            self.add(at.field("radius_m"), "must be greater than 0");
        }
        if e.break_minutes < 0 {
            self.add(at.field("break_minutes"), "must not be negative");
        }
        if e.break_after_minutes < 0 {
            self.add(at.field("break_after_minutes"), "must not be negative");
        }
        if e.difference_margin_minutes
            .is_some_and(|m| !(0..=60).contains(&m))
        {
            self.add(
                at.field("difference_margin_minutes"),
                "must be between 0 and 60",
            );
        }
    }

    fn time_kind(&mut self, at: &Path, e: &mut TimeKindEntry) {
        self.text(at, "key", &mut e.key, catalogue_key);
        self.text(at, "label", &mut e.label, catalogue_label);
        self.text(at, "colour", &mut e.colour, colour);
        self.optional(at, "export_code", &mut e.export_code, export_code);
        // Pay and who enters only mean something for these categories: the others are stored
        // with the defaults, so a stored row never says more than it means.
        if !e.category.has_pay_and_entry() {
            e.pay = Default::default();
            e.entered_by = Default::default();
        }
    }
}
