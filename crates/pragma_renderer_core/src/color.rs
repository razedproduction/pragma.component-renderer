//! Colors and the large-world transform.

use pragma_math::{DMat4, DVec3, Mat4, Quat, Vec3};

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

fn srgb_to_linear(value: u8) -> f32 {
    let c = f32::from(value) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        pragma_math::scalar::pow((c + 0.055) / 1.055, 2.4)
    }
}

/// The transform of a positioned object in a large world (DECISIONS.md #29): an `f64`
/// translation with an `f32` rotation and scale. Every frame the renderer makes it relative to
/// the camera in `f64` and uploads `f32`, so precision is highest where the camera is.
///
/// The layout is the one `pragma_math` adopts as `LargeTransform` in its M3; until the renderer
/// pins that version, this type stands in for it with the same fields and meaning.
///
/// ```
/// use pragma_renderer_core::LargeTransform;
/// use pragma_renderer_core::pragma_math::{DVec3, Vec3};
///
/// // Ten thousand kilometres from the origin, one millimetre in front of the camera.
/// let far = LargeTransform::from_translation(DVec3::new(1.0e7, 0.0, -0.001));
/// let local = far.relative_to(DVec3::new(1.0e7, 0.0, 0.0));
/// let p = local.transform_point3(Vec3::ZERO);
/// assert!((p.z + 0.001).abs() < 1e-9);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LargeTransform {
    /// The position, in metres.
    pub translation: DVec3,
    /// The orientation; normalized.
    pub rotation: Quat,
    /// The scale along the object's own axes.
    pub scale: Vec3,
}

impl Default for LargeTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl LargeTransform {
    /// No translation, rotation or scale.
    pub const IDENTITY: Self = Self {
        translation: DVec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    /// A translation only.
    #[must_use]
    pub const fn from_translation(translation: DVec3) -> Self {
        Self {
            translation,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }

    /// The transform with `rotation`.
    #[must_use]
    pub const fn with_rotation(mut self, rotation: Quat) -> Self {
        self.rotation = rotation;
        self
    }

    /// The transform with `scale`.
    #[must_use]
    pub const fn with_scale(mut self, scale: Vec3) -> Self {
        self.scale = scale;
        self
    }

    /// The `f32` matrix of this transform with `origin` subtracted, computed in `f64`.
    #[must_use]
    pub fn relative_to(self, origin: DVec3) -> Mat4 {
        let offset = self.translation - origin;
        let matrix = DMat4::from_scale_rotation_translation(
            self.scale.as_dvec3(),
            self.rotation.as_dquat(),
            offset,
        );
        matrix.as_mat4()
    }

    /// Whether every component is finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.translation.is_finite() && self.rotation.is_finite() && self.scale.is_finite()
    }
}
