//! Star catalogues (DECISIONS.md #193): what is in one, the file that a program gives, and a pattern from a
//! seed for who has none.

use pragma_renderer_core::pragma_math::{DVec3, Vec3, scalar};
use pragma_renderer_core::{ByteWriter, ImageData, ImageFormat, LinearRgba, RenderError};

const PI: f64 = std::f64::consts::PI;
/// The first bytes of a file.
const MAGIC: [u8; 8] = *b"PRGSTAR1";
const HEADER: usize = 12;
const RECORD: usize = 12;
/// The light of a star of magnitude 0, above the air, in lux.
const ZERO: f64 = 2.54e-6;
/// The stars of a generated catalogue, down to the magnitude that an eye sees in a dark place.
const GENERATED: u32 = 9_000;
const FAINTEST: f64 = 6.5;
/// Texels of a generated Milky Way.
const MAP: (u32, u32) = (1_024, 512);

/// A star of a [`StarCatalogue`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Star {
    /// Right ascension at J2000.0, in degrees, 15 for each hour.
    pub right_ascension: f64,
    /// Declination at J2000.0, in degrees.
    pub declination: f64,
    /// Visual magnitude: 0 for Vega, 6.5 for the faintest that an eye can see, less than 0 for the brightest.
    pub magnitude: f32,
    /// The color index B-V: -0.3 for blue stars, 0.65 for one like the Sun, 1.8 for red ones.
    pub color_index: f32,
}

impl Star {
    /// Towards the star, in the axes of the catalogue: x to right ascension 0, z to the north.
    #[must_use]
    pub fn direction(&self) -> Vec3 {
        let (s, c) = scalar::sin_cos(scalar::to_radians(self.right_ascension));
        let (up, flat) = scalar::sin_cos(scalar::to_radians(self.declination));
        DVec3::new(flat * c, flat * s, up).as_vec3()
    }

    /// Its light above the air, in lux.
    #[must_use]
    pub fn illuminance(&self) -> f32 {
        (ZERO * scalar::pow(10.0, f64::from(self.magnitude) * -0.4)) as f32
    }

    /// Its color, with the luminance 1: that of a glowing body as hot as its color index says (Ballesteros,
    /// "New insights into black bodies", 2012).
    #[must_use]
    pub fn color(&self) -> LinearRgba {
        let index = 0.92 * self.color_index.clamp(-0.4, 4.0);
        LinearRgba::black_body(4_600.0 * (1.0 / (index + 1.7) + 1.0 / (index + 0.62)))
    }

    /// Whether all of it makes sense.
    fn is_valid(&self) -> bool {
        (0.0..=360.0).contains(&self.right_ascension)
            && (-90.0..=90.0).contains(&self.declination)
            && (-30.0..=30.0).contains(&self.magnitude)
            && (-10.0..=30.0).contains(&self.color_index)
    }
}

/// The stars of a sky, for [`Scene3dCommands::set_stars`](crate::Scene3dCommands::set_stars): those of the
/// Earth from a file, those of another planet, or a pattern from a seed.
///
/// The file has the eight letters `PRGSTAR1`, the number of stars as `u32`, and for each star 12 bytes, all of
/// it little endian: the right ascension as `u32` in parts of 2³² of a whole turn, the declination as `i32` in
/// parts of 2³¹ of a quarter turn, the magnitude and B-V as `i16` in thousandths.
///
/// ```
/// use pragma_renderer_3d::{Star, StarCatalogue};
///
/// let sirius = Star {
///     right_ascension: 101.287,
///     declination: -16.716,
///     magnitude: -1.46,
///     color_index: 0.0,
/// };
/// let file = StarCatalogue::new(vec![sirius])?.to_bytes();
/// assert_eq!(file.len(), 24);
/// let read = StarCatalogue::from_bytes(&file)?;
/// assert!((read.stars()[0].declination - sirius.declination).abs() < 1e-6);
/// // Nine thousand stars that nobody has seen.
/// assert_eq!(StarCatalogue::generated(7).stars().len(), 9_000);
/// # Ok::<(), pragma_renderer_core::RenderError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StarCatalogue {
    /// The brightest first.
    stars: Vec<Star>,
}

