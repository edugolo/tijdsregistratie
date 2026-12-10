//! "Instellingen": organisation, schools, days off, contract types, steering groups, export profiles, integrations and
//! appearance for admins; HR sees appearance. Every staff member has "Mijn toestellen".

use dioxus::prelude::*;
use uuid::Uuid;

use super::contract_types::ContractTypesSection;
use super::days_off::DaysOffSection;
use super::devices::MyDevices;
use super::email::EmailSettingsCard;
use super::flow::{ErrorNotice, report_error};
use super::groups::GroupsSection;
use super::icons::{Icon, IconKind};
use super::integrations::IntegrationsSection;
use super::layout::{use_staff_context, use_staff_reload};
use super::load::{Skeleton, use_loaded};
use super::map::{site_form_to_dto, site_from_dto};
use super::profiles::ProfilesSection;
use super::signals::SignalsCard;
use super::sites::{SaveRequest, SiteRow, SitesPage};
use super::steering_groups::SteeringGroupsSection;
use super::timing::{date_label, time_label};
use super::unsaved::use_unsaved_guard;
use crate::api::hours::set_site_cost_centre;
use crate::api::setup::{LastLocationPurge, LocationPurgeStatus, location_purge_status};
use crate::api::staff::{
    NoticeAudience, list_site_groups, list_sites, save_site, set_site_active, set_site_group,
};
use crate::api::{REPOSITORY, VERSION};
use crate::client::components::{AppearancePicker, NotificationsAudience};
use crate::client::employee::{EmailAddress, Notifications};
use crate::client::i18n::LANGUAGE_LOADER;
use crate::client::setup::OrgSettingsPage;
use i18n_embed_fl::fl;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    Organisation,
    Sites,
    DaysOff,
    ContractTypes,
    SteeringGroups,
    Export,
    Integrations,
    Email,
    Appearance,
    Devices,
    About,
}

impl Section {
    const ALL: [Self; 11] = [
        Self::Organisation,
        Self::Sites,
        Self::DaysOff,
        Self::ContractTypes,
        Self::SteeringGroups,
        Self::Export,
        Self::Integrations,
        Self::Email,
        Self::Appearance,
        Self::Devices,
        Self::About,
    ];

    /// Admins get every section, HR "Weergave", "Mijn toestellen" and "Over", managers the last two.
    fn available(is_admin: bool, is_hr: bool) -> Vec<Self> {
        if is_admin {
            Self::ALL.to_vec()
        } else if is_hr {
            vec![Self::Appearance, Self::Devices, Self::About]
        } else {
            vec![Self::Devices, Self::About]
        }
    }

    fn label(self) -> String {
        match self {
            Self::Organisation => fl!(LANGUAGE_LOADER, "settings-org"),
            Self::Sites => fl!(LANGUAGE_LOADER, "settings-sites"),
            Self::DaysOff => fl!(LANGUAGE_LOADER, "days-off-title"),
            Self::ContractTypes => fl!(LANGUAGE_LOADER, "contract-type-title"),
            Self::SteeringGroups => fl!(LANGUAGE_LOADER, "steering-title"),
            Self::Export => fl!(LANGUAGE_LOADER, "settings-export"),
            Self::Integrations => fl!(LANGUAGE_LOADER, "settings-integrations"),
            Self::Email => fl!(LANGUAGE_LOADER, "settings-email"),
            Self::Appearance => fl!(LANGUAGE_LOADER, "settings-appearance"),
            Self::Devices => fl!(LANGUAGE_LOADER, "settings-devices"),
            Self::About => fl!(LANGUAGE_LOADER, "settings-about"),
        }
    }
}

