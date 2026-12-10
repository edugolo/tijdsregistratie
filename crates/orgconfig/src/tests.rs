use super::*;

const EXAMPLE: &str = include_str!("../../../config/example/organisation.toml");

fn paths(text: &str) -> Vec<String> {
    parse(text)
        .unwrap_err()
        .into_iter()
        .map(|p| p.path)
        .collect()
}

#[test]
fn example_file_is_valid() {
    let config = parse(EXAMPLE).unwrap();
    assert_eq!(config.site_group.as_ref().unwrap().len(), 1);
    assert_eq!(config.site.as_ref().unwrap().len(), 2);
    assert_eq!(config.steering_group.as_ref().unwrap().len(), 1);
    assert_eq!(config.contract_type.as_ref().unwrap().len(), 1);
    assert_eq!(config.time_kind.as_ref().unwrap().len(), 3);
    assert_eq!(config.activity.as_ref().unwrap().len(), 1);
    assert_eq!(config.sections(), Section::ALL);
}

#[test]
fn defaults_apply() {
    let config = parse("[[site]]\nkey = \"a\"\nname = \"A\"\nradius_m = 50").unwrap();
    let site = &config.site.unwrap()[0];
    assert_eq!(site.break_minutes, 30);
    assert_eq!(site.break_after_minutes, 360);
    assert_eq!(site.zone_policy, ZonePolicy::Flag);
    assert!(site.active);
    assert_eq!(site.group, None);
}

#[test]
fn absent_sections_stay_absent() {
    let config = parse("[[activity]]\nkey = \"a\"\nlabel = \"A\"\ncolour = \"#000000\"").unwrap();
    assert_eq!(config.sections(), [Section::Activity]);
    assert!(config.site.is_none());
}

#[test]
fn every_problem_is_reported_together() {
    let text = r##"
format_version = 2

[[site_group]]
key = "Bad Key"
name = " "

[[site]]
key = "a"
name = "A"
radius_m = 0
lat = 91
lng = 4
group = "nowhere"

[[site]]
key = "a"
name = "B"
radius_m = 5
lat = 50

[[steering_group]]
code = "no spaces"
name = "G"

[[contract_type]]
code = "T"
label = "One"

[[contract_type]]
code = "t"
label = "Two"

[[time_kind]]
key = "x"
label = "X"
category = "overtime_accrue"
colour = "red"

[[time_kind]]
key = "y"
label = "Y"
category = "overtime_accrue"
colour = "#000000"
export_code = "no good"

[[activity]]
key = "k"
label = "K"
colour = "#00000"
"##;
    let found = paths(text);
    for expected in [
        "format_version",
        "site_group[1].key",
        "site_group[1].name",
        "site[1].radius_m",
        "site[1].lat",
        "site[1].group",
        "site[2].key",
        "site[2].lat",
        "steering_group[1].code",
        "contract_type[2].code",
        "time_kind[1].colour",
        "time_kind[2].export_code",
        "time_kind[2].category",
        "activity[1].colour",
    ] {
        assert!(found.iter().any(|p| p == expected), "{expected}: {found:?}");
    }
}

#[test]
fn a_syntax_error_or_unknown_field_is_one_problem() {
    for text in [
        "[[site",
        "bogus = 1",
        "[[site]]\nkey = \"a\"\nname = \"A\"\nradius_m = 5\nbogus = 1",
        "[[time_kind]]\nkey = \"a\"\nlabel = \"A\"\ncolour = \"#000000\"\ncategory = \"nope\"",
    ] {
        assert_eq!(parse(text).unwrap_err().len(), 1, "{text}");
    }
}

#[test]
fn values_are_normalised() {
    let text = "[[time_kind]]\nkey = \" sick \"\nlabel = \" Ziekte \"\ncategory = \"planned_extra\"\n\
                colour = \"#B91C1C\"\nexport_code = \"  \"\npay = \"unpaid\"\nentered_by = \"employee\"";
    let kind = &parse(text).unwrap().time_kind.unwrap()[0];
    assert_eq!(kind.key, "sick");
    assert_eq!(kind.label, "Ziekte");
    assert_eq!(kind.colour, "#b91c1c");
    assert_eq!(kind.export_code, None);
    // Pay and who enters only mean something for absences and overtime taken.
    assert_eq!(kind.pay, domain::Pay::Paid);
    assert_eq!(kind.entered_by, domain::EnteredBy::Manager);
}

#[test]
fn round_trip_is_stable() {
    let config = parse(EXAMPLE).unwrap();
    let text = to_toml(&config).unwrap();
    assert_eq!(parse(&text).unwrap(), sorted(&config));
    assert_eq!(to_toml(&parse(&text).unwrap()).unwrap(), text);
}

#[test]
fn output_has_fixed_section_order_and_sorted_entries() {
    let config = parse(
        "[[activity]]\nkey = \"b\"\nlabel = \"B\"\ncolour = \"#000000\"\n\
         [[activity]]\nkey = \"a\"\nlabel = \"A\"\ncolour = \"#000000\"\n\
         [[steering_group]]\ncode = \"b2\"\nname = \"Two\"\n\
         [[steering_group]]\ncode = \"A1\"\nname = \"One\"\n\
         [[site_group]]\nkey = \"g\"\nname = \"G\"",
    )
    .unwrap();
    let text = to_toml(&config).unwrap();
    assert!(text.starts_with("format_version = 1\n"));
    let at = |needle: &str| text.find(needle).unwrap();
    assert!(at("[[site_group]]") < at("[[steering_group]]"));
    assert!(at("[[steering_group]]") < at("[[activity]]"));
    assert!(at("code = \"A1\"") < at("code = \"b2\""));
    assert!(at("key = \"a\"") < at("key = \"b\""));
    assert!(!text.contains("[[site]]"));
}

#[test]
fn slug_keys() {
    assert_eq!(
        slug_key("Voorbeeldschool Noord").as_deref(),
        Some("voorbeeldschool-noord")
    );
    assert_eq!(slug_key("  --A & B--  ").as_deref(), Some("a-b"));
    assert_eq!(slug_key("***"), None);
    let long = slug_key(&"abc ".repeat(30)).unwrap();
    assert!(long.len() <= 40 && !long.ends_with('-'));
}
