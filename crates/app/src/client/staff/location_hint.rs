//! Where a flagged registration happened, as text and a small inline SVG: the site zone as a
//! circle, the registration as a dot in the right direction at a scaled distance. Drawn without
//! external resources, from distance and direction only (the server never sends coordinates).

use dioxus::prelude::*;
use domain::Compass8;
use i18n_embed_fl::fl;

use crate::api::hours::LocationHintDto;
use crate::client::i18n::LANGUAGE_LOADER;

const VIEW: f64 = 160.0;
const CENTRE: f64 = VIEW / 2.0;
/// Radius in the drawing that the zone circle or the farthest shown point may use.
const DRAW_RADIUS: f64 = 60.0;
/// Farthest a dot is drawn from the centre; farther points are clamped here and get an arrow.
const EDGE: f64 = 68.0;
/// A point farther than this many zone radii is shown at the edge with an arrow.
const MAX_RADII: f64 = 3.0;

/// The drawing of one hint, in viewBox units.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawing {
    zone_r: f64,
    halo_r: f64,
    x: f64,
    y: f64,
    /// The point lies beyond the drawn area: it sits on the edge and gets an arrow.
    clamped: bool,
    /// Bearing in degrees clockwise from north, for the arrow.
    bearing: f64,
}

fn draw(hint: &LocationHintDto) -> Drawing {
    let radius = f64::from(hint.radius_m.max(1));
    let metres = f64::from(hint.metres);
    let extent = radius.max(metres.min(radius * MAX_RADII));
    let scale = DRAW_RADIUS / extent;
    let distance = metres * scale;
    let clamped = distance > EDGE;
    let distance = distance.min(EDGE);
    let bearing = hint.direction.map_or(0.0, Compass8::degrees);
    let (sin, cos) = bearing.to_radians().sin_cos();
    Drawing {
        zone_r: radius * scale,
        halo_r: (f64::from(hint.accuracy_m) * scale).min(EDGE),
        x: CENTRE + distance * sin,
        y: CENTRE - distance * cos,
        clamped,
        bearing,
    }
}

/// "340 m" below a kilometre, "1,2 km" above.
fn format_distance(metres: u32) -> String {
    if metres < 1_000 {
        format!("{metres} m")
    } else {
        format!("{},{} km", metres / 1_000, metres % 1_000 / 100)
    }
}

fn direction_label(direction: Compass8) -> String {
    match direction {
        Compass8::N => fl!(LANGUAGE_LOADER, "location-dir-n"),
        Compass8::NE => fl!(LANGUAGE_LOADER, "location-dir-ne"),
        Compass8::E => fl!(LANGUAGE_LOADER, "location-dir-e"),
        Compass8::SE => fl!(LANGUAGE_LOADER, "location-dir-se"),
        Compass8::S => fl!(LANGUAGE_LOADER, "location-dir-s"),
        Compass8::SW => fl!(LANGUAGE_LOADER, "location-dir-sw"),
        Compass8::W => fl!(LANGUAGE_LOADER, "location-dir-w"),
        Compass8::NW => fl!(LANGUAGE_LOADER, "location-dir-nw"),
    }
}

/// "340 m ten noorden van Basisschool Voorbeeld (straal 150 m, nauwkeurigheid 25 m)".
fn hint_text(hint: &LocationHintDto) -> String {
    let radius = format_distance(hint.radius_m);
    let accuracy = format_distance(hint.accuracy_m);
    match hint.direction {
        Some(direction) => fl!(
            LANGUAGE_LOADER,
            "location-text",
            distance = format_distance(hint.metres),
            direction = direction_label(direction),
            site = hint.site_name.as_str(),
            radius = radius,
            accuracy = accuracy
        ),
        None => fl!(
            LANGUAGE_LOADER,
            "location-text-centre",
            site = hint.site_name.as_str(),
            radius = radius,
            accuracy = accuracy
        ),
    }
}

