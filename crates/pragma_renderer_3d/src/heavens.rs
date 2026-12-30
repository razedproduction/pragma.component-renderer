//! Where the Sun, the Moon and the stars are, by place and time (DECISIONS.md #192). A program asks for it and
//! gives the answer to the scene; the renderer itself knows no time but that of its input.
//!
//! The formulas are those of Meeus, "Astronomical Algorithms" (2nd edition), chapters 12, 21, 25, 40 and 47,
//! the last one with its largest terms only. Between 1900 and 2100 the Sun and the stars are right to about
//! a hundredth of a degree, the Moon to two hundredths. The air bends no light here, as it does not in the
//! sky of the scene: near the horizon that is half a degree.

use pragma_renderer_core::pragma_math::{DMat3, DQuat, DVec3, Quat, Vec3, scalar};

use crate::atmosphere::Atmosphere;
use crate::night::Moon;
use crate::scene::DirectionalLight;

/// Days from the epoch to the first of January 1970, times -1.
const TO_1970: i64 = 10_957;
/// By how many days the time of the planets is ahead of that of the clocks: 69 seconds in this century.
const AHEAD: f64 = 69.0 / 86_400.0;
/// The mean radius of the Earth, and that of the Moon, in kilometres.
const EARTH: f64 = 6_371.0;
const MOON: f64 = 1_737.4;

/// A moment, for [`Heavens::at`]: universal time, without a time zone.
///
/// ```
/// use pragma_renderer_3d::SkyTime;
///
/// // Half past nine in the evening of the 21st of June 2026.
/// let evening = SkyTime::utc(2026, 6, 21, 21.5);
/// // A night in a minute: ten minutes for each second.
/// let later = evening.after(600.0);
/// assert!((later.days() - evening.days() - 600.0 / 86_400.0).abs() < 1e-9);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct SkyTime(f64);

impl SkyTime {
    /// The hours after midnight of a day in the Gregorian calendar, by universal time. A month or a day that
    /// does not exist counts on from the one that does: the 32nd of January is the first of February.
    #[must_use]
    pub fn utc(year: i32, month: u32, day: u32, hours: f64) -> Self {
        // Years that begin in March have their leap day at the end.
        let months = i64::from(month)
            .saturating_sub(3)
            .saturating_add(i64::from(year).saturating_mul(12));
        let (year, month) = (months.div_euclid(12), months.rem_euclid(12));
        let (era, of_era) = (year.div_euclid(400), year.rem_euclid(400));
        let of_year = month
            .saturating_mul(153)
            .saturating_add(2)
            .div_euclid(5)
            .saturating_add(i64::from(day))
            .saturating_sub(1);
        let leaps = of_era.div_euclid(4).saturating_sub(of_era.div_euclid(100));
        let days = era
            .saturating_mul(146_097)
            .saturating_add(of_era.saturating_mul(365))
            .saturating_add(leaps)
            .saturating_add(of_year)
            .saturating_sub(719_468)
            .saturating_sub(TO_1970);
        Self(days as f64 - 0.5 + hours / 24.0)
    }

    /// From the days since noon of the first of January 2000 (J2000.0).
    #[must_use]
    pub const fn from_days(days: f64) -> Self {
        Self(days)
    }

    /// The days since noon of the first of January 2000 (J2000.0).
    #[must_use]
    pub const fn days(self) -> f64 {
        self.0
    }

    /// So many seconds later.
    #[must_use]
    pub fn after(self, seconds: f64) -> Self {
        Self(self.0 + seconds / 86_400.0)
    }
}

/// A place on the Earth, for [`Heavens::at`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SkyPlace {
    /// In degrees, to the north.
    pub latitude: f64,
    /// In degrees, to the east.
    pub longitude: f64,
    /// Where north is in the world, in radians from -z, counterclockwise from above. With 0, -z is north and
    /// +x is east. The y axis is up.
    pub north: f64,
}

impl SkyPlace {
    /// A place by its latitude to the north and its longitude to the east, in degrees.
    #[must_use]
    pub const fn new(latitude: f64, longitude: f64) -> Self {
        Self {
            latitude,
            longitude,
            north: 0.0,
        }
    }
}

