//! Sprites (DECISIONS.md #144 to #147).

use pragma_math::{DVec2, Vec2};
use pragma_renderer_core::{
    ImageData, ImageFormat, LinearRgba, SpatialFrameId, TextureId, define_id,
};

use crate::Layer;

define_id!(
    /// A sprite spawned with [`Scene2dCommands::spawn_sprite`](crate::Scene2dCommands::spawn_sprite).
    SpriteId,
    "sprite"
);

/// A rectangle of a texture in texels, from its upper left corner.
///
/// ```
/// use pragma_renderer_2d::TexelRect;
///
/// // The third picture in the second row of a sheet of 16 by 16 texels each.
/// let rect = TexelRect::new(2 * 16, 16, 16, 16);
/// assert_eq!(rect.width, 16);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TexelRect {
    /// The left edge.
    pub x: u16,
    /// The upper edge.
    pub y: u16,
    /// The width; a rectangle without one is not drawn.
    pub width: u16,
    /// The height; a rectangle without one is not drawn.
    pub height: u16,
}

impl TexelRect {
    /// A rectangle with its upper left corner at `(x, y)`.
    #[must_use]
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// How a sprite mixes with what is below it (DECISIONS.md #147): `c` is its color, texture times
/// [`Sprite::color`], `a` its alpha, all in linear light.
///
/// ```
/// use pragma_renderer_2d::pragma_renderer_core::LinearRgba;
/// use pragma_renderer_2d::pragma_renderer_core::pragma_math::Vec2;
/// use pragma_renderer_2d::{Sprite, SpriteBlend};
///
/// let flame = Sprite {
///     blend: SpriteBlend::Additive,
///     color: LinearRgba::rgb(1.0, 0.5, 0.1),
///     ..Sprite::new(None, Vec2::ONE)
/// };
/// # let _ = flame;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum SpriteBlend {
    /// `c·a + below·(1 − a)`.
    #[default]
    Alpha,
    /// `c·a + below`: light, fire.
    Additive,
    /// `below · (c·a + 1 − a)`: shadows, stains. White changes nothing. In the overlay of a pixel-perfect camera `below` is
    /// what the overlay itself has there, not what the target shows: its picture is made by itself. One with nothing of
    /// the overlay below it is not seen, and those before all others are named by a warning.
    Multiply,
    /// `c`, whatever the alpha: the cheapest, and what is behind a sprite that fills a 2D view is not
    /// drawn at all.
    Opaque,
}

/// What the color channels of a texture hold where it is transparent (DECISIONS.md #146).
///
/// ```
/// use pragma_renderer_2d::TextureAlpha;
///
/// // What image files have.
/// assert_eq!(TextureAlpha::default(), TextureAlpha::Straight);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum TextureAlpha {
    /// The plain color, as in most image files. Between a texel with a color and a transparent one the
    /// filter mixes both colors, so the transparent ones next to an edge need its color too, or the
    /// edge gets a dark seam; [`premultiply`] ends that.
    #[default]
    Straight,
    /// The color times alpha, in linear light.
    Premultiplied,
}

/// How a texture is read between its texels.
///
/// ```
/// use pragma_renderer_2d::pragma_renderer_core::pragma_math::Vec2;
/// use pragma_renderer_2d::{Sprite, SpriteFilter};
///
/// let pixel_art = Sprite {
///     filter: SpriteFilter::Nearest,
///     ..Sprite::new(None, Vec2::ONE)
/// };
/// # let _ = pixel_art;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum SpriteFilter {
    /// Smooth, with mip levels when the sprite is small.
    #[default]
    Linear,
    /// Hard-edged texels: pixel art. No mip levels.
    Nearest,
}

/// Where a sprite is in its spatial frame: in the plane at the height `z`, y up.
///
/// ```
/// use pragma_renderer_2d::SpriteTransform;
///
/// let place = SpriteTransform::at(3.0, 4.0).with_z(1.0).with_rotation(0.5);
/// assert_eq!(place.position.x, 3.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpriteTransform {
    /// Where its [pivot](Sprite::pivot) is.
    pub position: DVec2,
    /// The height over the plane: the order in layers with [`SpriteOrder::Z`](crate::SpriteOrder::Z),
    /// and the place in space for 3D cameras.
    pub z: f64,
    /// Radians, counterclockwise, around the pivot.
    pub rotation: f32,
    /// Factors for the width and the height, before the rotation; negative ones mirror it around the
    /// pivot.
    pub scale: Vec2,
}

impl SpriteTransform {
    pub(crate) fn is_finite(&self) -> bool {
        self.position.is_finite()
            && self.z.is_finite()
            && self.rotation.is_finite()
            && self.scale.is_finite()
    }

