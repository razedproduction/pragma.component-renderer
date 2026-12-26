//! Text as quads from an atlas (DECISIONS.md #159). Fonts, shaping and layout are not here.

use std::sync::Arc;

use pragma_math::Vec2;
use pragma_renderer_core::{LinearRgba, TextureId};

use crate::{Sprite, TexelRect};

/// One glyph of a [`Text`]: where whoever has the font puts it.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{Glyph, TexelRect};
///
/// let glyph = Glyph::new(Vec2::new(0.1, -0.2), Vec2::new(0.6, 0.8), TexelRect::new(4, 4, 24, 32));
/// assert_eq!(glyph.color.a, 1.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    /// The lower left corner of its rectangle in units, from the origin of the text, y up.
    pub position: Vec2,
    /// The size of its rectangle in units, to one part in 2,048.
    pub size: Vec2,
    /// The rectangle in the atlas.
    pub rect: TexelRect,
    /// Its color, times that of the text.
    pub color: LinearRgba,
}

impl Glyph {
    /// A glyph in the color of the text.
    #[must_use]
    pub const fn new(position: Vec2, size: Vec2, rect: TexelRect) -> Self {
        Self {
            position,
            size,
            rect,
            color: LinearRgba::WHITE,
        }
    }
}

/// What the texels of a glyph atlas are.
///
/// ```
/// use pragma_renderer_2d::GlyphAtlas;
///
/// // As an MSDF generator was told: the field covers 4 texels around the outline of a glyph.
/// let atlas = GlyphAtlas::Distances { range: 4.0, alpha: false };
/// assert_ne!(atlas, GlyphAtlas::Coverage);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum GlyphAtlas {
    /// How much of a texel the glyph covers, in the first channel. Sharp at the size it was made for,
    /// when its texels lie on pixels.
    Coverage,
    /// A multi-channel signed distance field (MSDF) in red, green and blue, linear values: sharp at any
    /// scale and turned. A field of one channel, the same in all three, works too, with rounder corners.
    Distances {
        /// The texels from the value 0 to the value 1; one half is the outline of the glyph.
        range: f32,
        /// Whether alpha has the plain distance to the nearest edge (MTSDF), which shadows are then made
        /// from: far from the edge the three have specks that a soft shadow shows.
        alpha: bool,
    },
    /// Pictures: emoji.
    Color,
}

/// A line around the glyphs, below all of them. Of [`GlyphAtlas::Distances`] only.
///
/// ```
/// use pragma_renderer_2d::TextOutline;
/// use pragma_renderer_core::LinearRgba;
///
/// let outline = TextOutline { width: 0.05, color: LinearRgba::BLACK };
/// # let _ = outline;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextOutline {
    /// Units from the edge of the glyphs outward. Half of the atlas' range is the most there is.
    pub width: f32,
    /// Its color, times that of the text.
    pub color: LinearRgba,
}

/// The glyphs once more, below text and outline: a shadow, or without an offset a glow.
///
/// Spread and softness come from distances. With the other kinds of atlas the shadow is as sharp as the
/// glyphs.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::TextShadow;
/// use pragma_renderer_core::LinearRgba;
///
/// let glow = TextShadow {
///     offset: Vec2::ZERO,
///     spread: 0.02,
///     softness: 0.08,
///     color: LinearRgba::rgb(0.1, 0.4, 1.0),
/// };
/// # let _ = glow;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextShadow {
    /// Units it is moved by, in the axes of the text.
    pub offset: Vec2,
    /// Units it is wider than the glyphs.
    pub spread: f32,
    /// Units over which it fades, to either side of its edge.
    pub softness: f32,
    /// Its color, times that of the text.
    pub color: LinearRgba,
}

/// Glyphs that move as one (DECISIONS.md #159). Whoever has the font shapes the text, puts the glyphs
/// next to each other and fills the atlas; a [`TextureId`] that the UI path draws too can be that.
///
/// Of its [`sprite`](Self::sprite) the texture is the atlas; `rect`, `size`, `pivot` and the flips are not
/// used: the glyphs say where they are from the place of the transform.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{Glyph, GlyphAtlas, TexelRect, Text, TextOutline};
/// use pragma_renderer_core::{IdSpace, LinearRgba};
///
/// let atlas = IdSpace::new().reserve();
/// let letter = |i: u16| {
///     let at = Vec2::new(f32::from(i) * 0.6, 0.0);
///     Glyph::new(at, Vec2::new(0.6, 1.0), TexelRect::new(i * 24, 0, 24, 40))
/// };
/// let text = Text {
///     outline: Some(TextOutline { width: 0.03, color: LinearRgba::BLACK }),
///     ..Text::new(atlas, GlyphAtlas::Distances { range: 4.0, alpha: false }, (0..5).map(letter))
/// };
/// assert_eq!(text.glyphs.len(), 5);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    /// The atlas, the place, the color and all else.
    pub sprite: Sprite,
    /// What the atlas has in it.
    pub atlas: GlyphAtlas,
    /// The glyphs, later ones over earlier ones.
    pub glyphs: Arc<[Glyph]>,
    /// A line around them.
    pub outline: Option<TextOutline>,
    /// A shadow or a glow.
    pub shadow: Option<TextShadow>,
}

impl Text {
    /// White glyphs of `texture`.
    #[must_use]
    pub fn new(
        texture: TextureId,
        atlas: GlyphAtlas,
        glyphs: impl IntoIterator<Item = Glyph>,
    ) -> Self {
        Self {
            sprite: Sprite::new(Some(texture), Vec2::ONE),
            atlas,
            glyphs: glyphs.into_iter().collect(),
            outline: None,
            shadow: None,
        }
    }
}
