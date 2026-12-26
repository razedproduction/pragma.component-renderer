//! Tile maps (DECISIONS.md #157).

use std::sync::Arc;

use pragma_math::{DVec2, Vec2, scalar};
use pragma_renderer_core::TextureId;

use crate::{Sprite, SpriteError};

/// Tiles on a side of the parts that a map is drawn in.
pub(crate) const CHUNK: u32 = 32;

/// What is at one place of a map: a picture of its [`TileSet`], mirrored or turned, or nothing.
///
/// ```
/// use pragma_renderer_2d::Tile;
///
/// let tile = Tile::new(7).turned(1);
/// assert_eq!(tile.number(), Some(7));
/// assert_eq!(tile.turned(3), Tile::new(7));
/// // Mirrored in both directions is turned by half.
/// assert_eq!(Tile::new(7).flipped_x().flipped_y(), Tile::new(7).turned(2));
/// assert_eq!(Tile::EMPTY.number(), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
pub struct Tile(pub(crate) u16);

const FLIP_X: u16 = 1 << 13;
const FLIP_Y: u16 = 1 << 14;
const DIAGONAL: u16 = 1 << 15;
const NUMBER: u16 = FLIP_X - 1;

impl Tile {
    /// Nothing.
    pub const EMPTY: Self = Self(0);
    /// The highest number of a tile.
    pub const LAST: u16 = NUMBER - 1;

    /// The picture with this number, counted row by row from the upper left one. [`EMPTY`](Self::EMPTY)
    /// for one above [`LAST`](Self::LAST).
    #[must_use]
    pub const fn new(number: u16) -> Self {
        if number > Self::LAST {
            Self::EMPTY
        } else {
            Self(number.wrapping_add(1))
        }
    }

    /// The number of the picture.
    #[must_use]
    pub const fn number(self) -> Option<u16> {
        (self.0 & NUMBER).checked_sub(1)
    }

    /// Mirrored left to right.
    #[must_use]
    pub const fn flipped_x(self) -> Self {
        self.with(self.0 ^ FLIP_X)
    }

    /// Mirrored upside down.
    #[must_use]
    pub const fn flipped_y(self) -> Self {
        self.with(self.0 ^ FLIP_Y)
    }

    /// Turned clockwise by quarters.
    #[must_use]
    pub const fn turned(self, quarters: u8) -> Self {
        let mut bits = self.0;
        let mut left = quarters % 4;
        while left > 0 {
            left = left.wrapping_sub(1);
            let (x, y) = (bits & FLIP_X != 0, bits & FLIP_Y != 0);
            bits = (bits & (NUMBER | DIAGONAL)) ^ DIAGONAL;
            if !y {
                bits |= FLIP_X;
            }
            if x {
                bits |= FLIP_Y;
            }
        }
        self.with(bits)
    }

    const fn with(self, bits: u16) -> Self {
        // There is one empty tile.
        if self.0 & NUMBER == 0 {
            Self::EMPTY
        } else {
            Self(bits)
        }
    }
}

/// A rectangle of tiles, from the upper left one.
///
/// ```
/// use pragma_renderer_2d::TileRegion;
///
/// assert_eq!(TileRegion::one(3, 4), TileRegion { x: 3, y: 4, width: 1, height: 1 });
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileRegion {
    /// The first column.
    pub x: u32,
    /// The first row, from the top.
    pub y: u32,
    /// How many columns.
    pub width: u32,
    /// How many rows.
    pub height: u32,
}

impl TileRegion {
    /// A single tile.
    #[must_use]
    pub const fn one(x: u32, y: u32) -> Self {
        Self {
            x,
            y,
            width: 1,
            height: 1,
        }
    }
}

/// The tiles of a map, row by row from the upper left one: 2 bytes each.
///
/// ```
/// use pragma_renderer_2d::{Tile, TileRegion, Tiles};
///
/// let mut tiles = Tiles::new(3, 2, vec![Tile::new(0); 6])?;
/// assert!(tiles.set(TileRegion::one(2, 1), &[Tile::EMPTY]));
/// assert_eq!((tiles.get(2, 1), tiles.get(3, 1)), (Some(Tile::EMPTY), None));
/// // A number of tiles that is not that of the region.
/// assert!(!tiles.set(TileRegion::one(0, 0), &[]));
/// # Ok::<(), pragma_renderer_2d::SpriteError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tiles {
    width: u32,
    height: u32,
    tiles: Vec<Tile>,
    /// By part: how many tiles there are in it.
    filled: Vec<u16>,
}

