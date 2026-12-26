//! Pictures with borders that keep their size (DECISIONS.md #158).

use pragma_math::Vec2;
use pragma_renderer_core::TextureId;

use crate::Sprite;

/// Widths of the borders of a [`NineSlice`], in texels of its picture.
///
/// ```
/// use pragma_renderer_2d::Borders;
///
/// assert_eq!(Borders::all(8).left, 8);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Borders {
    /// The left one.
    pub left: u16,
    /// The upper one.
    pub top: u16,
    /// The right one.
    pub right: u16,
    /// The lower one.
    pub bottom: u16,
}

impl Borders {
    /// The same on every side.
    #[must_use]
    pub const fn all(texels: u16) -> Self {
        Self {
            left: texels,
            top: texels,
            right: texels,
            bottom: texels,
        }
    }
}

/// How the part between two borders fills its room.
///
/// ```
/// use pragma_renderer_2d::SliceFill;
///
/// assert_eq!(SliceFill::default(), SliceFill::Stretch);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum SliceFill {
    /// It is stretched.
    #[default]
    Stretch,
    /// It is repeated a whole number of times, at least once: a little wider or narrower than it is, so
    /// that the last one ends at the border.
    Repeat,
}

/// A picture whose corners keep their size, whose edges grow in one direction and whose middle grows in
/// both: panels, buttons, frames. It is a [`Sprite`] in everything else, in the world and in overlays.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{Borders, NineSlice, SliceFill};
/// use pragma_renderer_core::{IdSpace, TextureId};
///
/// let ids = IdSpace::new();
/// // 12 texels of frame around a panel; 16 texels for a unit.
/// let panel = NineSlice {
///     across: SliceFill::Repeat,
///     ..NineSlice::new(ids.reserve(), Vec2::new(10.0, 4.0), Borders::all(12), 1.0 / 16.0)
/// };
/// assert_eq!(panel.sprite.size.x, 10.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NineSlice {
    /// The picture, its size with the borders, its place and all else.
    pub sprite: Sprite,
    /// The borders, within the picture. Flips of the sprite take them along.
    pub borders: Borders,
    /// Units for a texel of the borders. Both borders of a side get narrower when they do not fit.
    pub units_per_texel: f32,
    /// The middle from left to right.
    pub across: SliceFill,
    /// The middle from top to bottom.
    pub down: SliceFill,
}

impl NineSlice {
    /// All of `texture` on `size` units, stretched between the borders.
    #[must_use]
    pub const fn new(
        texture: TextureId,
        size: Vec2,
        borders: Borders,
        units_per_texel: f32,
    ) -> Self {
        Self {
            sprite: Sprite::new(Some(texture), size),
            borders,
            units_per_texel,
            across: SliceFill::Stretch,
            down: SliceFill::Stretch,
        }
    }
}
