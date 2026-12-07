//! Geographic primitives.

use serde::{Deserialize, Serialize};

/// Mean earth radius in metres (IUGG).
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// A WGS84 coordinate in decimal degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeoPoint {
    pub lat: f64,
    pub lng: f64,
}

impl GeoPoint {
    /// True when both values are finite and within lat ±90 / lng ±180.
    pub fn is_valid(&self) -> bool {
        self.lat.is_finite()
            && self.lng.is_finite()
            && self.lat.abs() <= 90.0
            && self.lng.abs() <= 180.0
    }
}

/// Great-circle distance between two points in metres.
pub fn haversine_m(a: GeoPoint, b: GeoPoint) -> f64 {
    let (lat1, lat2) = (a.lat.to_radians(), b.lat.to_radians());
    let dlat = lat2 - lat1;
    let dlng = (b.lng - a.lng).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlng / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

/// Eight-point compass direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Compass8 {
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    NW,
}

impl Compass8 {
    /// The direction whose 45 degree sector contains `bearing_deg` (clockwise from north).
    pub fn from_bearing(bearing_deg: f64) -> Self {
        const ALL: [Compass8; 8] = [
            Compass8::N,
            Compass8::NE,
            Compass8::E,
            Compass8::SE,
            Compass8::S,
            Compass8::SW,
            Compass8::W,
            Compass8::NW,
        ];
        let sector = ((bearing_deg.rem_euclid(360.0) + 22.5) / 45.0).floor() as usize % 8;
        ALL[sector]
    }

    /// The bearing of the middle of the sector, clockwise from north.
    pub fn degrees(self) -> f64 {
        match self {
            Self::N => 0.0,
            Self::NE => 45.0,
            Self::E => 90.0,
            Self::SE => 135.0,
            Self::S => 180.0,
            Self::SW => 225.0,
            Self::W => 270.0,
            Self::NW => 315.0,
        }
    }
}

/// Distance rounded for display: to 10 m below 1 km, to 100 m from there on.
pub fn round_distance_m(metres: f64) -> u32 {
    let step = if metres < 1_000.0 { 10.0 } else { 100.0 };
    ((metres / step).round() * step) as u32
}

/// Initial bearing from `from` to `to` in degrees clockwise from north, in `[0, 360)`.
fn initial_bearing_deg(from: GeoPoint, to: GeoPoint) -> f64 {
    let (lat1, lat2) = (from.lat.to_radians(), to.lat.to_radians());
    let dlng = (to.lng - from.lng).to_radians();
    let y = dlng.sin() * lat2.cos();
    let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlng.cos();
    y.atan2(x).to_degrees().rem_euclid(360.0)
}

/// Where `point` lies seen from `site`: the distance in metres (rounded by [`round_distance_m`])
/// and the compass direction, `None` when the rounded distance is zero.
pub fn bearing_and_distance(site: GeoPoint, point: GeoPoint) -> (u32, Option<Compass8>) {
    let metres = round_distance_m(haversine_m(site, point));
    let direction = (metres > 0).then(|| Compass8::from_bearing(initial_bearing_deg(site, point)));
    (metres, direction)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ghent_to_antwerp_is_about_51_7_km() {
        let ghent = GeoPoint {
            lat: 51.0531,
            lng: 3.7270,
        };
        let antwerp = GeoPoint {
            lat: 51.2172,
            lng: 4.4211,
        };
        let d = haversine_m(ghent, antwerp);
        assert!((d - 51_700.0).abs() < 517.0, "got {d}");
    }

    #[test]
    fn same_point_is_zero_and_symmetric() {
        let a = GeoPoint {
            lat: 51.0,
            lng: 3.7,
        };
        let b = GeoPoint {
            lat: 51.1,
            lng: 3.8,
        };
        assert_eq!(haversine_m(a, a), 0.0);
        assert!((haversine_m(a, b) - haversine_m(b, a)).abs() < 1e-6);
    }

    #[test]
    fn validity() {
        assert!(
            GeoPoint {
                lat: 90.0,
                lng: -180.0
            }
            .is_valid()
        );
        assert!(
            !GeoPoint {
                lat: 90.1,
                lng: 0.0
            }
            .is_valid()
        );
        assert!(
            !GeoPoint {
                lat: 0.0,
                lng: 180.1
            }
            .is_valid()
        );
        assert!(
            !GeoPoint {
                lat: f64::NAN,
                lng: 0.0
            }
            .is_valid()
        );
    }

    const SITE: GeoPoint = GeoPoint {
        lat: 51.0,
        lng: 3.7,
    };

    /// A point `north_m` north and `east_m` east of `SITE` (small distances only).
    fn offset(north_m: f64, east_m: f64) -> GeoPoint {
        GeoPoint {
            lat: SITE.lat + north_m / 111_195.0,
            lng: SITE.lng + east_m / (111_195.0 * SITE.lat.to_radians().cos()),
        }
    }

    #[test]
    fn cardinal_directions() {
        for (n, e, want) in [
            (340.0, 0.0, Compass8::N),
            (0.0, 340.0, Compass8::E),
            (-340.0, 0.0, Compass8::S),
            (0.0, -340.0, Compass8::W),
        ] {
            let (metres, dir) = bearing_and_distance(SITE, offset(n, e));
            assert_eq!(dir, Some(want));
            assert_eq!(metres, 340);
        }
    }

    #[test]
    fn diagonal_directions() {
        for (n, e, want) in [
            (200.0, 200.0, Compass8::NE),
            (-200.0, 200.0, Compass8::SE),
            (-200.0, -200.0, Compass8::SW),
            (200.0, -200.0, Compass8::NW),
        ] {
            assert_eq!(bearing_and_distance(SITE, offset(n, e)).1, Some(want));
        }
    }

    #[test]
    fn same_point_has_no_direction() {
        assert_eq!(bearing_and_distance(SITE, SITE), (0, None));
    }

    #[test]
    fn distance_rounding() {
        assert_eq!(round_distance_m(344.0), 340);
        assert_eq!(round_distance_m(345.0), 350);
        assert_eq!(round_distance_m(1_240.0), 1_200);
        assert_eq!(round_distance_m(1_260.0), 1_300);
    }

    #[test]
    fn sector_edges() {
        assert_eq!(Compass8::from_bearing(22.4), Compass8::N);
        assert_eq!(Compass8::from_bearing(22.6), Compass8::NE);
        assert_eq!(Compass8::from_bearing(359.0), Compass8::N);
        assert_eq!(Compass8::from_bearing(-10.0), Compass8::N);
    }
}
