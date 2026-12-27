//! The air of a planet (DECISIONS.md #177): what of the light of the sun arrives, and what the sky sends
//! back. This is the part that the CPU needs in every frame that something moves: the color of the sun, a few
//! colors of the sky, and the numbers for the air between the camera and what it sees. The tables that the
//! pixels of the sky are made of are drawn by the device ([`crate::sky_tables`]) with the same formulas.
//!
//! The model is that of Hillaire, "A Scalable and Production Ready Sky and Atmosphere Rendering Technique"
//! (2020): single scattering, and all that follows it as one factor for each height.

use pragma_renderer_core::pragma_math::{Vec3, scalar};
use pragma_renderer_core::{LinearRgba, RenderError};

use crate::night::brighter;
use crate::scene::{DirectionalLight, Environment, Surroundings};
use crate::surroundings::{ground_light, mean_of_sky};

const PI: f32 = std::f32::consts::PI;
/// The steps along a way to the sun for the light that arrives, for that which is scattered on, and along a way
/// of the camera. All of it is done in every frame in which the sun moves.
const LIGHT_STEPS: usize = 24;
const FEW_STEPS: usize = 8;
const VIEW_STEPS: usize = 12;

/// The air around a planet, for [`Environment::atmosphere`]: the sky, the color of the sun and the haze
/// between the camera and what is far away, all from what the air is made of. The default is that of the
/// Earth on a clear day.
///
/// The directional light is then the sun as it is **above** the air, 128 000 lux for the Earth, and what
/// arrives has the color that is left of it: white at noon, red in the evening, none at night. The world's y
/// axis is up, and the planet is below.
///
/// ```
/// use pragma_renderer_3d::{Atmosphere, DirectionalLight, Environment};
/// use pragma_renderer_core::pragma_math::Vec3;
///
/// let environment = Environment {
///     atmosphere: Some(Atmosphere::default()),
///     ..Environment::default()
/// };
/// let sun = DirectionalLight {
///     direction: Vec3::new(-0.3, -1.0, -0.2),
///     illuminance: Atmosphere::SUN,
///     ..DirectionalLight::default()
/// };
/// // What arrives at the sea, in lux.
/// let below = environment.atmosphere.unwrap().sunlight(&sun, 0.0);
/// assert!(below.g > 90_000.0 && below.g < 128_000.0 && below.b < below.r);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Atmosphere {
    /// The radius of the planet at the sea, in metres.
    pub planet_radius: f32,
    /// How high the air reaches, in metres.
    pub thickness: f32,
    /// The y coordinate of the sea in the world.
    pub sea_level: f64,
    /// How much light the molecules scatter for each metre at the sea, by color: what makes the sky blue.
    pub rayleigh: LinearRgba,
    /// After this many metres up a third of the molecules is left.
    pub rayleigh_height: f32,
    /// How much light dust and droplets scatter for each metre at the sea. More of it is haze: about
    /// 3.9 / it metres can be seen through.
    pub mie: f32,
    /// How much light they swallow for each metre.
    pub mie_absorption: f32,
    /// After this many metres up a third of them is left.
    pub mie_height: f32,
    /// How much of the light goes on nearly straight, from 0 to less than 1: the glow around the sun.
    pub mie_anisotropy: f32,
    /// How much light ozone swallows for each metre where it is densest, 25 km up: what keeps the sky
    /// blue after the sun has set.
    pub ozone: LinearRgba,
    /// How large the sun is in the sky, across, in radians; 0 to show none. 0.0093 for that of the Earth.
    pub sun_size: f32,
    /// What shines besides the sun, in nits: stars, and the air itself. The night is black without.
    pub night: LinearRgba,
    /// How much air is between the camera and what it sees, as a factor: 1 as it is, 0 for none, more for
    /// a small world that is to look large. The sky does not change with it.
    pub aerial_perspective: f32,
}

impl Default for Atmosphere {
    fn default() -> Self {
        Self {
            planet_radius: 6_360_000.0,
            thickness: 100_000.0,
            sea_level: 0.0,
            rayleigh: LinearRgba::rgb(5.802e-6, 13.558e-6, 33.1e-6),
            rayleigh_height: 8_000.0,
            mie: 3.996e-6,
            mie_absorption: 0.44e-6,
            mie_height: 1_200.0,
            mie_anisotropy: 0.8,
            ozone: LinearRgba::rgb(0.65e-6, 1.881e-6, 0.085e-6),
            sun_size: 0.0093,
            night: LinearRgba::rgb(0.0004, 0.0006, 0.001),
            aerial_perspective: 1.0,
        }
    }
}