/// Where the lights of the sky are for somebody on the Earth, in the axes of the world.
///
/// ```
/// use pragma_renderer_3d::{Environment, Heavens, Light, NightSky, Scene3dCommands, SkyPlace, SkyTime};
/// use pragma_renderer_core::{IdSpace, SceneCommands};
///
/// // Berlin, at midnight there with a full moon.
/// let sky = Heavens::at(SkyPlace::new(52.52, 13.4), SkyTime::utc(2026, 11, 24, 23.0));
/// assert!(sky.to_sun.y < 0.0 && sky.to_moon.y > 0.8 && sky.moon_lit() > 0.99);
///
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// commands.set_environment(Environment {
///     night: Some(sky.night()),
///     ..Environment::default()
/// });
/// let sun = commands.spawn_light(Light::Directional(sky.sun()));
/// # let _ = (sun, NightSky::default());
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heavens {
    /// From the axes of a star catalogue, right ascension and declination at J2000.0, to those of the world.
    pub turn: Quat,
    /// Towards the Sun.
    pub to_sun: Vec3,
    /// How far it is, in astronomical units.
    pub sun_distance: f32,
    /// Towards the Moon as it is seen from the place.
    pub to_moon: Vec3,
    /// How far it is, in metres.
    pub moon_distance: f32,
}

impl Heavens {
    /// The sky over a place at a moment. Numbers that are not finite give a sky, but no useful one.
    #[must_use]
    pub fn at(place: SkyPlace, time: SkyTime) -> Self {
        let days = if time.0.is_finite() { time.0 } else { 0.0 };
        let centuries = (days + AHEAD) / 36_525.0;
        let of_date = to_world(place, days);
        let tilt = scalar::to_radians(23.439_291 - 0.013_004_2 * centuries);
        let (sun, sun_distance) = sun(centuries);
        let moon = moon(centuries);
        let turned = |v: DVec3| of_date * (DQuat::from_rotation_x(tilt) * v);
        // From the place, and not from the middle of the Earth: up to a degree.
        let moon = turned(moon) - DVec3::Y * EARTH;
        let turn = (of_date * precession(centuries)).normalize_or(DQuat::IDENTITY);
        Self {
            turn: turn.as_quat(),
            to_sun: turned(sun).normalize_or(DVec3::Y).as_vec3(),
            sun_distance: sun_distance as f32,
            to_moon: moon.normalize_or(DVec3::Y).as_vec3(),
            moon_distance: (moon.length() * 1_000.0) as f32,
        }
    }

    /// The Sun as the directional light of a scene with an [`Atmosphere`]: with the light that it has above
    /// the air. Without shadows, as any light until it is asked for them.
    #[must_use]
    pub fn sun(&self) -> DirectionalLight {
        let far = self.sun_distance;
        DirectionalLight {
            direction: -self.to_sun,
            illuminance: Atmosphere::SUN / (far * far).max(0.01),
            ..DirectionalLight::default()
        }
    }

    /// The Moon as it stands there, for [`NightSky::moon`](crate::NightSky::moon).
    #[must_use]
    pub fn moon(&self) -> Moon {
        let far = f64::from(self.moon_distance).max(1.0) / 1_000.0;
        let usual = Moon::default();
        let size = (2.0 * scalar::asin((MOON / far).min(1.0))) as f32;
        let nearer = size / usual.size;
        Moon {
            direction: self.to_moon,
            size,
            illuminance: usual.illuminance * nearer * nearer,
            ..usual
        }
    }

    /// Stars and the Moon as they stand there, for [`Environment::night`](crate::Environment::night).
    #[must_use]
    pub fn night(&self) -> crate::NightSky {
        crate::NightSky {
            turn: self.turn,
            moon: Some(self.moon()),
            ..crate::NightSky::default()
        }
    }

    /// How much of the disc of the Moon is lit: 0 for a new moon, 1 for a full one.
    #[must_use]
    pub fn moon_lit(&self) -> f32 {
        (1.0 - self.to_moon.dot(self.to_sun)) * 0.5
    }
}

