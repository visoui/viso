//! Where the sun stands over a place at a time, and the shadows it casts:
//! the direction and length of a shadow on the ground per meter of what
//! casts it, and the direction toward it a tilted view lights its solids
//! from.

use crate::geo::LngLat;
use crate::style::Color;

/// Below this altitude, degrees, a shadow is cut to the length it has here.
const LOWEST: f64 = 4.0;

/// The sun in the sky, and the shade its shadows draw in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sun {
    /// Degrees clockwise from north.
    pub azimuth: f64,
    /// Degrees above the horizon; below it, it casts no shadows.
    pub altitude: f64,
    /// The shadows' color; its alpha is how dark they lie.
    pub shadow: Color,
}

impl Sun {
    /// The sun at `azimuth` degrees clockwise from north, `altitude` degrees
    /// above the horizon.
    pub fn new(azimuth: f64, altitude: f64) -> Self {
        Self {
            azimuth: azimuth.rem_euclid(360.0),
            altitude: altitude.clamp(-90.0, 90.0),
            shadow: Color::rgba(18, 22, 38, 0.3),
        }
    }

    /// The sun over `place` at `unix_seconds` (seconds since 1970-01-01
    /// UTC), to about a hundredth of a degree for the years about 1950 to
    /// 2050.
    pub fn at(unix_seconds: f64, place: LngLat) -> Self {
        let (azimuth, altitude) = position(unix_seconds, place);
        Self::new(azimuth, altitude)
    }

    /// Shadows of `color`, as dark as its alpha.
    pub fn shadow(mut self, color: Color) -> Self {
        self.shadow = color;
        self
    }

    /// Whether it is up: below the horizon nothing casts a shadow.
    pub fn is_up(&self) -> bool {
        self.altitude > 0.0
    }

    /// The shadow on flat ground of a point one meter up, in meters east
    /// and south; `None` with the sun down. Under a low sun it is cut to the
    /// length it has at a few degrees up.
    pub fn cast(&self) -> Option<[f64; 2]> {
        if !self.is_up() {
            return None;
        }
        let length = 1.0 / self.altitude.max(LOWEST).to_radians().tan();
        let az = self.azimuth.to_radians();
        // Away from the sun.
        Some([-az.sin() * length, az.cos() * length])
    }

    /// The unit direction toward it, x east, y up, z south.
    pub fn toward(&self) -> [f64; 3] {
        let (az, alt) = (self.azimuth.to_radians(), self.altitude.to_radians());
        [az.sin() * alt.cos(), alt.sin(), -az.cos() * alt.cos()]
    }
}