const fn vec(c: LinearRgba) -> Vec3 {
    Vec3::new(c.r, c.g, c.b)
}

const fn rgb(v: Vec3) -> LinearRgba {
    LinearRgba::rgb(v.x, v.y, v.z)
}

fn exp(v: Vec3) -> Vec3 {
    Vec3::new(scalar::exp(v.x), scalar::exp(v.y), scalar::exp(v.z))
}

/// How much of the light from one direction goes on in another, by the cosine between the two: for the
/// molecules, and for the dust (Cornette and Shanks). Over all directions each is 1.
fn phases(cosine: f32, g: f32) -> [f32; 2] {
    let square = 1.0 + cosine * cosine;
    let g2 = g * g;
    let base = (1.0 + g2 - 2.0 * g * cosine).max(1.0e-4);
    [
        3.0 / (16.0 * PI) * square,
        3.0 / (8.0 * PI) * ((1.0 - g2) * square) / ((2.0 + g2) * base * scalar::sqrt(base)),
    ]
}

/// The air at one height, for each metre.
#[derive(Debug, Clone, Copy)]
struct Air {
    rayleigh: Vec3,
    mie: f32,
    /// All that is lost.
    lost: Vec3,
}

/// The air between the camera and what it sees, for `fogged` in `scene3d.slang`: as if its density changed
/// with the height alone and the light in it were that around the camera.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Aerial {
    /// What the molecules scatter at the camera for each metre, and one over their height.
    pub rayleigh: [f32; 4],
    /// What the dust scatters and takes there, one over its height, and its anisotropy.
    pub mie: [f32; 4],
    /// What the air gets from all sides, in nits.
    pub around: [f32; 3],
}

/// The light of an atmosphere for the scene of a frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Daylight {
    /// The scene's, with the colors of this sky and without what makes them.
    pub environment: Environment,
    /// As it arrives.
    pub sun: Option<DirectionalLight>,
    /// What the air around gets from all sides, without what comes straight from the sun: in nits.
    pub around: Vec3,
}

