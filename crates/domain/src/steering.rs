//! Steering groups ("sturingsgroepen"): which group the hours of a day belong to for the payroll
//! processing. A person has links that are valid from a date; this module decides which link
//! applies to a day. Pure decision: callers pass the links and the date in.

use chrono::NaiveDate;
use uuid::Uuid;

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
}
