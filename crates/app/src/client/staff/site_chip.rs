//! The site where a day started, with the red "Andere vestiging" chip when it is not one of the
//! person's own sites.

use dioxus::prelude::*;
use i18n_embed_fl::fl;

use super::icons::{Icon, IconKind};
use crate::client::i18n::LANGUAGE_LOADER;

/// The red "Andere vestiging" chip.
#[component]
pub fn OtherSiteChip() -> Element {
    rsx! {
        span { class: "st-chip st-chip-error",
            Icon { kind: IconKind::MapPin, size: 14 }
            {fl!(LANGUAGE_LOADER, "chip-other-site")}
        }
    }
}

/// `site_name` with the chip when `other_site`, and the person's default site under it then.
#[component]
pub fn SiteWithChip(
    site_name: Option<String>,
    other_site: bool,
    default_site_name: Option<String>,
) -> Element {
    let Some(site_name) = site_name else {
        return rsx! { "-" };
    };
    rsx! {
        span { class: "st-site",
            span { class: "st-site-name",
                "{site_name}"
                if other_site {
                    OtherSiteChip {}
                }
            }
            if other_site && let Some(default) = default_site_name {
                span { class: "st-sub", {fl!(LANGUAGE_LOADER, "site-default", site = default)} }
            }
        }
    }
}