impl Atmosphere {
    /// What the sun of the Earth gives above the air, in lux.
    pub const SUN: f32 = 128_000.0;

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let colors = [self.rayleigh, self.ozone, self.night];
        let colors = colors.iter().flat_map(|c| [c.r, c.g, c.b]);
        let numbers = [self.mie, self.mie_absorption, self.aerial_perspective];
        let positive = |n: f32| (0.0..f32::INFINITY).contains(&n);
        let reason = if !(1_000.0..=1.0e9).contains(&self.planet_radius) {
            "planet_radius is not in 1 km..=1 000 000 km"
        } else if !(100.0..=self.planet_radius).contains(&self.thickness) {
            "thickness is not in 100 m..=planet_radius"
        } else if !self.sea_level.is_finite() {
            "sea_level is not finite"
        } else if !(1.0..=1.0e6).contains(&self.rayleigh_height)
            || !(1.0..=1.0e6).contains(&self.mie_height)
        {
            "a height is not in 1 m..=1000 km"
        } else if !(0.0..=0.95).contains(&self.mie_anisotropy) {
            "mie_anisotropy is not in 0..=0.95"
        } else if !(0.0..=1.0).contains(&self.sun_size) {
            "sun_size is not in 0..=1"
        } else if !colors.chain(numbers).all(positive) {
            "a number is not finite, or less than 0"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("atmosphere", reason))
    }

    /// The light of `sun` that arrives at a height above the sea, in metres, for a surface that faces it: in
    /// lux.
    #[must_use]
    pub fn sunlight(&self, sun: &DirectionalLight, height: f32) -> LinearRgba {
        let up = -sun.direction.normalize_or(Vec3::NEG_Y).y;
        let all = vec(sun.color.scaled(sun.illuminance));
        rgb(all * self.arrives(self.radius(height), up, LIGHT_STEPS))
    }

    /// How far a height is from the middle of the planet.
    fn radius(&self, height: f32) -> f32 {
        self.planet_radius + height.clamp(1.0, (self.thickness - 1.0).max(1.0))
    }

    fn air(&self, height: f32) -> Air {
        let height = height.max(0.0);
        let rayleigh = vec(self.rayleigh) * scalar::exp(-height / self.rayleigh_height);
        let dust = scalar::exp(-height / self.mie_height);
        let ozone = vec(self.ozone) * (1.0 - (height - 25_000.0).abs() / 15_000.0).max(0.0);
        let mie = self.mie * dust;
        Air {
            rayleigh,
            mie,
            lost: rayleigh + Vec3::splat(mie + self.mie_absorption * dust) + ozone,
        }
    }

    /// The way from `radius` in the direction with the cosine `up` to the end of the air or to the ground, and
    /// whether it is the ground.
    fn way(&self, radius: f32, up: f32) -> (f32, bool) {
        // Through differences: the squares have no digits left for a height.
        let height = radius - self.planet_radius;
        let half = radius * up;
        let below = half * half - height * (2.0 * self.planet_radius + height);
        if up < 0.0 && below >= 0.0 {
            return (-half - scalar::sqrt(below), true);
        }
        let rest = self.thickness - height;
        let above = half * half + rest * (2.0 * self.planet_radius + height + self.thickness);
        ((scalar::sqrt(above.max(0.0)) - half).max(0.0), false)
    }

    /// A point `distance` along a way: how high it is, its radius, and the cosine to its own up of a
    /// direction with the cosine `other` at the start, `between` being the cosine of the two directions.
    fn along(&self, radius: f32, up: f32, distance: f32, other: f32, between: f32) -> (f32, f32) {
        let height = radius - self.planet_radius;
        let square = distance * distance + 2.0 * radius * up * distance;
        // The root of r² + square, less r, without losing the digits.
        let rise = square / (scalar::sqrt((radius * radius + square).max(0.0)) + radius);
        let there = radius + rise;
        let cosine = (radius * other + distance * between) / there.max(1.0);
        (height + rise, cosine.clamp(-1.0, 1.0))
    }

    /// What is left of light from above the air, by the middle rule with steps that grow.
    fn through(&self, radius: f32, up: f32, steps: usize) -> Vec3 {
        let (way, _) = self.way(radius, up);
        let mut depth = Vec3::ZERO;
        let mut from = 0.0f32;
        for step in 1..=steps {
            let part = step as f32 / steps as f32;
            let to = way * part * part;
            let (height, _) = self.along(radius, up, (from + to) * 0.5, up, 1.0);
            depth += self.air(height).lost * (to - from);
            from = to;
        }
        exp(-depth)
    }

    /// The same, with the part of the sun that is over the horizon.
    fn arrives(&self, radius: f32, up: f32, steps: usize) -> Vec3 {
        let ratio = self.planet_radius / radius;
        let horizon = -scalar::sqrt((1.0 - ratio * ratio).max(0.0));
        let half = (self.sun_size * 0.5).max(0.001);
        let part = ((up - horizon) / (2.0 * half) + 0.5).clamp(0.0, 1.0);
        if part <= 0.0 {
            return Vec3::ZERO;
        }
        self.through(radius, up.max(horizon + 1.0e-4), steps) * (part * part * (3.0 - 2.0 * part))
    }

    /// What a point gets of light that was scattered more than once, from all sides, as a part of what the
    /// sun gives above the air. `sun` is the cosine of the sun, `ground` the color of the planet.
    fn around(&self, radius: f32, sun: f32, ground: Vec3) -> Vec3 {
        const DIRECTIONS: usize = 12;
        const STEPS: usize = 10;
        let (mut second, mut again) = (Vec3::ZERO, Vec3::ZERO);
        for at in 0..DIRECTIONS {
            // Even parts of the sphere. The mean over the turns: the cosine between the two is their product.
            let up = (at as f32 + 0.5) / DIRECTIONS as f32 * 2.0 - 1.0;
            let (way, hits) = self.way(radius, up);
            let mut left = Vec3::ONE;
            let mut from = 0.0f32;
            for step in 1..=STEPS {
                let part = step as f32 / STEPS as f32;
                let to = way * part * part;
                let (height, cosine) = self.along(radius, up, (from + to) * 0.5, sun, up * sun);
                let air = self.air(height);
                let loss = exp(-air.lost * (to - from));
                let scatters = air.rayleigh + Vec3::splat(air.mie);
                let part =
                    (Vec3::ONE - loss) / air.lost.max(Vec3::splat(1.0e-12)) * scatters * left;
                again += part;
                second += part * self.arrives(self.radius(height), cosine, FEW_STEPS) / (4.0 * PI);
                left *= loss;
                from = to;
            }
            if hits {
                let (_, cosine) = self.along(radius, up, way, sun, up * sun);
                let light = self.arrives(self.planet_radius + 1.0, cosine, FEW_STEPS);
                second += left * ground * light * (cosine.max(0.0) / PI);
            }
        }
        let each = 1.0 / DIRECTIONS as f32;
        (second * each) / (Vec3::ONE - again * each).max(Vec3::splat(0.05))
    }

    /// The radiance of the sky as a part of what the sun gives above the air: up to the end of the air.
    fn radiance(&self, radius: f32, up: f32, sun: f32, between: f32, around: Vec3) -> Vec3 {
        let (way, _) = self.way(radius, up);
        let [molecules, dust] = phases(between, self.mie_anisotropy);
        let (mut left, mut light) = (Vec3::ONE, Vec3::ZERO);
        let mut from = 0.0f32;
        for step in 1..=VIEW_STEPS {
            let part = step as f32 / VIEW_STEPS as f32;
            let to = way * part * part;
            let (height, cosine) = self.along(radius, up, (from + to) * 0.5, sun, between);
            let air = self.air(height);
            let loss = exp(-air.lost * (to - from));
            let once = self.arrives(self.radius(height), cosine, FEW_STEPS)
                * (air.rayleigh * molecules + Vec3::splat(air.mie * dust));
            let source = once + around * (air.rayleigh + Vec3::splat(air.mie));
            light += left * source * (Vec3::ONE - loss) / air.lost.max(Vec3::splat(1.0e-12));
            left *= loss;
            from = to;
        }
        light
    }

    /// The height of a y coordinate of the world above the sea, in the air.
    pub(crate) fn height(&self, y: f64) -> f32 {
        ((y - self.sea_level) as f32).clamp(1.0, (self.thickness - 1.0).max(1.0))
    }

    /// The nearest of the heights that the sky is made for: 32 for each doubling, less than a pixel of the
    /// horizon apart. A camera that moves on level ground does not make the sky again.
    pub(crate) fn step(height: f32) -> f32 {
        scalar::exp2((scalar::log2(height.max(1.0)) * 32.0).round() / 32.0)
    }

    /// The light of the scene at `height`: the sun as it arrives, and two colors that the sky has at its
    /// zenith and its horizon, so that everything that reads those has the light of this sky.
    pub(crate) fn daylight(
        &self,
        environment: &Environment,
        sun: Option<&DirectionalLight>,
        height: f32,
    ) -> Daylight {
        let mut out = Daylight {
            environment: *environment,
            sun: sun.copied(),
            around: vec(self.night),
        };
        let night = vec(self.night);
        let (mut zenith, mut horizon) = (night, night);
        if let Some(sun) = sun {
            let to_sun = -sun.direction.normalize_or(Vec3::NEG_Y);
            let all = vec(sun.color.scaled(sun.illuminance));
            let radius = self.radius(height);
            let around = self.around(radius, to_sun.y, vec(self.ground(environment)));
            // Four sides, high and low.
            let mean = |up: f32| {
                let flat = scalar::sqrt(1.0 - up * up);
                let side = scalar::sqrt((1.0 - to_sun.y * to_sun.y).max(0.0)) * flat;
                let turns = [-0.92f32, -0.38, 0.38, 0.92];
                let sum = turns.iter().fold(Vec3::ZERO, |sum, turn| {
                    let between = up * to_sun.y + side * turn;
                    sum + self.radiance(radius, up, to_sun.y, between, around)
                });
                sum * 0.25 * all
            };
            let (high, low) = (mean(0.8), mean(0.12));
            // The two colors whose gradient, the root of the cosine, goes through both.
            zenith += (high * 1.194 - low * 0.194).max(Vec3::ZERO);
            horizon += (low * 1.632 - high * 0.632).max(Vec3::ZERO);
            out.around += around * all;
            if let Some(out) = &mut out.sun {
                (out.color, out.illuminance) =
                    split(self.arrives(radius, to_sun.y, LIGHT_STEPS) * all);
            }
        }
        out.environment.sky.zenith = rgb(zenith);
        out.environment.sky.horizon = rgb(horizon);
        // What is below an image is in the image.
        if !matches!(environment.surroundings, Surroundings::Image(_)) {
            out.environment.ground = Some(self.ground(environment));
        }
        out
    }

    /// The color of the planet.
    #[allow(clippy::unused_self)] // It belongs to it.
    pub(crate) fn ground(&self, environment: &Environment) -> LinearRgba {
        environment.ground.unwrap_or(LinearRgba::rgb(0.1, 0.1, 0.1))
    }

    /// Adds the light of the Moon in the air to that of the Sun; the brighter one of the two as they arrive is the
    /// directional light. Where the Sun is brighter it has gone down to a third of a lux, below a sky of
    /// hundreds, so nobody sees them change places (DECISIONS.md #196).
    pub(crate) fn with_moon(
        &self,
        day: &mut Daylight,
        environment: &Environment,
        moon: &DirectionalLight,
        height: f32,
    ) {
        let night = self.daylight(environment, Some(moon), height);
        // What is there without both is in each.
        let add =
            |a: LinearRgba, b: LinearRgba| rgb(vec(a) + (vec(b) - vec(self.night)).max(Vec3::ZERO));
        let (sky, other) = (&mut day.environment.sky, &night.environment.sky);
        sky.zenith = add(sky.zenith, other.zenith);
        sky.horizon = add(sky.horizon, other.horizon);
        day.around += night.around - vec(self.night);
        day.sun = brighter(day.sun, night.sun);
    }

    /// The air around a camera at `height`, for the way to what it sees.
    pub(crate) fn aerial(&self, daylight: &Daylight, height: f32) -> Option<Aerial> {
        if self.aerial_perspective <= 0.0 {
            return None;
        }
        let much = self.aerial_perspective;
        let thin = scalar::exp(-height / self.rayleigh_height) * much;
        let dust = scalar::exp(-height / self.mie_height) * much;
        let [r, g, b] = (vec(self.rayleigh) * thin).to_array();
        let around = daylight.around;
        Some(Aerial {
            rayleigh: [r, g, b, 1.0 / self.rayleigh_height],
            mie: [
                self.mie * dust,
                (self.mie + self.mie_absorption) * dust,
                1.0 / self.mie_height,
                self.mie_anisotropy,
            ],
            around: [around.x, around.y, around.z],
        })
    }

    /// The mean light of the sky on a level ground and that of the sun there, times its color: what the
    /// planet looks like from above.
    pub(crate) fn below(&self, daylight: &Daylight) -> LinearRgba {
        let sky = mean_of_sky(&daylight.environment.sky);
        let sun = ground_light(daylight.sun.as_ref());
        let color = self.ground(&daylight.environment);
        LinearRgba::rgb(
            color.r * (sky.r + sun.r),
            color.g * (sky.g + sun.g),
            color.b * (sky.b + sun.b),
        )
    }
}