/// The location of a flagged registration; nothing when there is none and it was not purged.
#[component]
pub fn LocationHint(location: Option<LocationHintDto>, purged: bool, days: u32) -> Element {
    let Some(hint) = location else {
        return rsx! {
            if purged {
                p { class: "st-sub st-loc-purged", {fl!(LANGUAGE_LOADER, "location-purged", days = days)} }
            }
        };
    };
    let text = hint_text(&hint);
    let d = draw(&hint);
    let arrow = format!("rotate({} {} {})", d.bearing, d.x, d.y);
    let arrow_points = format!(
        "{},{} {},{} {},{}",
        d.x,
        d.y - 9.0,
        d.x - 4.0,
        d.y - 3.0,
        d.x + 4.0,
        d.y - 3.0
    );
    rsx! {
        div { class: "st-loc",
            svg {
                class: "st-loc-svg",
                view_box: "0 0 160 160",
                role: "img",
                "aria-label": "{text}",
                circle { class: "st-loc-edge", cx: "{CENTRE}", cy: "{CENTRE}", r: "{EDGE}",
                    style: "fill: none; stroke: var(--st-outline-variant); stroke-width: 1; stroke-dasharray: 3 3;" }
                circle { class: "st-loc-zone", cx: "{CENTRE}", cy: "{CENTRE}", r: "{d.zone_r}",
                    style: "fill: var(--st-secondary-container); stroke: var(--st-primary); stroke-width: 1.5;" }
                circle { cx: "{CENTRE}", cy: "{CENTRE}", r: "2", style: "fill: var(--st-primary);" }
                if d.halo_r > 2.0 {
                    circle { class: "st-loc-halo", cx: "{d.x}", cy: "{d.y}", r: "{d.halo_r}",
                        style: "fill: var(--st-error); fill-opacity: 0.18; stroke: var(--st-error); stroke-width: 1;" }
                }
                circle { class: "st-loc-dot", cx: "{d.x}", cy: "{d.y}", r: "4", style: "fill: var(--st-error);" }
                if d.clamped {
                    g { transform: "{arrow}",
                        polygon { class: "st-loc-arrow", points: "{arrow_points}", style: "fill: var(--st-error);" }
                    }
                }
                polygon { class: "st-loc-north", points: "10,2 6,10 14,10", style: "fill: var(--st-on-variant);" }
                text { class: "st-loc-north-label", x: "10", y: "21", style: "fill: var(--st-on-variant); font-size: 11px; text-anchor: middle;", "N" }
            }
            p { class: "st-sub", "{text}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint(metres: u32, direction: Option<Compass8>) -> LocationHintDto {
        LocationHintDto {
            site_name: "Basisschool Voorbeeld".into(),
            metres,
            direction,
            accuracy_m: 25,
            radius_m: 150,
        }
    }

    #[test]
    fn distances_read_in_metres_and_kilometres() {
        assert_eq!(format_distance(340), "340 m");
        assert_eq!(format_distance(1_200), "1,2 km");
        assert_eq!(format_distance(12_000), "12,0 km");
    }

    #[test]
    fn a_point_north_is_drawn_above_the_centre() {
        let d = draw(&hint(300, Some(Compass8::N)));
        assert!((d.x - CENTRE).abs() < 1e-9);
        assert!(d.y < CENTRE);
        assert!(!d.clamped);
    }

    #[test]
    fn a_point_east_is_drawn_right_of_the_centre() {
        let d = draw(&hint(300, Some(Compass8::E)));
        assert!(d.x > CENTRE);
        assert!((d.y - CENTRE).abs() < 1e-9);
    }

    #[test]
    fn a_far_point_is_clamped_to_the_edge() {
        let d = draw(&hint(5_000, Some(Compass8::S)));
        assert!(d.clamped);
        assert!((d.y - (CENTRE + EDGE)).abs() < 1e-9);
    }

    #[test]
    fn the_zone_circle_stays_inside_the_drawing() {
        assert!(draw(&hint(100, None)).zone_r <= DRAW_RADIUS);
        assert!(draw(&hint(9_000, Some(Compass8::W))).zone_r <= DRAW_RADIUS);
    }
}