/// From the equator and the equinox of the day to the axes of the world.
fn to_world(place: SkyPlace, days: f64) -> DQuat {
    let centuries = days / 36_525.0;
    // Whole turns go first, for the digits.
    let turns = 360.0 * scalar::rem_euclid(days, 1.0) + 0.985_647_366_29 * days;
    let sidereal = 280.460_618_37 + turns + 0.000_387_933 * centuries * centuries;
    let finite = |angle: f64| if angle.is_finite() { angle } else { 0.0 };
    let angle = scalar::rem_euclid(sidereal + finite(place.longitude), 360.0);
    let (s, c) = scalar::sin_cos(scalar::to_radians(angle));
    let latitude = finite(place.latitude).clamp(-90.0, 90.0);
    let (sin, cos) = scalar::sin_cos(scalar::to_radians(latitude));
    // East, up and south of the three axes.
    let axes = DMat3::from_cols(
        DVec3::new(-s, cos * c, sin * c),
        DVec3::new(c, cos * s, sin * s),
        DVec3::new(0.0, sin, -cos),
    );
    DQuat::from_rotation_y(finite(place.north)) * DQuat::from_mat3(axes)
}

/// From the equator and the equinox of J2000.0 to those of the day.
fn precession(centuries: f64) -> DQuat {
    let t = centuries;
    let angle = |seconds: f64| scalar::to_radians(seconds / 3_600.0);
    let first = angle((2_306.218_1 + (0.301_88 + 0.017_998 * t) * t) * t);
    let last = angle((2_306.218_1 + (1.094_68 + 0.018_203 * t) * t) * t);
    let tilt = angle((2_004.310_9 - (0.426_65 + 0.041_833 * t) * t) * t);
    DQuat::from_rotation_z(last) * DQuat::from_rotation_y(-tilt) * DQuat::from_rotation_z(first)
}

/// The sine and the cosine of an angle in degrees, however large.
fn turned(degrees: f64) -> (f64, f64) {
    scalar::sin_cos(scalar::to_radians(scalar::rem_euclid(degrees, 360.0)))
}

/// A direction by its longitude and latitude on the ecliptic, in degrees.
fn direction(longitude: f64, latitude: f64) -> DVec3 {
    let ((s, c), (up, flat)) = (turned(longitude), turned(latitude));
    DVec3::new(flat * c, flat * s, up)
}

/// Towards the Sun on the ecliptic of the day, and its distance in astronomical units.
fn sun(t: f64) -> (DVec3, f64) {
    let mean = 280.466_46 + (36_000.769_83 + 0.000_303_2 * t) * t;
    let anomaly = 357.529_11 + (35_999.050_29 - 0.000_153_7 * t) * t;
    let sine = |times: f64| turned(anomaly * times).0;
    let center = (1.914_602 - (0.004_817 + 0.000_014 * t) * t) * sine(1.0)
        + (0.019_993 - 0.000_101 * t) * sine(2.0)
        + 0.000_289 * sine(3.0);
    let e = 0.016_708_634 - (0.000_042_037 + 0.000_000_126_7 * t) * t;
    let distance = 1.000_001_018 * (1.0 - e * e) / (1.0 + e * turned(anomaly + center).1);
    // The last number is what the way of the Earth does to its light.
    (direction(mean + center - 0.005_69, 0.0), distance)
}

