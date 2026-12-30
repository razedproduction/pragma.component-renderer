//! The night sky as a program describes it (DECISIONS.md #192 to #196), and what the CPU finds from it: the
//! light of the Moon by its phase, and which of the two lights of the sky casts shadows.

use pragma_renderer_core::pragma_math::{Quat, Vec3, scalar};
use pragma_renderer_core::{LinearRgba, RenderError, TextureId};

use crate::atmosphere::Atmosphere;
use crate::scene::DirectionalLight;

const PI: f32 = std::f32::consts::PI;

/// Stars, a Milky Way and a moon, for [`Environment::night`](crate::Environment::night). [`Heavens::night`](crate::Heavens::night) has them as they
/// stand over a place on the Earth; for another planet, or to have them as they look best, set them by hand.
///
/// Everything has its true brightness, so it is the exposure that hides stars by day. The Sun is the
/// directional light of the scene. The Moon shines by its light, and where more light comes from it than from the
/// Sun, it is the one that lights the scene and casts the shadows.
///
/// ```
/// use pragma_renderer_3d::{Atmosphere, Environment, Moon, NightSky, Stars};
/// use pragma_renderer_core::LinearRgba;
/// use pragma_renderer_core::pragma_math::{Quat, Vec3};
///
/// // A planet with a large red moon, and stars that do not twinkle.
/// let environment = Environment {
///     atmosphere: Some(Atmosphere::default()),
///     night: Some(NightSky {
///         turn: Quat::from_rotation_x(0.7),
///         stars: Some(Stars { twinkle: 0.0, ..Stars::default() }),
///         moon: Some(Moon {
///             direction: Vec3::new(0.4, 0.5, -0.8),
///             size: 0.05,
///             color: LinearRgba::rgb(1.6, 0.8, 0.5),
///             ..Moon::default()
///         }),
///         ..NightSky::default()
///     }),
///     ..Environment::default()
/// };
/// # let _ = environment;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NightSky {
    /// From the axes of the star catalogue and of the Milky Way to those of the world.
    pub turn: Quat,
    /// The stars: those of [`Scene3dCommands::set_stars`](crate::Scene3dCommands::set_stars), or a pattern while there are none.
    pub stars: Option<Stars>,
    /// The Milky Way. None by default.
    pub milky_way: Option<MilkyWay>,
    /// The Moon. None by default.
    pub moon: Option<Moon>,
}

impl Default for NightSky {
    fn default() -> Self {
        Self {
            turn: Quat::IDENTITY,
            stars: Some(Stars::default()),
            milky_way: None,
            moon: None,
        }
    }
}

/// How the stars of a [`NightSky`] are drawn: as points, each with its light over the pixels around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stars {
    /// Their light, as a factor: 1 as it is.
    pub brightness: f32,
    /// How much the air makes them twinkle: 1 as on a calm night, a few percent high up and up to a third near the
    /// horizon, 0 not at all. Without an [`Atmosphere`] they never do.
    pub twinkle: f32,
}

impl Default for Stars {
    fn default() -> Self {
        Self {
            brightness: 1.0,
            twinkle: 1.0,
        }
    }
}

/// The Milky Way of a [`NightSky`]: the light of the stars that are too many to see one by one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MilkyWay {
    /// An image of the whole sky, twice as wide as high, with linear light: right ascension 0 in its middle,
    /// growing to the left, the north pole along its upper edge (equirectangular). [`generated_milky_way`](crate::generated_milky_way) makes one. While
    /// it loads there is none.
    pub texture: TextureId,
    /// What 1 in the image is in nits. The brightest places of the real one have about 0.002.
    pub nits: f32,
}

impl MilkyWay {
    /// A map whose brightest places are 1.
    #[must_use]
    pub const fn new(texture: TextureId) -> Self {
        Self {
            texture,
            nits: 0.002,
        }
    }
}

/// The Moon of a [`NightSky`], or that of another planet. Which part of its disc is lit, and how much light it gives, follow from where the
/// Sun is: the directional light of the scene. The default is a mean Moon of the Earth, straight up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moon {
    /// Towards it.
    pub direction: Vec3,
    /// How large it is in the sky, across, in radians: 0.009 for that of the Earth. At most 1.
    pub size: f32,
    /// Its light above the air when it is full, in lux: 0.32 for that of the Earth, under a Sun of
    /// [`Atmosphere::SUN`]. Half a moon gives a eleventh of it, not a half.
    pub illuminance: f32,
    /// The color of its light, with the luminance 1.
    pub color: LinearRgba,
}

impl Default for Moon {
    fn default() -> Self {
        Self {
            direction: Vec3::Y,
            size: 0.009_04,
            illuminance: 0.32,
            // B-V is 0.92, that of the Sun 0.65.
            color: LinearRgba::rgb(1.08, 1.0, 0.82),
        }
    }
}

