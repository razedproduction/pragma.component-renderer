//! Colors.

/// A color in linear light with alpha.
///
/// What the values mean depends on where the color is used and is stated there: emissive
/// surfaces and the sky are in nits (cd/m², DECISIONS.md #22), material base colors are
/// reflectances in 0..1, debug colors and [`Background::Color`](crate::ViewDesc) are
/// display-referred (shown as given, whatever the exposure).
///
/// ```
/// use pragma_renderer_core::LinearRgba;
///
/// let orange = LinearRgba::from_srgb8(255, 128, 0, 255);
/// assert!((orange.g - 0.2158605).abs() < 1e-6);
/// assert_eq!(LinearRgba::rgb(1.0, 0.5, 0.0).a, 1.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LinearRgba {
    /// Red.
    pub r: f32,
    /// Green.
    pub g: f32,
    /// Blue.
    pub b: f32,
    /// Alpha (coverage), 0..1.
    pub a: f32,
}

impl LinearRgba {
    /// Opaque black.
    pub const BLACK: Self = Self::rgb(0.0, 0.0, 0.0);
    /// Opaque white.
    pub const WHITE: Self = Self::rgb(1.0, 1.0, 1.0);
    /// Opaque red.
    pub const RED: Self = Self::rgb(1.0, 0.0, 0.0);
    /// Opaque green.
    pub const GREEN: Self = Self::rgb(0.0, 1.0, 0.0);
    /// Opaque blue.
    pub const BLUE: Self = Self::rgb(0.0, 0.0, 1.0);
    /// Opaque yellow.
    pub const YELLOW: Self = Self::rgb(1.0, 1.0, 0.0);
    /// Fully transparent black.
    pub const TRANSPARENT: Self = Self::new(0.0, 0.0, 0.0, 0.0);

    /// A color from its four components.
    #[must_use]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// An opaque color.
    #[must_use]
    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self::new(r, g, b, 1.0)
    }

    /// The color with every channel but alpha multiplied by `factor`.
    #[must_use]
    pub fn scaled(self, factor: f32) -> Self {
        Self::new(self.r * factor, self.g * factor, self.b * factor, self.a)
    }

    /// Decodes an 8-bit sRGB color (the way color pickers show it) into linear light.
    #[must_use]
    pub fn from_srgb8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::new(
            srgb_to_linear(r),
            srgb_to_linear(g),
            srgb_to_linear(b),
            f32::from(a) / 255.0,
        )
    }

    /// The light of a glowing body at a temperature in kelvins, for flames, filaments and lamps up to
    /// 5,000 K: a color for a light with the luminance 1 (DECISIONS.md #138).
    ///
    /// The locus of black bodies after Krystek, for 1,000 to 15,000 K; beyond them the nearest end
    /// counts, and for NaN the lower one. A light keeps its lumens or lux at every temperature, so a
    /// channel may be above 1. The renderer has no white balance: 2,700 K looks orange, 6,500 K white.
    ///
    /// ```
    /// use pragma_renderer_core::LinearRgba;
    ///
    /// let (candle, bulb) = (LinearRgba::black_body(1_850.0), LinearRgba::black_body(2_700.0));
    /// assert!(candle.r > bulb.r && bulb.r > bulb.g && bulb.g > bulb.b);
    /// assert!((candle.luminance() - 1.0).abs() < 1e-6);
    /// ```
    #[must_use]
    pub fn black_body(kelvin: f32) -> Self {
        // Krystek, "An algorithm to calculate correlated colour temperature", Color Research &
        // Application 10 (1985), in the CIE 1960 diagram.
        let t = clamped(kelvin, 1_000.0, 15_000.0);
        let u = (0.860_117_757 + (1.541_182_54e-4 + 1.286_412_12e-7 * t) * t)
            / (1.0 + (8.424_202_35e-4 + 7.081_451_63e-7 * t) * t);
        let v = (0.317_398_726 + (4.228_062_45e-5 + 4.204_816_91e-8 * t) * t)
            / (1.0 + (-2.897_418_16e-5 + 1.614_560_53e-7 * t) * t);
        let d = 2.0 * u - 8.0 * v + 4.0;
        Self::chromaticity(3.0 * u / d, 2.0 * v / d)
    }

    /// Daylight of a correlated color temperature in kelvins, for the Sun, the sky and lamps that are
    /// made like it: a color for a light with the luminance 1 (DECISIONS.md #138).
    ///
    /// The locus of the CIE illuminants D, for 4,000 to 25,000 K; beyond them as
    /// [`black_body`](Self::black_body). 6,504 K is D65, the white of the renderer; the Sun at noon
    /// has about 5,500 K.
    ///
    /// ```
    /// use pragma_renderer_core::LinearRgba;
    ///
    /// let white = LinearRgba::daylight(6_504.0);
    /// assert!((white.r - 1.0).abs() < 2e-3 && (white.b - 1.0).abs() < 2e-3);
    /// assert!(LinearRgba::daylight(12_000.0).b > 1.3);
    /// ```
    #[must_use]
    pub fn daylight(kelvin: f32) -> Self {
        // CIE 15, the method for illuminants D.
        let per = 1_000.0 / clamped(kelvin, 4_000.0, 25_000.0);
        let x = if per >= 1.0 / 7.0 {
            0.244_063 + (0.099_11 + (2.967_8 - 4.607_0 * per) * per) * per
        } else {
            0.237_040 + (0.247_48 + (1.901_8 - 2.006_4 * per) * per) * per
        };
        Self::chromaticity(x, (-3.0 * x + 2.870) * x - 0.275)
    }

    /// The color with the CIE 1931 chromaticity and the luminance 1. What the primaries cannot show
    /// loses its negative channels.
    fn chromaticity(x: f64, y: f64) -> Self {
        let (x, z) = (x / y, (1.0 - x - y) / y);
        // From XYZ to the primaries of sRGB (IEC 61966-2-1), with Y = 1.
        let r = 3.240_454_2 * x - 1.537_138_5 - 0.498_531_4 * z;
        let g = -0.969_266_0 * x + 1.876_010_8 + 0.041_556_0 * z;
        let b = 0.055_643_4 * x - 0.204_025_9 + 1.057_225_2 * z;
        let color = Self::rgb(r.max(0.0) as f32, g.max(0.0) as f32, b.max(0.0) as f32);
        color.scaled(1.0 / color.luminance())
    }

    /// The luminance: how bright the color is for the eye, in the unit of its channels. White has 1.
    #[must_use]
    pub fn luminance(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }

    /// The channels as an array.
    #[must_use]
    pub const fn to_array(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }

    /// Whether every channel is finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.r.is_finite() && self.g.is_finite() && self.b.is_finite() && self.a.is_finite()
    }
}