/// The multiples of the four angles of the Moon, and with them the sine for its longitude in millionths of a
/// degree and the cosine for its distance in metres.
const AWAY: [([i8; 4], f64, f64); 32] = [
    ([0, 0, 1, 0], 6_288_774.0, -20_905_355.0),
    ([2, 0, -1, 0], 1_274_027.0, -3_699_111.0),
    ([2, 0, 0, 0], 658_314.0, -2_955_968.0),
    ([0, 0, 2, 0], 213_618.0, -569_925.0),
    ([0, 1, 0, 0], -185_116.0, 48_888.0),
    ([0, 0, 0, 2], -114_332.0, -3_149.0),
    ([2, 0, -2, 0], 58_793.0, 246_158.0),
    ([2, -1, -1, 0], 57_066.0, -152_138.0),
    ([2, 0, 1, 0], 53_322.0, -170_733.0),
    ([2, -1, 0, 0], 45_758.0, -204_586.0),
    ([0, 1, -1, 0], -40_923.0, -129_620.0),
    ([1, 0, 0, 0], -34_720.0, 108_743.0),
    ([0, 1, 1, 0], -30_383.0, 104_755.0),
    ([2, 0, 0, -2], 15_327.0, 10_321.0),
    ([0, 0, 1, 2], -12_528.0, 0.0),
    ([0, 0, 1, -2], 10_980.0, 79_661.0),
    ([4, 0, -1, 0], 10_675.0, -34_782.0),
    ([0, 0, 3, 0], 10_034.0, -23_210.0),
    ([4, 0, -2, 0], 8_548.0, -21_636.0),
    ([2, 1, -1, 0], -7_888.0, 24_208.0),
    ([2, 1, 0, 0], -6_766.0, 30_824.0),
    ([1, 0, -1, 0], -5_163.0, -8_379.0),
    ([1, 1, 0, 0], 4_987.0, -16_675.0),
    ([2, -1, 1, 0], 4_036.0, -12_831.0),
    ([2, 0, 2, 0], 3_994.0, -10_445.0),
    ([4, 0, 0, 0], 3_861.0, -11_650.0),
    ([2, 0, -3, 0], 3_665.0, 14_403.0),
    ([0, 1, -2, 0], -2_689.0, -7_003.0),
    ([2, 0, -1, 2], -2_602.0, 0.0),
    ([2, -1, -2, 0], 2_390.0, 10_056.0),
    ([1, 0, 1, 0], -2_348.0, 6_322.0),
    ([2, -2, 0, 0], 2_236.0, -9_884.0),
];

/// The same for the sine of its latitude.
const HIGH: [([i8; 4], f64); 17] = [
    ([0, 0, 0, 1], 5_128_122.0),
    ([0, 0, 1, 1], 280_602.0),
    ([0, 0, 1, -1], 277_693.0),
    ([2, 0, 0, -1], 173_237.0),
    ([2, 0, -1, 1], 55_413.0),
    ([2, 0, -1, -1], 46_271.0),
    ([2, 0, 0, 1], 32_573.0),
    ([0, 0, 2, 1], 17_198.0),
    ([2, 0, 1, -1], 9_266.0),
    ([0, 0, 2, -1], 8_822.0),
    ([2, -1, 0, -1], 8_216.0),
    ([2, 0, -2, -1], 4_324.0),
    ([2, 0, 1, 1], 4_200.0),
    ([2, 1, 0, -1], -3_359.0),
    ([2, -1, -1, 1], 2_463.0),
    ([2, -1, 0, 1], 2_211.0),
    ([2, -1, -1, -1], 2_065.0),
];