    /// A place without rotation, at height 0.
    #[must_use]
    pub const fn at(x: f64, y: f64) -> Self {
        Self {
            position: DVec2::new(x, y),
            z: 0.0,
            rotation: 0.0,
            scale: Vec2::ONE,
        }
    }

    /// The place at another height.
    #[must_use]
    pub const fn with_z(mut self, z: f64) -> Self {
        self.z = z;
        self
    }

    /// The place turned by `radians`, counterclockwise.
    #[must_use]
    pub const fn with_rotation(mut self, radians: f32) -> Self {
        self.rotation = radians;
        self
    }

    /// The place with another scale.
    #[must_use]
    pub const fn with_scale(mut self, scale: Vec2) -> Self {
        self.scale = scale;
        self
    }
}

impl Default for SpriteTransform {
    fn default() -> Self {
        Self::at(0.0, 0.0)
    }
}

/// A picture in a plane (DECISIONS.md #144, #145): a part of a texture, or a plain rectangle.
///
/// Spawn it with [`Scene2dCommands::spawn_sprite`](crate::Scene2dCommands::spawn_sprite), or draw it
/// for one frame with [`draw_sprite`](crate::Scene2dCommands::draw_sprite).
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{Layer, Sprite, SpriteTransform};
/// use pragma_renderer_core::LinearRgba;
///
/// // A red rectangle of 2 by 1 units that stands on its lower edge.
/// let sprite = Sprite {
///     transform: SpriteTransform::at(10.0, 0.0),
///     pivot: Vec2::new(0.5, 0.0),
///     color: LinearRgba::rgb(1.0, 0.0, 0.0),
///     layer: Layer(3),
///     ..Sprite::new(None, Vec2::new(2.0, 1.0))
/// };
/// assert!(sprite.visible);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sprite {
    /// The texture; a plain rectangle of [`color`](Self::color) when `None`. White until it is ready.
    pub texture: Option<TextureId>,
    /// The part of the texture; all of it when `None`.
    pub rect: Option<TexelRect>,
    /// How many texels around `rect` repeat its border, at least: 0 by default. More of them let a
    /// small sprite use coarser mip levels (DECISIONS.md #146). An atlas sets it.
    pub padding: u16,
    /// What the texture's colors are where it is transparent.
    pub alpha: TextureAlpha,
    /// How the texture is read.
    pub filter: SpriteFilter,
    /// Width and height in units, before the scale.
    pub size: Vec2,
    /// The point that [`transform`](Self::transform) places, from the lower left corner (0, 0) to the
    /// upper right one (1, 1). The middle by default.
    pub pivot: Vec2,
    /// Where it is.
    pub transform: SpriteTransform,
    /// Mirrored left to right, in place.
    pub flip_x: bool,
    /// Mirrored upside down, in place.
    pub flip_y: bool,
    /// Multiplies the texture: linear, straight alpha. More than 1 is brighter than the texture.
    pub color: LinearRgba,
    /// How it mixes with what is below.
    pub blend: SpriteBlend,
    /// The layer it is in.
    pub layer: Layer,
    /// Not lit where its layer is: drawn as it is. [`SpriteBlend::Additive`] and [`SpriteBlend::Multiply`] never
    /// are lit (DECISIONS.md #165).
    pub unlit: bool,
    /// How much it shines of itself where its layer is lit: its own color times this is added to what the
    /// light shows, or the [`emission_map`](Self::emission_map) times this. 0 by default.
    pub emission: f32,
    /// What it shines of itself, instead of its own color. Its place in this texture is that in
    /// [`texture`](Self::texture), of whatever size it is. Nothing until it is ready. Not for texts and shapes.
    pub emission_map: Option<TextureId>,
    /// Relief for the light: a linear texture, red to the right and green up, at the same place as in
    /// [`texture`](Self::texture). Blue is not read, so two channels are enough. Flat until it is ready. Not for
    /// texts and shapes.
    pub normal_map: Option<TextureId>,
    /// It stops the light of lamps with [`shadows`](crate::PointLight2d::shadows) where it covers at least half of
    /// what is below, in the world layers of a view: walls and people, not the floor. It does not darken itself.
    /// [`SpriteBlend::Additive`] and [`SpriteBlend::Multiply`] stop none. Off by default (DECISIONS.md #206).
    pub casts_shadow: bool,
    /// For layers with [`SpriteOrder::Y`](crate::SpriteOrder::Y): the point whose height in the world
    /// counts, in units from the pivot in the axes of the frame. The feet of a character, say.
    pub sort_point: Vec2,
    /// The spatial frame it moves with; the world when `None`. Not drawn while that does not exist.
    pub frame: Option<SpatialFrameId>,
    /// The stable id for [`Renderer::pick`](pragma_renderer_core::Renderer::pick), as
    /// `MeshInstance::object`. 0, the default, is not found, but hides what is below it from a pick.
    pub object: u64,
    /// Whether it is drawn.
    pub visible: bool,
}