/// `/beheer/instellingen`.
#[component]
pub fn StaffSettingsPage() -> Element {
    let ctx = use_staff_context();
    let available = Section::available(ctx.is_admin, ctx.is_hr);
    let mut section = use_signal(|| available[0]);
    let guard = use_unsaved_guard();
    // The server refuses the other sections; they are also never rendered for this role.
    let current = if available.contains(&section()) {
        section()
    } else {
        available[0]
    };
    rsx! {
        section { class: "st-page",
            h1 { {fl!(LANGUAGE_LOADER, "settings-title")} }
            div { class: "st-settings",
                nav { class: "st-settings-nav", aria_label: fl!(LANGUAGE_LOADER, "settings-nav-label"),
                    for item in available.iter().copied() {
                        button {
                            key: "{item.label()}",
                            r#type: "button",
                            class: if item == current { "st-filter st-filter-active" } else { "st-filter" },
                            aria_current: if item == current { "page" } else { "false" },
                            onclick: move |_| guard.run(move || section.set(item)),
                            {item.label()}
                        }
                    }
                }
                div { class: "st-settings-body",
                    match current {
                        Section::Organisation => rsx! {
                            OrgSettingsPage {}
                            SignalsCard {}
                            LocationPurgeLine {}
                        },
                        Section::Sites => rsx! { SitesSection {} },
                        Section::DaysOff => rsx! { DaysOffSection {} },
                        Section::ContractTypes => rsx! { ContractTypesSection {} },
                        Section::SteeringGroups => rsx! { SteeringGroupsSection {} },
                        Section::Export => rsx! { ProfilesSection {} },
                        Section::Integrations => rsx! { IntegrationsSection {} },
                        Section::Email => rsx! { EmailSettingsCard {} },
                        Section::Appearance => rsx! {
                            h2 { {fl!(LANGUAGE_LOADER, "settings-appearance")} }
                            div { class: "st-card", AppearancePicker {} }
                        },
                        Section::Devices => rsx! {
                            MyDevices { person_id: ctx.person_id, first_name: ctx.first_name.clone() }
                            match ctx.notices {
                                NoticeAudience::Manager => rsx! { Notifications { audience: NotificationsAudience::Manager } },
                                NoticeAudience::ManagerAndHr => rsx! { Notifications { audience: NotificationsAudience::ManagerAndHr } },
                                NoticeAudience::Hr => rsx! { Notifications { audience: NotificationsAudience::Hr } },
                                // Admins get no notices, but their address is where a test mail goes.
                                NoticeAudience::None => rsx! { EmailAddress { audience: NotificationsAudience::Manager } },
                            }
                        },
                        Section::About => rsx! { AboutSection {} },
                    }
                }
            }
        }
    }
}

/// "Over": the running version and where to read what changed and the source.
#[component]
fn AboutSection() -> Element {
    rsx! {
        h2 { {fl!(LANGUAGE_LOADER, "settings-about")} }
        div { class: "st-card st-about",
            dl { class: "st-about-facts",
                dt { {fl!(LANGUAGE_LOADER, "about-version")} }
                dd { {VERSION} }
            }
            div { class: "st-inline",
                a {
                    class: "st-btn st-btn-text st-icon-text",
                    href: changelog_url(REPOSITORY),
                    target: "_blank",
                    rel: "noopener noreferrer",
                    Icon { kind: IconKind::Document, size: 20 }
                    {fl!(LANGUAGE_LOADER, "about-changelog")}
                }
                a {
                    class: "st-btn st-btn-text st-icon-text",
                    href: REPOSITORY,
                    target: "_blank",
                    rel: "noopener noreferrer",
                    Icon { kind: IconKind::Code, size: 20 }
                    {fl!(LANGUAGE_LOADER, "about-source")}
                }
            }
        }
    }
}

/// The changelog in the repository.
fn changelog_url(repository: &str) -> String {
    format!(
        "{}/blob/main/CHANGELOG.md",
        repository.trim_end_matches('/')
    )
}

/// One line under the organisation form: when coordinates, clock notes and message texts were
/// last removed.
#[component]
fn LocationPurgeLine() -> Element {
    let status = use_loaded(location_purge_status);
    let Some(status) = status.get() else {
        return rsx! {};
    };
    rsx! { p { class: "st-sub", role: "status", {purge_line(&status)} } }
}

fn purge_line(status: &LocationPurgeStatus) -> String {
    match &status.last {
        Some(last) => purge_text(&date_label(last.at_ms), &time_label(last.at_ms), last),
        None => fl!(LANGUAGE_LOADER, "location-purge-never"),
    }
}

/// What the last run removed; `date` and `time` are preformatted in the organisation time zone.
fn purge_text(date: &str, time: &str, last: &LastLocationPurge) -> String {
    fl!(
        LANGUAGE_LOADER,
        "location-purge-last",
        date = date,
        time = time,
        count = last.locations,
        notes = last.notes,
        messages = last.messages
    )
}

