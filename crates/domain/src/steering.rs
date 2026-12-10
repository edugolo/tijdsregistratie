//! Steering groups ("sturingsgroepen"): which group the hours of a day belong to for the payroll
//! processing. A person has links that are valid from a date; this module decides which link
//! applies to a day. Pure decision: callers pass the links and the date in.

use chrono::{Days, NaiveDate};
use uuid::Uuid;

/// Longest code, in characters (database CHECK).
pub const CODE_MAX_CHARS: usize = 20;
/// Longest name, in characters (database CHECK).
pub const NAME_MAX_CHARS: usize = 100;
/// How far a link may start ahead of today or reach back, in days.
pub const MAX_DAYS_AWAY: u64 = 366;

/// A steering group code: trimmed, 1 to 20 ASCII letters, digits or `-`, the first a letter or
/// digit. The code ends up in exports and in the API, so nothing else is allowed (the database
/// enforces the same).
pub fn steering_code(code: &str) -> Option<String> {
    let code = code.trim();
    let mut chars = code.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-');
    (plain && code.chars().count() <= CODE_MAX_CHARS).then(|| code.to_string())
}

/// Whether `date` lies at most [`MAX_DAYS_AWAY`] days from `today`, either way.
pub fn within_reach(today: NaiveDate, date: NaiveDate) -> bool {
    let reach = Days::new(MAX_DAYS_AWAY);
    today
        .checked_sub_days(reach)
        .is_some_and(|first| date >= first)
        && today
            .checked_add_days(reach)
            .is_some_and(|last| date <= last)
}

/// One link of a person, valid from `valid_from` until the next link of the same site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteeringLink {
    /// `None` is the person's default.
    pub site_id: Option<Uuid>,
    /// On a site link `None` means "as the default"; on a default link it means "none".
    pub group_id: Option<Uuid>,
    pub valid_from: NaiveDate,
}

/// The latest link of `site` (`None`: the default) that is valid on `date`, as it is stored: a
/// site link without group is still the link in force.
pub fn link_in_force(
    links: &[SteeringLink],
    date: NaiveDate,
    site: Option<Uuid>,
) -> Option<&SteeringLink> {
    links
        .iter()
        .filter(|l| l.site_id == site && l.valid_from <= date)
        .max_by_key(|l| l.valid_from)
}

/// The group of a person on `date` for work at `site`: the latest link of that site that is valid
/// on the date, and when that link says "as the default" (or there is none), the latest default
/// link that is valid on the date. `None` is no group.
pub fn steering_group_on(
    links: &[SteeringLink],
    date: NaiveDate,
    site: Option<Uuid>,
) -> Option<Uuid> {
    if site.is_some()
        && let Some(link) = link_in_force(links, date, site)
        && link.group_id.is_some()
    {
        return link.group_id;
    }
    link_in_force(links, date, None).and_then(|l| l.group_id)
}

/// The group a day belongs to. With a registration, the group at the site of the day (the site
/// of its first effective event). A day without registrations goes to the person's default; when
/// there is none, to the group that all of `person_sites` agree on; otherwise to none.
pub fn day_steering_group(
    links: &[SteeringLink],
    date: NaiveDate,
    day_site: Option<Uuid>,
    person_sites: &[Uuid],
) -> Option<Uuid> {
    if day_site.is_some() {
        return steering_group_on(links, date, day_site);
    }
    if let Some(default) = steering_group_on(links, date, None) {
        return Some(default);
    }
    let mut groups = person_sites
        .iter()
        .map(|site| steering_group_on(links, date, Some(*site)));
    let first = groups.next()??;
    groups.all(|g| g == Some(first)).then_some(first)
}

/// Whether any link is in force for the day: a row of the day's site and the default, or for a
/// day without a site, the default and a row of any of `person_sites`. A link that says "none" is
/// in force; only a person nobody ever said anything about has no link. Such a day is "missing a
/// steering group", unlike a day that was put in no group on purpose.
pub fn has_link_in_force(
    links: &[SteeringLink],
    date: NaiveDate,
    day_site: Option<Uuid>,
    person_sites: &[Uuid],
) -> bool {
    if link_in_force(links, date, None).is_some() {
        return true;
    }
    match day_site {
        Some(site) => link_in_force(links, date, Some(site)).is_some(),
        None => person_sites
            .iter()
            .any(|site| link_in_force(links, date, Some(*site)).is_some()),
    }
}

/// Whether the person's group is one of `groups` on any day of `from..=to`, for the default or
/// for work at any of `sites` (the person's employee sites). The group only changes on the start
/// date of a link, so those days (and `from`) are the only ones to look at.
pub fn in_groups_during(
    links: &[SteeringLink],
    groups: &[Uuid],
    sites: &[Uuid],
    from: NaiveDate,
    to: NaiveDate,
) -> bool {
    let changes = links
        .iter()
        .map(|l| l.valid_from)
        .filter(|date| *date > from && *date <= to);
    std::iter::once(from).chain(changes).any(|date| {
        std::iter::once(None)
            .chain(sites.iter().copied().map(Some))
            .any(|site| {
                steering_group_on(links, date, site).is_some_and(|group| groups.contains(&group))
            })
    })
}