/// The sun's azimuth (degrees clockwise from north) and altitude (degrees)
/// over `place` at `unix_seconds`: the sun's ecliptic place from its mean
/// longitude and anomaly, turned into right ascension and declination, and
/// read off the local sidereal time.
fn position(unix_seconds: f64, place: LngLat) -> (f64, f64) {
    // Days from the J2000.0 epoch.
    let n = unix_seconds / 86_400.0 + 2_440_587.5 - 2_451_545.0;
    let mean = (280.460 + 0.985_647_4 * n).rem_euclid(360.0);
    let anomaly = (357.528 + 0.985_600_3 * n).rem_euclid(360.0).to_radians();
    let ecliptic = (mean + 1.915 * anomaly.sin() + 0.020 * (2.0 * anomaly).sin()).to_radians();
    let obliquity = (23.439 - 0.000_000_4 * n).to_radians();
    let ascension = (obliquity.cos() * ecliptic.sin()).atan2(ecliptic.cos());
    let declination = (obliquity.sin() * ecliptic.sin()).asin();
    let sidereal = (280.460_618_37 + 360.985_647_366_29 * n + place.lon).rem_euclid(360.0);
    let hour = sidereal.to_radians() - ascension;
    let lat = place.lat.to_radians();
    let altitude =
        (lat.sin() * declination.sin() + lat.cos() * declination.cos() * hour.cos()).asin();
    let azimuth = (-hour.sin() * declination.cos())
        .atan2(declination.sin() * lat.cos() - declination.cos() * lat.sin() * hour.cos());
    (
        azimuth.to_degrees().rem_euclid(360.0),
        altitude.to_degrees(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seconds since 1970 of a UTC date and time.
    fn utc(y: i64, mo: i64, d: i64, h: f64) -> f64 {
        // Days from the civil date, March-based years.
        let (y, mo) = if mo <= 2 { (y - 1, mo + 12) } else { (y, mo) };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (mo - 3) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        days as f64 * 86_400.0 + h * 3_600.0
    }

    /// The highest the sun climbs over `place` on a day, and its azimuth
    /// and the hour then, searched by minute.
    fn noon(day: f64, place: LngLat) -> (f64, f64, f64) {
        (0..24 * 60)
            .map(|m| {
                let t = day + f64::from(m) * 60.0;
                let s = Sun::at(t, place);
                (s.altitude, s.azimuth, f64::from(m) / 60.0)
            })
            .fold((f64::MIN, 0.0, 0.0), |a, b| if b.0 > a.0 { b } else { a })
    }

    #[test]
    fn the_midsummer_sun_culminates_due_south_at_its_height() {
        let berlin = LngLat::new(13.405, 52.52);
        let (alt, az, hour) = noon(utc(2024, 6, 21, 0.0), berlin);
        // 90° less the latitude, plus the tilt of the earth's axis.
        assert!((alt - (90.0 - 52.52 + 23.44)).abs() < 0.05, "{alt}");
        assert!((az - 180.0).abs() < 0.6, "{az}");
        // Local noon: 12h less the longitude's hours, less the equation of
        // time (the sun is about 1.7 minutes late then).
        assert!(
            (hour - (12.0 - 13.405 / 15.0 + 1.7 / 60.0)).abs() < 2.0 / 60.0,
            "{hour}"
        );
        // At midnight it is down, and casts nothing.
        let night = Sun::at(utc(2024, 6, 21, 23.0), berlin);
        assert!(!night.is_up() && night.cast().is_none());
    }

    #[test]
    fn the_sun_stands_north_in_the_south_and_over_the_equator_at_equinox() {
        let sydney = LngLat::new(151.21, -33.87);
        let (alt, az, _) = noon(utc(2024, 6, 21, 0.0) - 86_400.0 * 0.5, sydney);
        assert!((alt - (90.0 - 33.87 - 23.44)).abs() < 0.1, "{alt}");
        assert!(!(1.0..359.0).contains(&az), "{az}");
        // At the March equinox the noon sun over the equator is overhead.
        let (alt, _, _) = noon(utc(2024, 3, 20, 0.0), LngLat::new(-48.0, 0.0));
        assert!(alt > 89.5, "{alt}");
        // Rising in the east, setting in the west.
        let morning = Sun::at(utc(2024, 3, 20, 7.0), LngLat::new(0.0, 0.0));
        let evening = Sun::at(utc(2024, 3, 20, 17.0), LngLat::new(0.0, 0.0));
        assert!((morning.azimuth - 90.0).abs() < 2.0 && morning.altitude > 0.0);
        assert!((evening.azimuth - 270.0).abs() < 2.0 && evening.altitude > 0.0);
    }

    #[test]
    fn a_shadow_falls_away_from_the_sun_as_long_as_the_sun_is_low() {
        let s = Sun::new(180.0, 45.0).cast().unwrap();
        assert!(s[0].abs() < 1e-12 && (s[1] + 1.0).abs() < 1e-12, "{s:?}");
        let s = Sun::new(90.0, 30.0).cast().unwrap();
        assert!(
            (s[0] + 3f64.sqrt()).abs() < 1e-9 && s[1].abs() < 1e-9,
            "{s:?}"
        );
        // A low sun's shadows are cut short.
        let low = Sun::new(270.0, 0.5).cast().unwrap();
        assert!((low[0] - 1.0 / LOWEST.to_radians().tan()).abs() < 1e-9);
        let t = Sun::new(90.0, 30.0).toward();
        assert!(
            (t[0] - 0.75f64.sqrt()).abs() < 1e-9 && (t[1] - 0.5).abs() < 1e-9 && t[2].abs() < 1e-9
        );
    }
}