/// `value` in the range; its lower end for NaN.
fn clamped(value: f32, least: f32, most: f32) -> f64 {
    f64::from(value.max(least).min(most))
}

fn srgb_to_linear(value: u8) -> f32 {
    let c = f32::from(value) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        pragma_math::scalar::pow((c + 0.055) / 1.055, 2.4)
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// The CIE 1931 chromaticity of a color, with the matrix of sRGB the other way round.
    fn xy(c: LinearRgba) -> (f32, f32) {
        let x = 0.412_456_4 * c.r + 0.357_576_1 * c.g + 0.180_437_5 * c.b;
        let y = 0.212_672_9 * c.r + 0.715_152_2 * c.g + 0.072_175 * c.b;
        let z = 0.019_333_9 * c.r + 0.119_192 * c.g + 0.950_304_1 * c.b;
        (x / (x + y + z), y / (x + y + z))
    }

    #[track_caller]
    fn near(color: LinearRgba, (x, y): (f32, f32), within: f32) {
        let is = xy(color);
        let off = (is.0 - x).abs().max((is.1 - y).abs());
        assert!(off < within, "{is:?} instead of ({x}, {y})");
    }

    /// Published chromaticities. A, D50, D55, D65 and D75: CIE 15, as listed in
    /// <https://en.wikipedia.org/wiki/Standard_illuminant>.
    #[test]
    fn temperatures_have_their_published_colors() {
        near(LinearRgba::black_body(2_856.0), (0.447_58, 0.407_45), 5e-4);
        near(LinearRgba::daylight(5_003.0), (0.345_67, 0.358_50), 2e-4);
        near(LinearRgba::daylight(5_503.0), (0.332_42, 0.347_43), 2e-4);
        near(LinearRgba::daylight(6_504.0), (0.312_71, 0.329_02), 2e-4);
        near(LinearRgba::daylight(7_504.0), (0.299_02, 0.314_85), 2e-4);
        // Planck's law with c2 = 0.014388 m K, integrated over the CIE 1931 observer in steps of 1 nm.
        for (kelvin, planck) in [
            (2_000.0, (0.526_68, 0.413_30)),
            (2_700.0, (0.459_86, 0.410_60)),
            (4_000.0, (0.380_44, 0.376_75)),
            (6_500.0, (0.313_53, 0.323_63)),
            (10_000.0, (0.280_63, 0.288_29)),
            (15_000.0, (0.263_71, 0.267_28)),
        ] {
            near(LinearRgba::black_body(kelvin), planck, 5e-4);
        }
    }

    #[test]
    fn every_temperature_is_as_bright() {
        for i in 0..=600u16 {
            let kelvin = f32::from(i) * 50.0;
            for color in [LinearRgba::black_body(kelvin), LinearRgba::daylight(kelvin)] {
                assert!(
                    (color.luminance() - 1.0).abs() < 1e-6,
                    "{kelvin}: {color:?}"
                );
                assert!(color.r >= 0.0 && color.g >= 0.0 && color.b >= 0.0);
                assert_eq!(color.a, 1.0);
            }
        }
        // White as the lights have it by default.
        let white = LinearRgba::daylight(6_504.0);
        for channel in [white.r, white.g, white.b] {
            assert!((channel - 1.0).abs() < 2e-3, "{white:?}");
        }
        assert_eq!(LinearRgba::WHITE.luminance(), 1.0);
    }

    #[test]
    fn beyond_the_range_its_ends_count() {
        for bad in [f32::NAN, f32::NEG_INFINITY, -5.0, 0.0, 999.0] {
            assert_eq!(LinearRgba::black_body(bad), LinearRgba::black_body(1_000.0));
            assert_eq!(LinearRgba::daylight(bad), LinearRgba::daylight(4_000.0));
        }
        for hot in [f32::INFINITY, 1.0e9] {
            assert_eq!(
                LinearRgba::black_body(hot),
                LinearRgba::black_body(15_000.0)
            );
            assert_eq!(LinearRgba::daylight(hot), LinearRgba::daylight(25_000.0));
        }
        // The two parts of the daylight locus meet.
        near(
            LinearRgba::daylight(7_000.0),
            xy(LinearRgba::daylight(7_001.0)),
            1e-4,
        );
    }
}