impl Tiles {
    /// `width` times `height` tiles.
    ///
    /// # Errors
    ///
    /// [`SpriteError::TileCount`] when there are not as many, or none.
    pub fn new(width: u32, height: u32, tiles: Vec<Tile>) -> Result<Self, SpriteError> {
        let count = u64::from(width).saturating_mul(u64::from(height));
        if count == 0 || count != tiles.len() as u64 {
            return Err(SpriteError::TileCount {
                expected: count,
                found: tiles.len() as u64,
            });
        }
        let parts =
            (width.div_ceil(CHUNK) as usize).saturating_mul(height.div_ceil(CHUNK) as usize);
        let mut new = Self {
            width,
            height,
            tiles,
            filled: vec![0; parts],
        };
        let across = width.div_ceil(CHUNK) as usize;
        for (y, row) in new.tiles.chunks(width as usize).enumerate() {
            let first = y.div_euclid(CHUNK as usize).saturating_mul(across);
            let parts = new.filled.iter_mut().skip(first);
            for (count, tiles) in parts.zip(row.chunks(CHUNK as usize)) {
                let full = tiles.iter().filter(|tile| **tile != Tile::EMPTY).count();
                *count = count.saturating_add(u16::try_from(full).unwrap_or(0));
            }
        }
        Ok(new)
    }

    /// Columns and rows.
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The tile in this column and row, from the upper left one.
    #[must_use]
    pub fn get(&self, x: u32, y: u32) -> Option<Tile> {
        if x >= self.width {
            return None;
        }
        self.tiles.get(self.index(x, y)).copied()
    }

    /// Puts `tiles`, row by row, into `region`. `false`, and nothing is changed, when that is not all
    /// inside or has another number of tiles.
    pub fn set(&mut self, region: TileRegion, tiles: &[Tile]) -> bool {
        self.change(region, tiles).is_some()
    }

    /// As [`set`](Self::set): `None` for `false`, else whether a part got its first tile or lost its last.
    pub(crate) fn change(&mut self, region: TileRegion, tiles: &[Tile]) -> Option<bool> {
        let TileRegion {
            x,
            y,
            width,
            height,
        } = region;
        let count = u64::from(width).saturating_mul(u64::from(height));
        let inside = x
            .checked_add(width)
            .is_some_and(|right| right <= self.width)
            && y.checked_add(height)
                .is_some_and(|bottom| bottom <= self.height);
        if !inside || count == 0 || count != tiles.len() as u64 {
            return None;
        }
        let mut parts = false;
        let across = self.width.div_ceil(CHUNK) as usize;
        for (row, tiles) in (y..).zip(tiles.chunks(width as usize)) {
            let first = self.index(x, row);
            let old = self
                .tiles
                .get_mut(first..first.saturating_add(tiles.len()))
                .unwrap_or_default();
            let part_row = ((row / CHUNK) as usize).saturating_mul(across);
            for (column, (old, new)) in (x..).zip(old.iter_mut().zip(tiles)) {
                let part = part_row.saturating_add((column / CHUNK) as usize);
                if let Some(count) = self.filled.get_mut(part) {
                    let before = *count;
                    *count = count
                        .saturating_add(u16::from(*new != Tile::EMPTY))
                        .saturating_sub(u16::from(*old != Tile::EMPTY));
                    parts |= (before == 0) != (*count == 0);
                }
                *old = *new;
            }
        }
        Some(parts)
    }

    fn index(&self, x: u32, y: u32) -> usize {
        (y as usize)
            .saturating_mul(self.width as usize)
            .saturating_add(x as usize)
    }

    /// The tiles of `columns` in row `y`.
    pub(crate) fn row(&self, x: u32, y: u32, width: u32) -> &[Tile] {
        let first = self.index(x, y);
        self.tiles
            .get(first..first.saturating_add(width as usize))
            .unwrap_or_default()
    }

    /// Whether a part has a tile.
    pub(crate) fn has(&self, x: u32, y: u32) -> bool {
        let across = self.width.div_ceil(CHUNK) as usize;
        let at = (y as usize)
            .saturating_mul(across)
            .saturating_add(x as usize);
        self.filled.get(at).is_some_and(|count| *count > 0)
    }
}

/// One picture of a [`TileAnimation`].
///
/// ```
/// let frame = pragma_renderer_2d::TileFrame { tile: 12, seconds: 0.1 };
/// # let _ = frame;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileFrame {
    /// The number of the picture.
    pub tile: u16,
    /// How long it is shown.
    pub seconds: f32,
}

/// Pictures that are shown one after the other in place of a tile, everywhere at the same time, by the time
/// of the [`FrameInput`](pragma_renderer_core::FrameInput).
///
/// ```
/// use pragma_renderer_2d::{TileAnimation, TileFrame};
///
/// let water = TileAnimation {
///     tile: 40,
///     frames: (40..44).map(|tile| TileFrame { tile, seconds: 0.2 }).collect(),
/// };
/// assert_eq!(water.frames.len(), 4);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct TileAnimation {
    /// The number of the tile in the map.
    pub tile: u16,
    /// What is shown, again and again.
    pub frames: Vec<TileFrame>,
}

impl TileAnimation {
    /// The picture at `time` seconds.
    pub(crate) fn at(&self, time: f64) -> Option<u16> {
        let length = |frame: &TileFrame| f64::from(frame.seconds.max(0.0));
        let all: f64 = self.frames.iter().map(length).sum();
        let mut left = if all > 0.0 && all.is_finite() && time.is_finite() {
            time.rem_euclid(all)
        } else {
            0.0
        };
        for frame in &self.frames {
            if left < length(frame) {
                return Some(frame.tile);
            }
            left -= length(frame);
        }
        self.frames.last().map(|frame| frame.tile)
    }
}