impl Sprite {
    /// A sprite of `size` units with all of `texture`, or a white rectangle.
    #[must_use]
    pub const fn new(texture: Option<TextureId>, size: Vec2) -> Self {
        Self {
            texture,
            rect: None,
            padding: 0,
            alpha: TextureAlpha::Straight,
            filter: SpriteFilter::Linear,
            size,
            pivot: Vec2::new(0.5, 0.5),
            transform: SpriteTransform::at(0.0, 0.0),
            flip_x: false,
            flip_y: false,
            color: LinearRgba::WHITE,
            blend: SpriteBlend::Alpha,
            layer: Layer(0),
            unlit: false,
            emission: 0.0,
            emission_map: None,
            normal_map: None,
            casts_shadow: false,
            sort_point: Vec2::ZERO,
            frame: None,
            object: 0,
            visible: true,
        }
    }

    /// The sprite somewhere else.
    #[must_use]
    pub const fn with_transform(mut self, transform: SpriteTransform) -> Self {
        self.transform = transform;
        self
    }
}

impl Default for Sprite {
    /// A white square of one unit.
    fn default() -> Self {
        Self::new(None, Vec2::ONE)
    }
}

/// What was wrong with a call about sprites.
///
/// ```
/// use pragma_renderer_2d::{SpriteError, premultiply};
/// use pragma_renderer_core::{ImageData, ImageFormat};
///
/// let light = ImageData::new(ImageFormat::Rgba16Float, 1, 1, vec![0; 8])?;
/// assert_eq!(premultiply(&light), Err(SpriteError::UnsupportedImage));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SpriteError {
    /// [`premultiply`] takes 8-bit RGBA with one mip level.
    #[error("only an 8-bit RGBA image with one mip level can be premultiplied")]
    UnsupportedImage,
    /// A [`Polygon2d`](crate::Polygon2d) that none can be made of.
    #[error("not a polygon: {0}")]
    Polygon(&'static str),
    /// [`Tiles`](crate::Tiles) have a tile for each place, and at least one.
    #[error("a map of {expected} places was given {found} tiles")]
    TileCount {
        /// Columns times rows.
        expected: u64,
        /// How many there were.
        found: u64,
    },
}

/// `image` with its colors multiplied by alpha in linear light, for [`TextureAlpha::Premultiplied`]:
/// filtering it leaves no seams, whatever color its transparent texels had.
///
/// ```
/// use pragma_renderer_2d::premultiply;
/// use pragma_renderer_core::{ImageData, ImageFormat};
///
/// let image = ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![200, 100, 0, 128])?;
/// assert_eq!(premultiply(&image)?.bytes(), [100, 50, 0, 128]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// [`SpriteError::UnsupportedImage`] for formats other than `Rgba8Unorm` and `Rgba8UnormSrgb`, and for images
/// with mip levels of their own.
pub fn premultiply(image: &ImageData) -> Result<ImageData, SpriteError> {
    let srgb = match image.format() {
        ImageFormat::Rgba8Unorm => false,
        ImageFormat::Rgba8UnormSrgb => true,
        _ => return Err(SpriteError::UnsupportedImage),
    };
    if image.mip_levels() != 1 {
        return Err(SpriteError::UnsupportedImage);
    }
    let mut bytes = image.bytes().to_vec();
    for texel in bytes.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *texel;
        let share = f32::from(a) / 255.0;
        let channel = |c: u8| {
            let c = f32::from(c) / 255.0;
            let value = if srgb {
                encode(decode(c) * share)
            } else {
                c * share
            };
            // From 0 to 255 after the clamp.
            pragma_math::scalar::round(value.clamp(0.0, 1.0) * 255.0) as u8
        };
        *texel = [channel(r), channel(g), channel(b), a];
    }
    let (width, height) = image.extent();
    ImageData::new(image.format(), width, height, bytes).map_err(|_| SpriteError::UnsupportedImage)
}

fn decode(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        pragma_math::scalar::pow((c + 0.055) / 1.055, 2.4)
    }
}

fn encode(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * pragma_math::scalar::pow(c, 1.0 / 2.4) - 0.055
    }
}