#[component]
fn SitesSection() -> Element {
    let message = use_signal(|| None::<String>);
    let sites = use_loaded(list_sites);
    let groups = use_loaded(list_site_groups);
    let staff = use_staff_reload();
    let (Some(list), Some(group_list)) = (sites.get(), groups.get()) else {
        return if sites.failed() || groups.failed() {
            rsx! { p { class: "st-sub", role: "alert", {fl!(LANGUAGE_LOADER, "staff-err-generic")} } }
        } else {
            rsx! { Skeleton { rows: 4 } }
        };
    };
    let current = list.clone();
    let known = list.clone();
    let known_groups = group_list.clone();
    let site_names: Vec<(Uuid, String)> = list.iter().map(|s| (s.id, s.name.clone())).collect();
    let group_names: Vec<(Uuid, String)> =
        group_list.iter().map(|g| (g.id, g.name.clone())).collect();
    // The group of a site is kept by the group, so the rows get it from there.
    let rows: Vec<SiteRow> = list
        .into_iter()
        .map(|dto| {
            let group_id = group_list
                .iter()
                .find(|g| g.site_ids.contains(&dto.id))
                .map(|g| g.id);
            SiteRow {
                group_id,
                ..site_from_dto(dto)
            }
        })
        .collect();
    rsx! {
        ErrorNotice { message }
        SitesPage {
            sites: rows,
            groups: group_names,
            on_save: move |request: SaveRequest| {
                let mut message = message;
                message.set(None);
                let cost_centre = request.form.cost_centre.clone();
                let group_id = request.form.group_id;
                let form = site_form_to_dto(request.form);
                let before = known
                    .iter()
                    .find(|s| Some(s.id) == form.id)
                    .and_then(|s| s.cost_centre.clone());
                let group_before = form.id.and_then(|id| {
                    known_groups
                        .iter()
                        .find(|g| g.site_ids.contains(&id))
                        .map(|g| g.id)
                });
                spawn(async move {
                    let saved = match save_site(form).await {
                        Ok(saved) => {
                            let cost = if cost_centre != before {
                                set_site_cost_centre(saved.id, cost_centre).await
                            } else {
                                Ok(())
                            };
                            match cost {
                                Ok(()) if group_id != group_before => {
                                    set_site_group(saved.id, group_id).await
                                }
                                other => other,
                            }
                        }
                        Err(e) => Err(e),
                    };
                    match saved {
                        Ok(()) => {
                            groups.refresh(list_site_groups()).await;
                            sites.refresh(list_sites()).await;
                            staff.request();
                            request.done.call(true);
                        }
                        Err(e) => {
                            report_error(&e, message);
                            request.done.call(false);
                        }
                    }
                });
            },
            on_toggle_active: move |id| {
                let Some(site) = current.iter().find(|s| s.id == id) else {
                    return;
                };
                let active = !site.active;
                spawn(async move {
                    match set_site_active(id, active).await {
                        Ok(()) => {
                            sites.reload();
                            groups.reload();
                            staff.request();
                        }
                        Err(e) => report_error(&e, message),
                    }
                });
            },
        }
        GroupsSection {
            groups: group_list,
            site_names,
            on_changed: move |_| {
                groups.reload();
                staff.request();
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_per_role() {
        assert_eq!(Section::available(true, false), Section::ALL.to_vec());
        assert_eq!(
            Section::available(false, true),
            vec![Section::Appearance, Section::Devices, Section::About]
        );
        assert_eq!(
            Section::available(false, false),
            vec![Section::Devices, Section::About]
        );
    }

    #[test]
    fn the_changelog_link_points_into_the_repository() {
        assert_eq!(
            changelog_url("https://example.org/org/repo"),
            "https://example.org/org/repo/blob/main/CHANGELOG.md"
        );
        assert_eq!(
            changelog_url("https://example.org/org/repo/"),
            "https://example.org/org/repo/blob/main/CHANGELOG.md"
        );
    }

    fn line(locations: i64, notes: i64, messages: i64) -> String {
        purge_text(
            "di 2 dec",
            "04:00",
            &LastLocationPurge {
                at_ms: 0,
                locations,
                notes,
                messages,
            },
        )
    }

    #[test]
    fn the_purge_line_also_counts_the_removed_message_texts() {
        assert_eq!(
            line(12, 1, 3),
            "Laatst opgeruimd op di 2 dec om 04:00: 12 locaties, 1 toelichting en 3 berichten."
        );
        assert!(line(1, 2, 1).ends_with(": 1 locatie, 2 toelichtingen en 1 bericht."));
    }
}