/// How the pictures of the tiles lie in a texture: a grid, all of the same size.
///
/// ```
/// use pragma_renderer_2d::TileSet;
///
/// // 16 by 16 texels each, 10 in a row, a texel between them and around all.
/// let set = TileSet { margin: 1, spacing: 1, ..TileSet::new((16, 16), 10) };
/// assert!(set.animations.is_empty());
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct TileSet {
    /// Width and height of a picture in texels.
    pub tile: (u16, u16),
    /// How many are in a row.
    pub columns: u16,
    /// Texels left of the first column and above the first row.
    pub margin: u16,
    /// Texels between two pictures.
    pub spacing: u16,
    /// Tiles that change with the time.
    pub animations: Arc<[TileAnimation]>,
}

impl TileSet {
    /// Pictures of `tile` texels, `columns` in a row, without room between them.
    #[must_use]
    pub fn new(tile: (u16, u16), columns: u16) -> Self {
        Self {
            tile,
            columns,
            margin: 0,
            spacing: 0,
            animations: Arc::from([]),
        }
    }
}

/// A grid of pictures of one texture (DECISIONS.md #157), as large as the device's textures: 16,384 by 16,384
/// tiles at most. It stays on the device; what is not in view costs nothing.
///
/// Several layers are several maps. Of its [`sprite`](Self::sprite) the texture is that of the tiles;
/// `rect`, `size` and the flips are not used. For the tile under the mouse:
/// [`Camera2d::position_at`](crate::Camera2d::position_at), then [`tile_at`](Self::tile_at). A pick finds the
/// `object` of the map.
///
/// ```
/// use pragma_math::{DVec2, Vec2};
/// use pragma_renderer_2d::{Scene2dCommands, Tile, TileMap, TileRegion, TileSet, Tiles};
/// use pragma_renderer_core::{IdSpace, SceneCommands};
///
/// let ids = IdSpace::new();
/// let mut commands = SceneCommands::new(&ids);
/// let grass = Tiles::new(64, 32, vec![Tile::new(0); 64 * 32])?;
/// let map = TileMap::new(ids.reserve(), TileSet::new((16, 16), 8), grass, Vec2::ONE);
/// // The lower left corner is at the place of the transform, and row 0 is at the top.
/// assert_eq!(map.tile_at(DVec2::new(2.5, 0.5)), Some((2, 31)));
/// let map = commands.spawn_sprite(map);
/// // Later: 64 bytes go up, the tile and those next to it.
/// commands.set_tiles(map, TileRegion::one(2, 31), vec![Tile::new(5).turned(1)]);
/// # Ok::<(), pragma_renderer_2d::SpriteError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct TileMap {
    /// The texture and how it is read, the place, the layer and all else.
    pub sprite: Sprite,
    /// How the pictures lie in the texture.
    pub set: TileSet,
    /// The tiles. When nobody else has them, [`set_tiles`](crate::Scene2dCommands::set_tiles) changes them
    /// without a copy.
    pub tiles: Arc<Tiles>,
    /// Width and height of a tile in units.
    pub tile_size: Vec2,
}

impl TileMap {
    /// A map with its lower left corner at the place of its transform.
    #[must_use]
    pub fn new(texture: TextureId, set: TileSet, tiles: Tiles, tile_size: Vec2) -> Self {
        Self {
            sprite: Sprite {
                pivot: Vec2::ZERO,
                ..Sprite::new(Some(texture), Vec2::ONE)
            },
            set,
            tiles: Arc::new(tiles),
            tile_size,
        }
    }

    /// Width and height in units.
    #[must_use]
    pub fn size(&self) -> Vec2 {
        let (width, height) = self.tiles.size();
        self.tile_size * Vec2::new(width as f32, height as f32)
    }

    /// The column and the row, from the upper left one, of the tile at `point` of the map's frame. `None`
    /// outside of the map; there may be [nothing](Tile::EMPTY) in it.
    #[must_use]
    pub fn tile_at(&self, point: DVec2) -> Option<(u32, u32)> {
        let transform = &self.sprite.transform;
        let from = (point - transform.position).as_vec2();
        let (sin, cos) = scalar::sin_cos(transform.rotation);
        let own = Vec2::new(from.x * cos + from.y * sin, from.y * cos - from.x * sin);
        let (width, height) = self.tiles.size();
        let at = own / (self.size() * transform.scale) + self.sprite.pivot;
        let x = scalar::floor(at.x * width as f32);
        let y = scalar::floor((1.0 - at.y) * height as f32);
        // Not for a NaN.
        let inside = x >= 0.0 && y >= 0.0 && x < width as f32 && y < height as f32;
        inside.then_some((x as u32, y as u32))
    }
}