impl StarCatalogue {
    /// The most stars of a catalogue.
    pub const MAX_STARS: usize = 65_536;

    /// A catalogue of these stars, in any order.
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`] for more than [`MAX_STARS`](Self::MAX_STARS), or for a star with a number that is
    /// not finite or out of its range.
    pub fn new(mut stars: Vec<Star>) -> Result<Self, RenderError> {
        if stars.len() > Self::MAX_STARS {
            return Err(refused("more than 65536 stars"));
        }
        if !stars.iter().all(Star::is_valid) {
            return Err(refused("a number of a star is not finite or out of range"));
        }
        // The same order for the same stars.
        stars.sort_by(|a, b| {
            let all = |s: &Star| (s.right_ascension, s.declination, s.color_index);
            let (a_rest, b_rest) = (all(a), all(b));
            a.magnitude
                .total_cmp(&b.magnitude)
                .then(a_rest.0.total_cmp(&b_rest.0))
                .then(a_rest.1.total_cmp(&b_rest.1))
                .then(a_rest.2.total_cmp(&b_rest.2))
        });
        Ok(Self { stars })
    }

    /// Reads a file.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new), and if it is no such file or its length is not that of its stars. Nothing is
    /// allocated before its length is known to be right.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RenderError> {
        let Some((header, records)) = bytes.split_at_checked(HEADER) else {
            return Err(refused("shorter than its header"));
        };
        let (magic, count) = header.split_at_checked(MAGIC.len()).unwrap_or_default();
        if magic != MAGIC {
            return Err(refused("it does not begin with PRGSTAR1"));
        }
        let count = count.try_into().map_or(0, u32::from_le_bytes) as usize;
        if count > Self::MAX_STARS {
            return Err(refused("more than 65536 stars"));
        }
        if count.checked_mul(RECORD) != Some(records.len()) {
            return Err(refused("its length is not that of its stars"));
        }
        let mut stars = Vec::new();
        stars
            .try_reserve_exact(count)
            .map_err(|_| RenderError::out_of_memory(records.len()))?;
        let (records, _) = records.as_chunks::<RECORD>();
        stars.extend(records.iter().map(|record| {
            let [a, b, c, d, e, f, g, h, i, j, k, l] = *record;
            let turn = f64::from(u32::from_le_bytes([a, b, c, d])) / 4_294_967_296.0;
            let up = f64::from(i32::from_le_bytes([e, f, g, h])) / 2_147_483_648.0;
            Star {
                right_ascension: turn * 360.0,
                declination: up * 90.0,
                magnitude: f32::from(i16::from_le_bytes([i, j])) / 1_000.0,
                color_index: f32::from(i16::from_le_bytes([k, l])) / 1_000.0,
            }
        }));
        Self::new(stars)
    }

    /// The file with these stars.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            self.stars
                .len()
                .saturating_mul(RECORD)
                .saturating_add(HEADER),
        );
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&(self.stars.len() as u32).to_le_bytes());
        for star in &self.stars {
            // The largest numbers wrap or stay: 360 degrees are 0.
            let turn = scalar::round(star.right_ascension / 360.0 * 4_294_967_296.0) as u64;
            let up = scalar::round(star.declination / 90.0 * 2_147_483_648.0) as i32;
            out.extend_from_slice(&((turn & 0xffff_ffff) as u32).to_le_bytes());
            out.extend_from_slice(&up.to_le_bytes());
            for number in [star.magnitude, star.color_index] {
                out.extend_from_slice(&(scalar::round(number * 1_000.0) as i16).to_le_bytes());
            }
        }
        out
    }

    /// The stars, the brightest first.
    #[must_use]
    pub fn stars(&self) -> &[Star] {
        &self.stars
    }

    /// Nine thousand stars that are nowhere: as many of each brightness as the sky of the Earth has, and more of the
    /// faint ones near the band of [`generated_milky_way`]. The same seed gives the same stars everywhere.
    #[must_use]
    pub fn generated(seed: u64) -> Self {
        let mut random = Random(seed ^ 0x5374_6172);
        let stars = (1..=GENERATED).map(|at| {
            // Three times as many for each magnitude, as in the sky.
            let magnitude = FAINTEST + scalar::log10(f64::from(at) / f64::from(GENERATED)) / 0.505;
            let (turn, mut up) = (random.next() * 2.0 * PI, random.next() * 2.0 - 1.0);
            if at > 200 && random.next() < 0.4 {
                // Nearer to the band.
                up *= up.abs();
            }
            let flat = scalar::sqrt((1.0 - up * up).max(0.0));
            let (s, c) = scalar::sin_cos(turn);
            let d = from_galaxy(DVec3::new(flat * c, flat * s, up));
            let right_ascension = scalar::to_degrees(scalar::atan2(d.y, d.x));
            // White ones and orange ones, and few in between.
            let (kind, wide) = (random.next(), random.next() + random.next() - 1.0);
            let color_index = if kind < 0.55 { 0.1 } else { 1.1 } + 0.4 * wide;
            Star {
                right_ascension: scalar::rem_euclid(right_ascension, 360.0),
                declination: scalar::to_degrees(scalar::asin(d.z.clamp(-1.0, 1.0))),
                magnitude: magnitude as f32,
                color_index: color_index as f32,
            }
        });
        // They come in order.
        Self {
            stars: stars.collect(),
        }
    }

    /// How many are at least as bright, in lux.
    pub(crate) fn brighter_than(&self, illuminance: f32) -> usize {
        self.stars
            .partition_point(|star| star.illuminance() >= illuminance)
    }

    /// `Star` of `stars.slang` for each: 16 bytes.
    pub(crate) fn packed(&self) -> Result<Vec<u8>, RenderError> {
        let size = self.stars.len().saturating_mul(16);
        let mut out = Vec::new();
        out.try_reserve_exact(size)
            .map_err(|_| RenderError::out_of_memory(size))?;
        out.resize(size, 0);
        let mut w = ByteWriter::new(&mut out);
        for star in &self.stars {
            let d = star.direction();
            // An octahedron laid flat: two numbers for a direction.
            let sum = d.x.abs() + d.y.abs() + d.z.abs();
            let (x, y) = (d.x / sum, d.y / sum);
            let fold = |a: f32, b: f32| (1.0 - b.abs()) * if a < 0.0 { -1.0 } else { 1.0 };
            let [x, y] = if d.z < 0.0 {
                [fold(x, y), fold(y, x)]
            } else {
                [x, y]
            };
            w.f32s(&[x, y, star.illuminance()]);
            let color = star.color();
            let byte = |c: f32| (c * 64.0 + 0.5).clamp(0.0, 255.0) as u32;
            w.u32(byte(color.r) | byte(color.g) << 8 | byte(color.b) << 16);
        }
        Ok(out)
    }
}

fn refused(reason: &'static str) -> RenderError {
    RenderError::invalid("star catalogue", reason)
}

/// SplitMix64 (Steele, Lea and Flood 2014).
struct Random(u64);

impl Random {
    /// From 0 to less than 1.
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = self.0;
        let z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / 9_007_199_254_740_992.0
    }
}

/// The axes of the galaxy in those of a catalogue: to its middle, along its turn, to its north pole.
const GALAXY: [DVec3; 3] = [
    DVec3::new(-0.054_875_560, -0.873_437_091, -0.483_835_015),
    DVec3::new(0.494_109_428, -0.444_829_630, 0.746_982_245),
    DVec3::new(-0.867_666_149, -0.198_076_373, 0.455_983_776),
];

fn from_galaxy(v: DVec3) -> DVec3 {
    let [x, y, z] = GALAXY;
    x * v.x + y * v.y + z * v.z
}

/// A map of a Milky Way that is nowhere, for [`MilkyWay`](crate::MilkyWay): a band with a bright middle, clouds and dark lanes,
/// where the one of the Earth is. 1024 by 512 texels of 8 bytes; 1 is about its brightest place. It takes some
/// tens of milliseconds, so make it when a world is loaded. The same seed gives the same map everywhere.
///
/// # Errors
///
/// [`RenderError`] if there is no memory for it.
pub fn generated_milky_way(seed: u64) -> Result<ImageData, RenderError> {
    let (width, height) = MAP;
    let size = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(8);
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| RenderError::out_of_memory(size))?;
    let columns: Vec<_> = (0..width)
        .map(|x| {
            // The middle has right ascension 0, and it grows to the left.
            let turn = PI - (f64::from(x) + 0.5) / f64::from(width) * 2.0 * PI;
            scalar::sin_cos(turn)
        })
        .collect();
    for y in 0..height {
        let down = (f64::from(y) + 0.5) / f64::from(height) * PI;
        let (flat, up) = scalar::sin_cos(down);
        for (s, c) in &columns {
            let light = milky_way(DVec3::new(flat * c, flat * s, up), seed);
            for value in [light.x, light.y, light.z, 1.0] {
                bytes.extend_from_slice(&half(value as f32).to_le_bytes());
            }
        }
    }
    Ok(ImageData::new(
        ImageFormat::Rgba16Float,
        width,
        height,
        bytes,
    )?)
}

/// The light of a generated Milky Way in a direction of a catalogue.
fn milky_way(d: DVec3, seed: u64) -> DVec3 {
    let [x, y, z] = GALAXY.map(|axis| axis.dot(d));
    let clouds = noise(DVec3::new(x, y, z) * 5.0, seed, 5);
    let lanes = noise(DVec3::new(x, y, z * 2.5) * 4.0, seed ^ 0x6475_7374, 5);
    // From the middle to the other side.
    let middle = scalar::exp((x - 1.0) * 2.2);
    let wide = 0.09 + 0.11 * middle;
    let off = z + 0.05 * (clouds - 0.5);
    let band = scalar::exp(-(off * off) / (wide * wide));
    let halo = 0.05 * scalar::exp(-z.abs() * 4.0);
    let light = band * (0.22 + 0.78 * middle) * (0.35 + 1.1 * clouds) + halo;
    let near = scalar::exp(-(off * off) / 0.004);
    let dust = near * scalar::smoothstep(0.42, 0.66, lanes);
    // Dust takes blue light first.
    let left = |k: f64| scalar::exp(-k * dust);
    let warm = 0.25 * middle * band;
    DVec3::new(
        light * (0.95 + warm) * left(1.6),
        light * left(2.0),
        light * (1.12 - warm) * left(2.6),
    )
}

/// Smooth noise around 0.5, each time twice as fine and half as much.
fn noise(at: DVec3, seed: u64, times: u32) -> f64 {
    let (mut sum, mut whole, mut part, mut at) = (0.0, 0.0, 1.0, at);
    for step in 0..times {
        sum += part * lattice(at, seed.wrapping_add(u64::from(step)));
        whole += part;
        part *= 0.55;
        at *= 2.03;
    }
    sum / whole
}

fn lattice(at: DVec3, seed: u64) -> f64 {
    let floor = DVec3::new(
        scalar::floor(at.x),
        scalar::floor(at.y),
        scalar::floor(at.z),
    );
    let part = at - floor;
    let ease = |t: f64| t * t * (3.0 - 2.0 * t);
    let (x, y, z) = (ease(part.x), ease(part.y), ease(part.z));
    let value = |dx: f64, dy: f64, dz: f64| {
        let word = |c: f64| c as i64 as u64;
        let mixed = word(floor.x + dx).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ word(floor.y + dy).wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
            ^ word(floor.z + dz).wrapping_mul(0x1656_67b1_9e37_79f9);
        Random(mixed ^ seed).next()
    };
    let along = |dy, dz| scalar::lerp(value(0.0, dy, dz), value(1.0, dy, dz), x);
    let across = |dz| scalar::lerp(along(0.0, dz), along(1.0, dz), y);
    scalar::lerp(across(0.0), across(1.0), z)
}

/// The nearest half float of a number from 0 to 65504.
fn half(value: f32) -> u16 {
    let value = value.clamp(0.0, 65_504.0);
    if value < 6.103_515_6e-5 {
        // In steps of 2^-24.
        return scalar::round(value * 16_777_216.0) as u16;
    }
    let bits = value.to_bits().saturating_add(0x0fff);
    // The exponent has another middle, and 13 bits go.
    ((bits >> 13).saturating_sub(112 << 10) & 0x7fff) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_read_as_it_was_written() {
        let made = StarCatalogue::generated(3);
        let bytes = made.to_bytes();
        let read = StarCatalogue::from_bytes(&bytes).unwrap();
        assert_eq!(read.stars().len(), made.stars().len());
        // Of the faint ones many have one magnitude in the file.
        for (a, b) in read.stars().iter().zip(made.stars()).take(100) {
            assert!(a.direction().dot(b.direction()) > 0.999_999);
            assert!((a.magnitude - b.magnitude).abs() <= 0.000_6);
            assert!((a.color_index - b.color_index).abs() <= 0.000_6);
        }
        assert_eq!(StarCatalogue::from_bytes(&read.to_bytes()).unwrap(), read);
        let edge = Star {
            right_ascension: 360.0,
            declination: 90.0,
            ..Star::default()
        };
        let edge = StarCatalogue::new(vec![edge]).unwrap().to_bytes();
        let read = StarCatalogue::from_bytes(&edge).unwrap();
        assert!((read.stars()[0].declination - 90.0).abs() < 1e-6);
    }

    /// What `tools/stars.py` writes for Sirius and Polaris.
    #[test]
    fn the_file_of_the_tool_is_read() {
        let mut file = MAGIC.to_vec();
        file.extend(2u32.to_le_bytes());
        file.extend(
            [
                [53, 192, 6, 72, 133, 217, 57, 232, 76, 250, 0, 0],
                [201, 107, 253, 26, 93, 23, 244, 126, 228, 7, 88, 2],
            ]
            .as_flattened(),
        );
        let read = StarCatalogue::from_bytes(&file).unwrap();
        let [sirius, polaris] = read.stars() else {
            panic!("not two");
        };
        assert!((sirius.right_ascension - 101.2871).abs() < 1e-3);
        assert!((sirius.declination + 16.7161).abs() < 1e-3);
        assert_eq!((sirius.magnitude, sirius.color_index), (-1.46, 0.0));
        assert!((polaris.declination - 89.2642).abs() < 1e-3);
        assert_eq!((polaris.magnitude, polaris.color_index), (2.02, 0.6));
    }

    #[test]
    fn bad_files_are_refused() {
        let good = StarCatalogue::new(vec![Star::default(); 3])
            .unwrap()
            .to_bytes();
        for cut in 0..good.len() {
            assert!(StarCatalogue::from_bytes(&good[..cut]).is_err(), "{cut}");
        }
        let mut long = good.clone();
        long.push(0);
        assert!(StarCatalogue::from_bytes(&long).is_err());
        let mut other = good.clone();
        other[0] = b'Q';
        assert!(StarCatalogue::from_bytes(&other).is_err());
        // A count that nothing is behind, and one that is too large even with all of it.
        let mut many = good.clone();
        many[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(StarCatalogue::from_bytes(&many).is_err());
        let count = StarCatalogue::MAX_STARS + 1;
        let mut whole = good[..8].to_vec();
        whole.extend_from_slice(&(count as u32).to_le_bytes());
        whole.resize(HEADER + count * RECORD, 0);
        assert!(StarCatalogue::from_bytes(&whole).is_err());
        assert!(StarCatalogue::new(vec![Star::default(); count]).is_err());
        // Magnitude 32.767.
        let mut faint = good;
        faint[HEADER + 8..HEADER + 10].copy_from_slice(&i16::MAX.to_le_bytes());
        assert!(StarCatalogue::from_bytes(&faint).is_err());
        for bad in [f64::NAN, f64::INFINITY, 400.0, -1.0] {
            let star = Star {
                right_ascension: bad,
                ..Star::default()
            };
            assert!(StarCatalogue::new(vec![star]).is_err());
        }
    }

    proptest::proptest! {
        #[test]
        fn no_bytes_break_the_reader(tail in proptest::collection::vec(proptest::num::u8::ANY, 0..200)) {
            let _ = StarCatalogue::from_bytes(&tail);
            let mut file = MAGIC.to_vec();
            file.extend(((tail.len() / RECORD) as u32).to_le_bytes());
            file.extend(tail.as_chunks::<RECORD>().0.as_flattened());
            if let Ok(read) = StarCatalogue::from_bytes(&file) {
                proptest::prop_assert!(read.stars().iter().all(|s| s.direction().is_finite()));
                proptest::prop_assert!(read.packed().is_ok());
            }
        }
    }

    /// The Sun as a star has the light of the Sun, and the colors go from blue to red.
    #[test]
    fn stars_have_the_light_of_their_magnitude() {
        let of = |magnitude, color_index| Star {
            magnitude,
            color_index,
            ..Star::default()
        };
        let sun = of(-26.74, 0.65).illuminance();
        assert!((sun / 128_000.0 - 1.0).abs() < 0.03, "{sun}");
        // The full Moon.
        assert!((of(-12.74, 0.9).illuminance() - 0.32).abs() < 0.01);
        assert!((of(1.0, 0.0).illuminance() / of(6.0, 0.0).illuminance() - 100.0).abs() < 0.01);
        let (rigel, betelgeuse) = (of(0.1, -0.03).color(), of(0.4, 1.85).color());
        assert!(rigel.b > rigel.r && betelgeuse.r > 2.0 * betelgeuse.b);
        assert!(betelgeuse.r < 3.98, "more than a packed color has");
    }

    /// As many of each magnitude as an eye sees: 15 to the first, 9000 in all.
    #[test]
    fn the_generated_sky_is_like_the_real_one() {
        let made = StarCatalogue::generated(0);
        let to = |m: f32| made.stars().iter().filter(|s| s.magnitude < m).count();
        assert_eq!((to(6.6), to(1.0)), (9_000, 15));
        assert!((420..620).contains(&to(4.0)), "{}", to(4.0));
        assert!(made.stars().iter().all(Star::is_valid));
        assert!(made.stars().is_sorted_by(|a, b| a.magnitude <= b.magnitude));
        assert_eq!(made, StarCatalogue::generated(0));
        assert_ne!(made, StarCatalogue::generated(1));
        // Not more on one side than on the other by much.
        let north = made.stars().iter().filter(|s| s.declination > 0.0).count();
        assert!((4_000..5_000).contains(&north), "{north}");
        let bright = made.brighter_than(
            Star {
                magnitude: 4.0,
                ..Star::default()
            }
            .illuminance(),
        );
        assert!(bright.abs_diff(to(4.0)) <= 1);
    }

    #[test]
    fn a_milky_way_is_a_band() {
        let light = |at: DVec3| milky_way(at, 0).y;
        let [middle, along, pole] = GALAXY;
        for axis in GALAXY {
            assert!((axis.length() - 1.0).abs() < 1e-6);
        }
        assert!(middle.cross(along).distance(pole) < 1e-6);
        // Around it the band is brighter than the poles, wherever clouds and dust are.
        let mean = |up: f64| {
            let flat = (1.0 - up * up).sqrt();
            let turn = |i: u32| f64::from(i) / 64.0 * 2.0 * PI;
            let at = |i| from_galaxy(DVec3::new(flat * turn(i).cos(), flat * turn(i).sin(), up));
            (0..64).map(|i| light(at(i))).sum::<f64>() / 64.0
        };
        assert!(mean(0.05) > 8.0 * mean(0.9), "{} {}", mean(0.05), mean(0.9));
        for value in [
            0.0f32, 1.0e-7, 1.0e-5, 6.2e-5, 0.001, 0.333, 1.0, 1.7, 65_504.0,
        ] {
            let bits = u32::from(half(value));
            let (e, m) = (bits >> 10, (bits & 1023) as f32);
            let back = if e == 0 {
                m / 16_777_216.0
            } else {
                (1.0 + m / 1024.0) * 2f32.powi(e as i32 - 15)
            };
            assert!(
                (back - value).abs() <= value * 0.000_5 + 3.0e-8,
                "{value} {back}"
            );
        }
    }
}