/// Whether the person is wholly in `groups` on `date`: the default group and the group at every one
/// of `sites` (the person's employee sites, falling back to the default) are among them. A person
/// with a link of another group at one site is not wholly in the groups.
pub fn wholly_in_groups_on(
    links: &[SteeringLink],
    groups: &[Uuid],
    sites: &[Uuid],
    date: NaiveDate,
) -> bool {
    let in_groups =
        |site| steering_group_on(links, date, site).is_some_and(|g| groups.contains(&g));
    in_groups(None) && sites.iter().all(|site| in_groups(Some(*site)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, day).unwrap()
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn link(site: Option<u128>, group: Option<u128>, day: u32) -> SteeringLink {
        SteeringLink {
            site_id: site.map(id),
            group_id: group.map(id),
            valid_from: d(day),
        }
    }

    #[test]
    fn a_code_is_short_and_plain_and_starts_with_a_letter_or_digit() {
        assert_eq!(steering_code(" 1234 "), Some("1234".into()));
        assert_eq!(steering_code("ab-12"), Some("ab-12".into()));
        assert_eq!(steering_code("7"), Some("7".into()));
        assert!(steering_code(&"1".repeat(20)).is_some());
        for bad in [
            "",
            "  ",
            "-1",
            "12 a",
            "12_a",
            "bevé",
            "a.b",
            "a\nb",
            &"1".repeat(21),
        ] {
            assert_eq!(steering_code(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_date_is_within_reach_up_to_a_year_either_way() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        let at = |days: i64| {
            today
                .checked_add_signed(chrono::Duration::days(days))
                .unwrap()
        };
        assert!(within_reach(today, today));
        assert!(within_reach(today, at(366)) && within_reach(today, at(-366)));
        assert!(!within_reach(today, at(367)) && !within_reach(today, at(-367)));
    }

    #[test]
    fn no_links_is_no_group() {
        assert_eq!(steering_group_on(&[], d(10), Some(id(1))), None);
        assert_eq!(steering_group_on(&[], d(10), None), None);
        assert_eq!(day_steering_group(&[], d(10), None, &[id(1)]), None);
    }

    #[test]
    fn links_in_the_future_are_ignored() {
        let links = [link(None, Some(100), 12)];
        assert_eq!(steering_group_on(&links, d(11), None), None);
        assert_eq!(steering_group_on(&links, d(12), None), Some(id(100)));
        assert_eq!(steering_group_on(&links, d(20), Some(id(1))), Some(id(100)));
    }

    #[test]
    fn the_latest_link_that_is_valid_wins_whatever_the_order() {
        let links = [
            link(None, Some(102), 20),
            link(None, Some(100), 1),
            link(None, Some(101), 10),
        ];
        assert_eq!(steering_group_on(&links, d(5), None), Some(id(100)));
        assert_eq!(steering_group_on(&links, d(10), None), Some(id(101)));
        assert_eq!(steering_group_on(&links, d(25), None), Some(id(102)));
    }

    #[test]
    fn the_link_in_force_is_the_stored_one() {
        let links = [link(Some(1), Some(200), 1), link(Some(1), None, 10)];
        assert_eq!(link_in_force(&links, d(5), Some(id(1))), Some(&links[0]));
        assert_eq!(link_in_force(&links, d(10), Some(id(1))), Some(&links[1]));
        assert_eq!(link_in_force(&links, d(10), Some(id(2))), None);
        assert_eq!(link_in_force(&links, d(10), None), None);
        assert_eq!(link_in_force(&links, d(1), Some(id(1))), Some(&links[0]));
    }

    #[test]
    fn a_site_link_beats_the_default() {
        let links = [link(None, Some(100), 1), link(Some(1), Some(200), 1)];
        assert_eq!(steering_group_on(&links, d(5), Some(id(1))), Some(id(200)));
        assert_eq!(steering_group_on(&links, d(5), Some(id(2))), Some(id(100)));
        assert_eq!(steering_group_on(&links, d(5), None), Some(id(100)));
    }

    #[test]
    fn a_site_link_without_group_means_as_the_default() {
        let links = [
            link(None, Some(100), 1),
            link(Some(1), Some(200), 1),
            link(Some(1), None, 10),
        ];
        assert_eq!(steering_group_on(&links, d(5), Some(id(1))), Some(id(200)));
        assert_eq!(steering_group_on(&links, d(10), Some(id(1))), Some(id(100)));
    }

    #[test]
    fn a_default_without_group_means_none() {
        let links = [link(None, Some(100), 1), link(None, None, 10)];
        assert_eq!(steering_group_on(&links, d(9), None), Some(id(100)));
        assert_eq!(steering_group_on(&links, d(10), None), None);
        assert_eq!(steering_group_on(&links, d(10), Some(id(1))), None);
    }

    #[test]
    fn a_registered_day_follows_its_site() {
        let links = [link(None, Some(100), 1), link(Some(2), Some(200), 1)];
        let sites = [id(1), id(2)];
        assert_eq!(
            day_steering_group(&links, d(5), Some(id(2)), &sites),
            Some(id(200))
        );
        assert_eq!(
            day_steering_group(&links, d(5), Some(id(1)), &sites),
            Some(id(100))
        );
    }

    #[test]
    fn a_day_without_registrations_goes_to_the_default() {
        let links = [link(None, Some(100), 1), link(Some(2), Some(200), 1)];
        assert_eq!(
            day_steering_group(&links, d(5), None, &[id(1), id(2)]),
            Some(id(100))
        );
    }

    #[test]
    fn without_default_the_sites_must_agree() {
        let sites = [id(1), id(2)];
        let agree = [link(Some(1), Some(200), 1), link(Some(2), Some(200), 1)];
        assert_eq!(
            day_steering_group(&agree, d(5), None, &sites),
            Some(id(200))
        );
        let differ = [link(Some(1), Some(200), 1), link(Some(2), Some(201), 1)];
        assert_eq!(day_steering_group(&differ, d(5), None, &sites), None);
        // One site without a group: they do not agree.
        let partial = [link(Some(1), Some(200), 1)];
        assert_eq!(day_steering_group(&partial, d(5), None, &sites), None);
        // Before the links are valid, and without sites at all.
        assert_eq!(
            day_steering_group(&agree, d(1), None, &sites),
            Some(id(200))
        );
        let later = [link(Some(1), Some(200), 3), link(Some(2), Some(200), 3)];
        assert_eq!(day_steering_group(&later, d(2), None, &sites), None);
        assert_eq!(day_steering_group(&agree, d(5), None, &[]), None);
    }

    #[test]
    fn a_day_has_a_link_in_force_unless_nobody_said_anything() {
        let sites = [id(1), id(2)];
        // No links at all, or links that only start later.
        assert!(!has_link_in_force(&[], d(10), Some(id(1)), &sites));
        assert!(!has_link_in_force(
            &[link(None, Some(100), 12)],
            d(10),
            None,
            &sites
        ));
        // The default is in force for every day, also when it says "none".
        let none = [link(None, None, 1)];
        assert!(has_link_in_force(&none, d(10), Some(id(1)), &sites));
        assert!(has_link_in_force(&none, d(10), None, &sites));
        // A row of another site does not cover a day at this site.
        let other = [link(Some(2), Some(100), 1)];
        assert!(!has_link_in_force(&other, d(10), Some(id(1)), &sites));
        assert!(has_link_in_force(&other, d(10), Some(id(2)), &sites));
        // A day without a site counts the rows of the person's sites.
        assert!(has_link_in_force(&other, d(10), None, &sites));
        assert!(!has_link_in_force(&other, d(10), None, &[id(1)]));
    }

    #[test]
    fn a_group_counts_when_it_is_in_force_on_any_day_of_the_period() {
        let groups = [id(100)];
        let links = [link(None, Some(100), 5), link(None, Some(101), 10)];
        assert!(in_groups_during(&links, &groups, &[], d(5), d(5)));
        assert!(in_groups_during(&links, &groups, &[], d(1), d(9)));
        // The period starts before the first link or after the group was left.
        assert!(!in_groups_during(&links, &groups, &[], d(1), d(4)));
        assert!(!in_groups_during(&links, &groups, &[], d(10), d(20)));
        // A period that straddles the change counts through its earlier days.
        assert!(in_groups_during(&links, &groups, &[], d(9), d(12)));
    }

    #[test]
    fn a_site_link_counts_for_the_sites_of_the_person_only() {
        let groups = [id(100)];
        let links = [link(Some(1), Some(100), 5)];
        assert!(in_groups_during(&links, &groups, &[id(1)], d(5), d(6)));
        assert!(!in_groups_during(&links, &groups, &[id(2)], d(5), d(6)));
        assert!(!in_groups_during(&links, &groups, &[], d(5), d(6)));
        assert!(!in_groups_during(&[], &groups, &[id(1)], d(5), d(6)));
    }

    #[test]
    fn wholly_in_groups_needs_the_default_and_every_site() {
        let groups = [id(100)];
        let links = [link(None, Some(100), 5), link(Some(2), Some(101), 5)];
        assert!(wholly_in_groups_on(&links, &groups, &[id(1)], d(5)));
        assert!(!wholly_in_groups_on(&links, &groups, &[id(1), id(2)], d(5)));
        assert!(!wholly_in_groups_on(&links, &groups, &[id(1)], d(4)));
        // Only a site link: the default is not in the groups.
        let site_only = [link(Some(1), Some(100), 5)];
        assert!(!wholly_in_groups_on(&site_only, &groups, &[id(1)], d(5)));
        assert!(wholly_in_groups_on(&links, &groups, &[], d(5)));
    }
}
