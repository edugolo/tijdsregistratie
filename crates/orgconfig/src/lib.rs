//! Organisation configuration as TOML: parsing, validation and writing. No IO and no database:
//! `store::repo::org_config` reads the current state into an [`OrgConfig`] and applies one.
//!
//! [`parse`] reports every problem of a file together, so an operator fixes the file once.

mod check;
mod model;
#[cfg(test)]
mod tests;

pub use check::{Problem, slug_key, validate};
pub use model::*;

/// Parses and validates a file. Values come back normalised (trimmed, colours in lower case, blank
/// optional values removed). A syntax error or an unknown field is reported alone: the rest of
/// the file cannot be read then.
pub fn parse(text: &str) -> Result<OrgConfig, Vec<Problem>> {
    let config: OrgConfig = toml::from_str(text).map_err(|e| {
        vec![Problem {
            path: String::new(),
            message: e.message().to_string(),
        }]
    })?;
    validate(config)
}

/// Writes the file: `format_version` first, then the sections in file order, and the entries of a
/// section sorted by key (or code), so the output of an unchanged state is stable under version
/// control.
pub fn to_toml(config: &OrgConfig) -> Result<String, toml::ser::Error> {
    toml::to_string(&sorted(config))
}

/// The config with the entries of every section in the order [`to_toml`] writes them.
pub fn sorted(config: &OrgConfig) -> OrgConfig {
    let mut config = config.clone();
    sort(&mut config.site_group, |e| e.key.clone());
    sort(&mut config.site, |e| e.key.clone());
    sort(&mut config.steering_group, |e| e.code.to_lowercase());
    sort(&mut config.contract_type, |e| e.code.to_lowercase());
    sort(&mut config.time_kind, |e| e.key.clone());
    sort(&mut config.activity, |e| e.key.clone());
    config
}

fn sort<T>(entries: &mut Option<Vec<T>>, key: impl Fn(&T) -> String) {
    if let Some(entries) = entries {
        entries.sort_by_key(key);
    }
}