impl NightSky {
    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let positive = |n: f32| (0.0..f32::INFINITY).contains(&n);
        let stars = self.stars.unwrap_or_default();
        let moon = self.moon.unwrap_or_default();
        let colors = moon.color.to_array();
        let reason = if !self.turn.is_finite() || self.turn.try_normalize().is_none() {
            "turn is no rotation"
        } else if ![stars.brightness, stars.twinkle].into_iter().all(positive) {
            "a number of the stars is not finite, or less than 0"
        } else if !self.milky_way.is_none_or(|map| positive(map.nits)) {
            "the nits of the Milky Way are not finite, or less than 0"
        } else if !moon.direction.is_finite() || moon.direction.try_normalize().is_none() {
            "the direction of the Moon is none"
        } else if !(0.0..=1.0).contains(&moon.size) {
            "the size of the Moon is not in 0..=1"
        } else if !positive(moon.illuminance) || !colors.into_iter().all(positive) {
            "the light of the Moon is not finite, or less than 0"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("night sky", reason))
    }
}

/// How much light the Moon gives at an angle between the Sun and who sees it, in radians, as a part of that of a
/// full one (Krisciunas and Schaefer 1991, after Allen).
fn by_phase(angle: f32) -> f32 {
    let degrees = angle.abs().to_degrees();
    let square = degrees * degrees;
    let magnitudes = 0.026 * degrees + 4.0e-9 * square * square;
    // Nearer than 5 degrees to the Sun the mountains hide what is lit (Danjon).
    let left = ((180.0 - degrees) / 5.0).clamp(0.0, 1.0);
    scalar::pow(10.0, -0.4 * magnitudes) * left
}

/// The same for a disc whose brightness at each place is that of Lommel and Seeliger, which the shader draws.
fn of_disc(angle: f32) -> f32 {
    let half = angle.abs() * 0.5;
    // At both ends the logarithm or the tangent has no value, and the product goes to 0.
    if half < 1.0e-3 {
        return 1.0;
    }
    if half > PI * 0.5 - 1.0e-3 {
        return 0.0;
    }
    let (s, c) = scalar::sin_cos(half);
    let quarter = scalar::tan(half * 0.5);
    (1.0 + s * s / c * scalar::ln(quarter)).max(0.0)
}

/// The Moon under the Sun of the scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Moonlight {
    /// Its light above the air, with shadows if the Sun has them.
    pub light: DirectionalLight,
    /// The radiance of the middle of its disc if it were full, with all of its light as it is now, in nits.
    pub disc: LinearRgba,
    /// That of its dark part: what the Earth sends there.
    pub dark: LinearRgba,
}

impl Moon {
    /// Its light, from that of the Sun above the air.
    pub(crate) fn under(&self, sun: &DirectionalLight) -> Moonlight {
        let to_moon = self.direction.normalize_or(Vec3::Y);
        let to_sun = -sun.direction.normalize_or(Vec3::NEG_Y);
        let cosine = to_moon.dot(to_sun).clamp(-1.0, 1.0);
        // The Sun is so far that the two angles make a half turn.
        let angle = PI - scalar::acos(cosine);
        let given = sun.illuminance / Atmosphere::SUN;
        let full = LinearRgba::rgb(
            self.color.r * sun.color.r,
            self.color.g * sun.color.g,
            self.color.b * sun.color.b,
        );
        let lux = self.illuminance * given * by_phase(angle);
        let radius = self.size * 0.5;
        let area = PI * radius * radius;
        let nits = |lux: f32| if area > 0.0 { lux / area } else { 0.0 };
        // Of a crescent of a few degrees nothing is lit in the formula for the disc.
        let part = of_disc(angle).max(1.0e-4);
        // The Earth is full when the Moon is new: a ten thousandth of the light of a full one.
        let earth = self.illuminance * given * 1.0e-4 * (1.0 + cosine) * 0.5;
        Moonlight {
            light: DirectionalLight {
                direction: -to_moon,
                color: full,
                illuminance: lux,
                shadows: sun.shadows,
            },
            disc: full.scaled(nits(lux) / part),
            dark: full.scaled(nits(earth)),
        }
    }
}

/// Whether the light of the Moon in the air is seen beside that of the Sun: not by day.
pub(crate) fn matters(moon: &Moonlight, sun: Option<&DirectionalLight>) -> bool {
    let day = sun.is_some_and(|sun| {
        // Three degrees high its sky has some hundred nits.
        let up = -sun.direction.normalize_or(Vec3::NEG_Y).y;
        up > 0.05 && moon.light.illuminance < sun.illuminance * 1.0e-4
    });
    moon.light.illuminance > 0.0 && !day
}

/// The brighter of two lights.
pub(crate) fn brighter(
    sun: Option<DirectionalLight>,
    moon: Option<DirectionalLight>,
) -> Option<DirectionalLight> {
    let much = |light: &DirectionalLight| light.color.luminance() * light.illuminance;
    match (sun, moon) {
        (Some(sun), Some(moon)) if much(&moon) > much(&sun) => Some(moon),
        (Some(sun), _) => Some(sun),
        (None, moon) => moon,
    }
}