/// A light as its color, with 1 for the largest part, and how much it is.
fn split(light: Vec3) -> (LinearRgba, f32) {
    let most = light.max_element();
    if most > 0.0 {
        (rgb(light / most), most)
    } else {
        (LinearRgba::WHITE, 0.0)
    }
}

/// The few steps, as the sun moves in every frame, find what many find.
#[test]
fn few_steps_are_enough() {
    let air = Atmosphere::default();
    let radius = air.radius(100.0);
    let mut worst = 0.0f32;
    for sun in [0.95f32, 0.6, 0.2, 0.05, -0.02] {
        let around = air.around(radius, sun, Vec3::splat(0.1));
        for (up, turn) in [(0.8f32, 0.92f32), (0.8, -0.38), (0.12, 0.38), (0.12, -0.92)] {
            let between =
                up * sun + scalar::sqrt(1.0 - up * up) * scalar::sqrt(1.0 - sun * sun) * turn;
            let [molecules, dust] = phases(between, air.mie_anisotropy);
            let (mut light, mut left) = (Vec3::ZERO, Vec3::ONE);
            let (way, _) = air.way(radius, up);
            let each = way / 1000.0;
            for step in 0..1000 {
                let at = (step as f32 + 0.5) * each;
                let (height, cosine) = air.along(radius, up, at, sun, between);
                let here = air.air(height);
                let once = here.rayleigh * molecules + Vec3::splat(here.mie * dust);
                let more = around * (here.rayleigh + Vec3::splat(here.mie));
                let half = exp(-here.lost * each * 0.5);
                light += left
                    * half
                    * (once * air.arrives(air.radius(height), cosine, 200) + more)
                    * each;
                left *= half * half;
            }
            let found = air.radiance(radius, up, sun, between, around);
            worst = worst.max(((found - light) / light).abs().max_element());
        }
    }
    assert!(worst < 0.06, "{worst}");
}
