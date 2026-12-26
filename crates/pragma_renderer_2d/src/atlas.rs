//! Atlases: many pictures in one texture (DECISIONS.md #146).

use pragma_math::Vec2;
use pragma_renderer_core::TextureId;

use crate::{Sprite, SpriteFilter, TexelRect, TextureAlpha};

/// A texture with numbered, and if wanted named, rectangles. Sprites from one atlas can be drawn
/// together.
///
/// Nothing from outside of a rectangle ever shows at its edges. A small sprite is smoother with mip
/// levels, and a rectangle can only use those that do not mix its neighbours: give every rectangle a
/// place and a size that are multiples of 8 or 16, in a texture whose sides are too, or leave
/// [`padding`](Self::with_padding) around it that repeats its border.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{SpriteAtlas, TexelRect};
/// # let texture = pragma_renderer_core::IdSpace::new().reserve();
///
/// // A sheet with 4 by 2 pictures of 32 by 32 texels; one more has a name.
/// let mut atlas = SpriteAtlas::grid(texture, (32, 32), 4, 2);
/// let tree = atlas.add_named("tree", TexelRect::new(0, 64, 48, 64));
/// assert_eq!((atlas.len(), tree, atlas.index("tree")), (9, 8, Some(8)));
///
/// // Two units wide for 32 texels.
/// let sprite = atlas.sprite(5, 16.0).expect("there are nine");
/// assert_eq!(sprite.size, Vec2::new(2.0, 2.0));
/// assert_eq!(sprite.rect, Some(TexelRect::new(32, 32, 32, 32)));
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct SpriteAtlas {
    texture: TextureId,
    rects: Vec<TexelRect>,
    /// Sorted by name.
    names: Vec<(String, u32)>,
    padding: u16,
    alpha: TextureAlpha,
    filter: SpriteFilter,
}

impl SpriteAtlas {
    /// An atlas without rectangles.
    #[must_use]
    pub const fn new(texture: TextureId) -> Self {
        Self {
            texture,
            rects: Vec::new(),
            names: Vec::new(),
            padding: 0,
            alpha: TextureAlpha::Straight,
            filter: SpriteFilter::Linear,
        }
    }

    /// A sheet of `columns` by `rows` pictures of `size` texels, side by side from the upper left
    /// corner, numbered row by row. What would be past 65535 texels is left out.
    #[must_use]
    pub fn grid(texture: TextureId, size: (u16, u16), columns: u16, rows: u16) -> Self {
        let mut atlas = Self::new(texture);
        for row in 0..rows {
            for column in 0..columns {
                let x = column.checked_mul(size.0);
                let y = row.checked_mul(size.1);
                if let (Some(x), Some(y)) = (x, y) {
                    atlas.add(TexelRect::new(x, y, size.0, size.1));
                }
            }
        }
        atlas
    }

    /// The atlas with at least `texels` around every rectangle that repeat its border.
    #[must_use]
    pub const fn with_padding(mut self, texels: u16) -> Self {
        self.padding = texels;
        self
    }

    /// The atlas with textures of this kind of alpha.
    #[must_use]
    pub const fn with_alpha(mut self, alpha: TextureAlpha) -> Self {
        self.alpha = alpha;
        self
    }

    /// The atlas read with this filter.
    #[must_use]
    pub const fn with_filter(mut self, filter: SpriteFilter) -> Self {
        self.filter = filter;
        self
    }

    /// Adds a rectangle and returns its number.
    pub fn add(&mut self, rect: TexelRect) -> u32 {
        let index = u32::try_from(self.rects.len()).unwrap_or(u32::MAX);
        self.rects.push(rect);
        index
    }

    /// Adds a rectangle with a name and returns its number. A name that is there already is the new
    /// rectangle's from now on.
    pub fn add_named(&mut self, name: impl Into<String>, rect: TexelRect) -> u32 {
        let index = self.add(rect);
        let name = name.into();
        match self.names.binary_search_by(|(other, _)| other.cmp(&name)) {
            Ok(at) => {
                if let Some(entry) = self.names.get_mut(at) {
                    entry.1 = index;
                }
            }
            Err(at) => self.names.insert(at, (name, index)),
        }
        index
    }

    /// The texture.
    #[must_use]
    pub const fn texture(&self) -> TextureId {
        self.texture
    }

    /// The number of rectangles.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.rects.len()
    }

    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// The number of the rectangle with this name.
    #[must_use]
    pub fn index(&self, name: &str) -> Option<u32> {
        let at = self
            .names
            .binary_search_by(|(other, _)| other.as_str().cmp(name))
            .ok()?;
        self.names.get(at).map(|&(_, index)| index)
    }

    /// The rectangle with this number.
    #[must_use]
    pub fn rect(&self, index: u32) -> Option<TexelRect> {
        self.rects.get(index as usize).copied()
    }

    /// A sprite with rectangle `index`, a unit large for every `texels_per_unit`. `None` when there is
    /// no such rectangle.
    #[must_use]
    pub fn sprite(&self, index: u32, texels_per_unit: f32) -> Option<Sprite> {
        let rect = self.rect(index)?;
        let size = Vec2::new(f32::from(rect.width), f32::from(rect.height)) / texels_per_unit;
        Some(Sprite {
            rect: Some(rect),
            padding: self.padding,
            alpha: self.alpha,
            filter: self.filter,
            ..Sprite::new(Some(self.texture), size)
        })
    }
}