/// A light of the sky without air: it ends as its disc goes below the horizon.
pub(crate) fn over_horizon(light: DirectionalLight, size: f32) -> DirectionalLight {
    let up = -light.direction.normalize_or(Vec3::NEG_Y).y;
    let part = scalar::smoothstep(0.0, 1.0, up / size.max(0.002) + 0.5);
    DirectionalLight {
        illuminance: light.illuminance * part,
        ..light
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_moon_gives_light_by_its_phase() {
        let sun = DirectionalLight {
            direction: Vec3::new(1.0, 0.0, 0.0),
            illuminance: Atmosphere::SUN,
            ..DirectionalLight::default()
        };
        let at = |degrees: f32| {
            let (s, c) = degrees.to_radians().sin_cos();
            // So far from the Sun, which is at -x.
            Moon {
                direction: Vec3::new(-c, s, 0.0),
                ..Moon::default()
            }
            .under(&sun)
        };
        let full = at(180.0);
        assert!((full.light.illuminance - 0.32).abs() < 1e-3);
        // Magnitude -10.1 for a half one: 2.6 less.
        let half = at(90.0).light.illuminance / full.light.illuminance;
        assert!((half - 0.091).abs() < 0.002, "{half}");
        assert!(at(0.0).light.illuminance == 0.0 && at(0.0).dark.g > 0.3);
        assert!(full.dark.g < 1e-3);
        // 2500 to 6000 nits are measured for a full one.
        assert!((4_500.0..5_500.0).contains(&full.disc.g), "{}", full.disc.g);
        let mut before = 0.0;
        for degrees in 0u8..=180 {
            let light = at(f32::from(degrees));
            assert!(light.light.illuminance >= before && light.disc.r.is_finite());
            before = light.light.illuminance;
        }
        let none = Moon {
            size: 0.0,
            ..Moon::default()
        }
        .under(&sun);
        assert!(none.disc == LinearRgba::BLACK.scaled(1.0) || none.disc.g == 0.0);
    }

    /// The formula of the disc against the sum over what the shader draws.
    #[test]
    fn the_disc_has_the_light_that_it_says() {
        for degrees in [0.0f32, 30.0, 60.0, 90.0, 120.0, 150.0] {
            let (s, c) = degrees.to_radians().sin_cos();
            let (mut sum, mut all) = (0.0f64, 0u32);
            for i in 0..400 {
                for j in 0..400 {
                    let at = |i: i32| (i as f32 + 0.5) / 200.0 - 1.0;
                    let (x, y) = (at(i), at(j));
                    let square = x * x + y * y;
                    if square < 1.0 {
                        let z = (1.0 - square).sqrt();
                        let sun = (x * s + z * c).max(0.0);
                        sum += f64::from(2.0 * sun / (sun + z).max(1e-6));
                        all += 1;
                    }
                }
            }
            let mean = (sum / f64::from(all)) as f32;
            let found = of_disc(degrees.to_radians());
            assert!((mean - found).abs() < 0.005, "{degrees}: {mean} {found}");
        }
    }

    #[test]
    fn the_brighter_light_is_the_one() {
        let light = |illuminance| {
            Some(DirectionalLight {
                illuminance,
                ..DirectionalLight::default()
            })
        };
        assert_eq!(brighter(light(1.0), light(2.0)), light(2.0));
        assert_eq!(brighter(light(2.0), light(1.0)), light(2.0));
        assert_eq!(brighter(light(0.0), light(0.0)), light(0.0));
        assert_eq!(brighter(None, light(1.0)), light(1.0));
        let low = |up: f32| DirectionalLight {
            direction: -Vec3::new(1.0, up, 0.0).normalize_or(Vec3::Y),
            illuminance: 8.0,
            ..DirectionalLight::default()
        };
        let part = |up| over_horizon(low(up), 0.01).illuminance;
        assert!(part(0.01) == 8.0 && part(-0.01) == 0.0 && (part(0.0) - 4.0).abs() < 1e-3);
    }

    #[test]
    fn numbers_that_make_no_sense_are_refused() {
        assert!(NightSky::default().validate().is_ok());
        let moon = |moon| NightSky {
            moon: Some(moon),
            ..NightSky::default()
        };
        let stars = |brightness, twinkle| NightSky {
            stars: Some(Stars {
                brightness,
                twinkle,
            }),
            ..NightSky::default()
        };
        let usual = Moon::default();
        for bad in [
            NightSky {
                turn: Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
                ..NightSky::default()
            },
            NightSky {
                turn: Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0),
                ..NightSky::default()
            },
            stars(-1.0, 0.0),
            stars(1.0, f32::INFINITY),
            moon(Moon {
                direction: Vec3::ZERO,
                ..usual
            }),
            moon(Moon { size: 1.5, ..usual }),
            moon(Moon {
                illuminance: f32::NAN,
                ..usual
            }),
            moon(Moon {
                color: LinearRgba::rgb(-1.0, 0.0, 0.0),
                ..usual
            }),
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }
}