/// The Moon from the middle of the Earth on the ecliptic of the day, in kilometres.
fn moon(t: f64) -> DVec3 {
    let mean = 218.316_447_7 + (481_267.881_234_21 - 0.001_578_6 * t) * t;
    let from_sun = 297.850_192_1 + (445_267.111_403_4 - 0.001_881_9 * t) * t;
    let of_sun = 357.529_109_2 + (35_999.050_290_9 - 0.000_153_6 * t) * t;
    let own = 134.963_396_4 + (477_198.867_505_5 + 0.008_741_4 * t) * t;
    let from_node = 93.272_095 + (483_202.017_523_3 - 0.003_653_9 * t) * t;
    // The way of the Earth becomes rounder.
    let rounder = 1.0 - (0.002_516 + 0.000_007_4 * t) * t;
    let part = |[a, b, c, d]: [i8; 4]| {
        let (s, c) = turned(
            f64::from(a) * from_sun
                + f64::from(b) * of_sun
                + f64::from(c) * own
                + f64::from(d) * from_node,
        );
        let less = match b.unsigned_abs() {
            0 => 1.0,
            1 => rounder,
            _ => rounder * rounder,
        };
        (s * less, c * less)
    };
    // What Venus, Jupiter and the shape of the Earth do.
    let mut longitude = 3_958.0 * turned(119.75 + 131.849 * t).0
        + 1_962.0 * turned(mean - from_node).0
        + 318.0 * turned(53.09 + 479_264.29 * t).0;
    let mut latitude = 382.0 * turned(313.45 + 481_266.484 * t).0 - 2_235.0 * turned(mean).0;
    let mut distance = 385_000.56;
    for (of, sine, cosine) in AWAY {
        let (s, c) = part(of);
        longitude += sine * s;
        distance += cosine * c * 1.0e-3;
    }
    for (of, sine) in HIGH {
        latitude += sine * part(of).0;
    }
    direction(mean + longitude * 1.0e-6, latitude * 1.0e-6) * distance
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Right ascension and declination of a direction, in degrees.
    fn place(v: DVec3) -> (f64, f64) {
        let v = v.normalize_or(DVec3::X);
        (
            v.y.atan2(v.x).to_degrees().rem_euclid(360.0),
            v.z.asin().to_degrees(),
        )
    }

    fn equator(t: f64, v: DVec3) -> (f64, f64) {
        place(DQuat::from_rotation_x((23.439_291 - 0.013_004_2 * t).to_radians()) * v)
    }

    fn near(found: (f64, f64), known: (f64, f64), off: f64) {
        let away = (found.0 - known.0 + 180.0).rem_euclid(360.0) - 180.0;
        let away = (away * known.1.to_radians().cos()).hypot(found.1 - known.1);
        assert!(away < off, "{found:?} and not {known:?}: {away}");
    }

    /// Height and azimuth from north over east in degrees, in a world where -z is north.
    fn seen(v: Vec3) -> (f64, f64) {
        let v = v.as_dvec3();
        (
            v.x.atan2(-v.z).to_degrees().rem_euclid(360.0),
            v.y.asin().to_degrees(),
        )
    }

    #[test]
    fn days_count_from_noon_of_2000() {
        // Meeus, chapter 7.
        for ((year, month, day, hours), julian) in [
            ((2000, 1, 1, 12.0), 2_451_545.0),
            ((1999, 1, 1, 0.0), 2_451_179.5),
            ((1987, 1, 27, 0.0), 2_446_822.5),
            ((1988, 6, 19, 12.0), 2_447_332.0),
            ((1900, 1, 1, 0.0), 2_415_020.5),
            ((1600, 12, 31, 0.0), 2_305_812.5),
            ((2024, 2, 29, 0.0), 2_460_369.5),
            ((2024, 1, 60, 0.0), 2_460_369.5),
        ] {
            let days = SkyTime::utc(year, month, day, hours).days();
            assert!(
                (days + 2_451_545.0 - julian).abs() < 1e-9,
                "{year}-{month}-{day}"
            );
        }
    }

    /// The worked examples of Meeus: 25.a for the Sun, 47.a for the Moon.
    #[test]
    fn sun_and_moon_are_where_the_book_says() {
        let t = (2_448_908.5 - 2_451_545.0) / 36_525.0;
        let (to_sun, distance) = sun(t);
        near(equator(t, to_sun), (198.380_83, -7.785_07), 0.01);
        assert!((distance - 0.997_66).abs() < 1e-4, "{distance}");

        let t = (2_448_724.5 - 2_451_545.0) / 36_525.0;
        let to_moon = moon(t);
        near(equator(t, to_moon), (134.688_470, 13.768_368), 0.01);
        assert!(
            (to_moon.length() - 368_409.7).abs() < 40.0,
            "{}",
            to_moon.length()
        );
    }

    /// Example 13.b: Venus over the Naval Observatory in Washington, with its place of that day.
    #[test]
    fn a_place_in_the_sky_is_found_from_the_ground() {
        let here = SkyPlace::new(
            38.0 + 55.0 / 60.0 + 17.0 / 3_600.0,
            -(77.0 + 3.0 / 60.0 + 56.0 / 3_600.0),
        );
        let time = SkyTime::utc(1987, 4, 10, 19.0 + 21.0 / 60.0);
        let (sky, high) = (347.319_337_5f64.to_radians(), (-6.719_892f64).to_radians());
        let venus = DVec3::new(high.cos() * sky.cos(), high.cos() * sky.sin(), high.sin());
        let seen = seen((to_world(here, time.days()) * venus).as_vec3());
        near(seen, (180.0 + 68.033_7, 15.124_9), 0.01);
    }

    /// Example 21.b: theta Persei from J2000.0 to 2028, with its own motion added before.
    #[test]
    fn stars_move_with_the_axis_of_the_earth() {
        let (a, d) = (41.054_063f64.to_radians(), 49.227_750f64.to_radians());
        let star = DVec3::new(d.cos() * a.cos(), d.cos() * a.sin(), d.sin());
        let t = 0.288_670_500;
        near(
            place(precession(t) * star),
            (41.547_214, 49.348_483),
            0.000_01,
        );
    }

    /// Polaris stands over north as high as the latitude says, at every hour.
    #[test]
    fn the_pole_star_stays() {
        let (a, d) = (37.954_56f64.to_radians(), 89.264_11f64.to_radians());
        let polaris = DVec3::new(d.cos() * a.cos(), d.cos() * a.sin(), d.sin()).as_vec3();
        for hour in 0..24 {
            let time = SkyTime::utc(2026, 3, 1, f64::from(hour));
            let sky = Heavens::at(SkyPlace::new(52.0, 13.0), time);
            let (_, height) = seen(sky.turn * polaris);
            assert!((height - 52.0).abs() < 0.75, "{height}");
        }
    }

    /// Phases of the almanac: eclipses, which are new and full moons to the minute, and quarters.
    #[test]
    fn the_moon_has_its_phases() {
        let lit = |(year, month, day, hours)| {
            let t = (SkyTime::utc(year, month, day, hours).days() + AHEAD) / 36_525.0;
            let (sun, distance) = sun(t);
            let (moon, sun) = (moon(t), sun * distance * 149_597_870.7);
            // As in chapter 48, from the middle of the Earth and with a Sun that is not at infinity.
            let cosine = (sun - moon)
                .normalize_or(DVec3::X)
                .dot(-moon.normalize_or(DVec3::X));
            (1.0 + cosine) * 0.5
        };
        for new in [
            (1999, 8, 11, 11.14),
            (2017, 8, 21, 18.5),
            (2024, 4, 8, 18.35),
        ] {
            assert!(lit(new) < 0.000_2, "{new:?}: {}", lit(new));
        }
        for full in [
            (2000, 1, 21, 4.67),
            (2018, 7, 27, 20.34),
            (2022, 11, 8, 11.03),
        ] {
            assert!(lit(full) > 0.999_8, "{full:?}: {}", lit(full));
        }
        // Example 48.a.
        let day = lit((1992, 4, 12, 0.0));
        assert!((day - 0.678_6).abs() < 0.001, "{day}");
    }

    /// The shadow of the Moon on the 8th of April 2024 at 18:18 went over Durango in Mexico: the two are at one
    /// place in the sky from there, and only from there.
    #[test]
    fn the_moon_is_seen_from_the_place() {
        let time = SkyTime::utc(2024, 4, 8, 18.0 + 17.0 / 60.0);
        let there = Heavens::at(SkyPlace::new(25.29, -104.14), time);
        let apart = |sky: &Heavens| (sky.to_moon - sky.to_sun).length().to_degrees();
        assert!(apart(&there) < 0.04, "{}", apart(&there));
        assert!(there.moon().size > there.sun_size());
        let berlin = Heavens::at(SkyPlace::new(52.52, 13.4), time);
        assert!(apart(&berlin) > 0.5);
    }

    impl Heavens {
        fn sun_size(&self) -> f32 {
            0.009_304 / self.sun_distance
        }
    }

    /// The Sun at noon in Greenwich on the days when the seasons begin.
    #[test]
    fn the_sun_has_its_seasons() {
        for ((month, day, hours), height) in [
            ((3, 20, 12.12), 38.52),
            ((6, 21, 12.03), 61.96),
            ((12, 21, 11.97), 15.08),
        ] {
            let sky = Heavens::at(
                SkyPlace::new(51.48, 0.0),
                SkyTime::utc(2026, month, day, hours),
            );
            let (turn, found) = seen(sky.to_sun);
            assert!((found - height).abs() < 0.1, "{month}: {found}");
            assert!((turn - 180.0).abs() < 1.0, "{month}: {turn}");
        }
    }

    #[test]
    fn numbers_that_make_no_sense_give_a_sky() {
        for bad in [f64::NAN, f64::INFINITY, -1.0e300, 1.0e300] {
            let place = SkyPlace {
                latitude: bad,
                longitude: bad,
                north: bad,
            };
            for sky in [
                Heavens::at(place, SkyTime::default()),
                Heavens::at(SkyPlace::default(), SkyTime::from_days(bad)),
            ] {
                assert!(sky.turn.is_finite() && sky.to_sun.is_finite() && sky.to_moon.is_finite());
            }
        }
        let _ = SkyTime::utc(i32::MIN, 0, u32::MAX, f64::NAN);
    }
}
