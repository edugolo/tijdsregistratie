//! The legacy `sites.toml` of `seed-sites`: a thin layer over the organisation file. Entries get a
//! key made from their name; `store::repo::org_config::apply` then matches existing sites by name
//! once and stores that key on them.

use anyhow::{Context, Result, bail};
use orgconfig::{OrgConfig, SiteEntry, ZonePolicy, slug_key};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SitesFile {
    #[serde(default)]
    site: Vec<LegacySite>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySite {
    name: String,
    address: Option<String>,
    lat: Option<f64>,
    lng: Option<f64>,
    radius_m: f64,
    #[serde(default = "default_break_minutes")]
    break_minutes: i32,
    #[serde(default = "default_break_after_minutes")]
    break_after_minutes: i32,
    #[serde(default)]
    zone_policy: ZonePolicy,
    #[serde(default = "default_active")]
    active: bool,
}

fn default_break_minutes() -> i32 {
    30
}

fn default_break_after_minutes() -> i32 {
    360
}

fn default_active() -> bool {
    true
}

/// Parses and validates a sites file as an organisation file that has only a site section.
pub fn parse_sites(text: &str) -> Result<OrgConfig> {
    let file: SitesFile = toml::from_str(text).context("invalid sites file")?;
    if file.site.is_empty() {
        bail!("sites file defines no [[site]] entries");
    }
    let mut sites = Vec::with_capacity(file.site.len());
    for (idx, e) in file.site.into_iter().enumerate() {
        let Some(key) = slug_key(&e.name) else {
            bail!("site #{}: name must contain letters or digits", idx + 1);
        };
        sites.push(SiteEntry {
            key,
            name: e.name,
            group: None,
            address: e.address,
            lat: e.lat,
            lng: e.lng,
            radius_m: e.radius_m,
            zone_policy: e.zone_policy,
            cost_centre: None,
            break_minutes: e.break_minutes,
            break_after_minutes: e.break_after_minutes,
            difference_margin_minutes: None,
            active: e.active,
        });
    }
    let config = OrgConfig {
        site: Some(sites),
        ..OrgConfig::default()
    };
    orgconfig::validate(config).map_err(|problems| {
        let lines: Vec<String> = problems.iter().map(ToString::to_string).collect();
        anyhow::anyhow!("invalid sites file:\n{}", lines.join("\n"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
[[site]]
name = "Voorbeeldschool Noord"
address = "Voorbeeldstraat 1, 9999 Voorbeeldstad"
lat = 51.0
lng = 4.0
radius_m = 120

[[site]]
name = "Voorbeeldschool Zuid"
lat = 51.1
lng = 4.1
radius_m = 80.5
break_minutes = 45
break_after_minutes = 300
zone_policy = "block"
active = false
"#;

    fn sites(text: &str) -> Vec<SiteEntry> {
        parse_sites(text).unwrap().site.unwrap()
    }

    #[test]
    fn parses_valid_file_with_defaults_and_derived_keys() {
        let sites = sites(VALID);
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].key, "voorbeeldschool-noord");
        assert_eq!(sites[0].break_minutes, 30);
        assert_eq!(sites[0].break_after_minutes, 360);
        assert_eq!(sites[0].zone_policy, ZonePolicy::Flag);
        assert!(sites[0].active);
        assert_eq!(sites[1].zone_policy, ZonePolicy::Block);
        assert!(!sites[1].active);
        assert_eq!(sites[1].address, None);
    }

    #[test]
    fn rejects_invalid_input() {
        let cases = [
            ("", "no [[site]]"),
            ("[[site]]\nname = \" \"\nradius_m = 5", "name"),
            ("[[site]]\nname = \"A\"\nradius_m = 0", "radius_m"),
            (
                "[[site]]\nname = \"A\"\nradius_m = 5\nlat = 91\nlng = 4",
                "lat",
            ),
            (
                "[[site]]\nname = \"A\"\nradius_m = 5\nlat = 50\nlng = 181",
                "lng",
            ),
            ("[[site]]\nname = \"A\"\nradius_m = 5\nlat = 50", "together"),
            (
                "[[site]]\nname = \"A\"\nradius_m = 5\nbreak_minutes = -1",
                "break",
            ),
            (
                "[[site]]\nname = \"A\"\nradius_m = 5\nzone_policy = \"x\"",
                "zone_policy",
            ),
            ("[[site]]\nname = \"A\"\nradius_m = 5\nbogus = 1", "bogus"),
            (
                "[[site]]\nname = \"A\"\nradius_m = 5\n[[site]]\nname = \"A\"\nradius_m = 6",
                "more than once",
            ),
        ];
        for (text, needle) in cases {
            let err = format!("{:#}", parse_sites(text).unwrap_err());
            assert!(err.contains(needle), "{needle:?} not in {err:?}");
        }
    }

    #[test]
    fn example_file_is_valid() {
        let text = include_str!("../../../config/example/sites.toml");
        assert_eq!(sites(text).len(), 2);
    }
}
