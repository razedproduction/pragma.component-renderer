//! Tile maps on the device (DECISIONS.md #157): a buffer with 2 bytes for each tile, corrected where
//! something changed, and a small one that says what is shown in place of a tile now.

use std::sync::Arc;

use pragma_math::Vec3;
use pragma_renderer_core::pragma_rhi::{Buffer, Device};
use pragma_renderer_core::{LocalVolume, PrepareContext, RenderError, ResidentBuffer};

use crate::occluder::Hash;
use crate::tiles::CHUNK;
use crate::{Sprite, TexelRect, Tile, TileAnimation, TileMap, TileRegion, Tiles};

/// Bytes of a row of a part: what goes up at least where a tile changed.
const ROW: usize = CHUNK as usize * 2;
/// Numbers in a row of the table of what is shown, and the rows of it: all numbers of 13 bits.
const SHOWN: (usize, usize) = (128, 64);

#[derive(Debug)]
pub(super) struct MapState {
    tiles: Arc<Tiles>,
    animations: Arc<[TileAnimation]>,
    /// The parts one after the other, each with its rows. Without slots until the first sync.
    table: ResidentBuffer,
    shown: ResidentBuffer,
    /// Another number for other pictures of what is animated.
    pub(super) shows: u64,
    /// A bit for each number that a tile has or had, once there is a table.
    used: Vec<u64>,
}

/// The number of a tile, however it is turned.
const fn number(tile: Tile) -> usize {
    (tile.0 & 0x1FFF) as usize
}

/// Marks the numbers of tiles.
fn mark(used: &mut [u64], tiles: &[Tile]) {
    for tile in tiles {
        let number = number(*tile);
        if let Some(word) = used.get_mut(number >> 6) {
            *word |= 1u64.wrapping_shl((number & 63) as u32);
        }
    }
}

/// Brings `region` to a table that has all of its rows.
fn write(table: &mut ResidentBuffer, tiles: &Tiles, region: TileRegion) {
    let across = tiles.size().0.div_ceil(CHUNK);
    let end = region.x.saturating_add(region.width);
    for y in region.y..region.y.saturating_add(region.height) {
        let mut x = region.x;
        while x < end {
            let part = y
                .div_euclid(CHUNK)
                .saturating_mul(across)
                .saturating_add(x.div_euclid(CHUNK));
            let slot = part.saturating_mul(CHUNK).saturating_add(y % CHUNK);
            let within = x % CHUNK;
            let count = end.saturating_sub(x).min(CHUNK.saturating_sub(within));
            let mut bytes = [0u8; ROW];
            for (to, tile) in bytes
                .as_chunks_mut()
                .0
                .iter_mut()
                .zip(tiles.row(x, y, count))
            {
                *to = tile.0.to_le_bytes();
            }
            let bytes = bytes.get(..(count as usize).saturating_mul(2));
            let offset = (within as usize).saturating_mul(2);
            table.write(slot, offset, bytes.unwrap_or_default());
            x = x.saturating_add(count);
        }
    }
}

impl MapState {
    /// The sprite around a map, what its shader needs, and the rest.
    pub(super) fn of(map: TileMap) -> Result<(Sprite, [u32; 16], Self), RenderError> {
        let set = &map.set;
        let (tile, first) = (set.tile, set.margin);
        let step = [tile.0, tile.1].map(|side| side.saturating_add(set.spacing));
        let [step_x, step_y] = step;
        let sprite = Sprite {
            size: map.size(),
            // Not a rectangle that there is: what all of them have in common, for the coarsest level.
            rect: Some(TexelRect::new(
                first | step_x,
                first | step_y,
                tile.0,
                tile.1,
            )),
            flip_x: false,
            flip_y: false,
            ..map.sprite
        };
        let (width, height) = map.tiles.size();
        let pair = |low: u16, high: u16| u32::from(low) | u32::from(high) << 16;
        let mut style = [0; 16];
        let words = [
            width,
            height,
            u32::from(set.columns),
            // As a number, not as the bits of one: a flag.
            u32::from(!set.animations.is_empty()),
            pair(tile.0, tile.1),
            pair(step_x, step_y),
            pair(first, first),
        ];
        for (to, word) in style.iter_mut().zip(words) {
            *to = word;
        }
        let state = Self {
            tiles: map.tiles,
            animations: map.set.animations,
            table: ResidentBuffer::new("tiles", CHUNK.saturating_mul(2))?,
            shown: ResidentBuffer::new("tiles shown", 256)?,
            shows: 0,
            used: Vec::new(),
        };
        Ok((sprite, style, state))
    }

    pub(super) fn like(&self, other: &Self) -> bool {
        (Arc::ptr_eq(&self.tiles, &other.tiles) || self.tiles == other.tiles)
            && (Arc::ptr_eq(&self.animations, &other.animations)
                || self.animations == other.animations)
    }

    /// Changes tiles: `None` when they do not fit, else whether a part came or went.
    pub(super) fn set(&mut self, region: TileRegion, tiles: &[Tile]) -> Option<bool> {
        let parts = Arc::make_mut(&mut self.tiles).change(region, tiles)?;
        mark(&mut self.used, tiles);
        if !self.table.is_empty() {
            write(&mut self.table, &self.tiles, region);
        }
        Some(parts)
    }

    /// Uses what the map had that this one is in place of.
    pub(super) fn take_over(&mut self, old: &mut Self) {
        let size = self.tiles.size();
        if old.table.is_empty() || old.tiles.size() != size {
            return;
        }
        std::mem::swap(&mut self.table, &mut old.table);
        std::mem::swap(&mut self.used, &mut old.used);
        // Numbers that are animated no more have to show themselves again: it is small, so anew.
        if Arc::ptr_eq(&self.animations, &old.animations) || self.animations == old.animations {
            std::mem::swap(&mut self.shown, &mut old.shown);
        }
        if !Arc::ptr_eq(&self.tiles, &old.tiles) {
            let all = TileRegion {
                x: 0,
                y: 0,
                width: size.0,
                height: size.1,
            };
            write(&mut self.table, &self.tiles, all);
            self.find_used();
        }
    }

    /// Which numbers there are.
    fn find_used(&mut self) {
        self.used.clear();
        self.used.resize(128, 0);
        let (width, height) = self.tiles.size();
        for y in 0..height {
            mark(&mut self.used, self.tiles.row(0, y, width));
        }
    }

    pub(super) fn release(self, device: &mut Device) {
        for buffer in [self.table.buffer(), self.shown.buffer()]
            .into_iter()
            .flatten()
        {
            let _ = device.destroy_buffer(buffer);
        }
    }

    pub(super) fn on_device(&self) -> bool {
        self.table.buffer().is_some() || self.shown.buffer().is_some()
    }

    pub(super) fn buffers(&self) -> Option<[Buffer; 2]> {
        Some([self.table.buffer()?, self.shown.buffer()?])
    }

    /// Makes room for the tiles, the first time.
    pub(super) fn fill(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if !self.table.is_empty() {
            return Ok(());
        }
        let limits = *cx.device().limits();
        let (width, height) = self.tiles.size();
        let bytes = u64::from(width.div_ceil(CHUNK))
            .saturating_mul(u64::from(height.div_ceil(CHUNK)))
            .saturating_mul(u64::from(CHUNK))
            .saturating_mul(ROW as u64);
        let most = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        if bytes > most {
            return Err(RenderError::limit_exceeded(
                "max_storage_buffer_binding_size for a tile map",
                bytes,
                most,
            ));
        }
        let mut table = ResidentBuffer::new("tiles", CHUNK.saturating_mul(2))?;
        for _ in 0..bytes.div_euclid(ROW as u64) {
            table.insert(&[], &limits)?;
        }
        let all = TileRegion {
            x: 0,
            y: 0,
            width,
            height,
        };
        write(&mut table, &self.tiles, all);
        self.table = table;
        self.find_used();
        Ok(())
    }

    /// Shows the pictures of this time, and brings what changed to the device.
    pub(super) fn sync(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if self.table.is_empty() {
            return Ok(());
        }
        let (width, rows) = if self.animations.is_empty() {
            (0, 1)
        } else {
            SHOWN
        };
        if self.shown.is_empty() {
            let limits = *cx.device().limits();
            let mut shown = ResidentBuffer::new("tiles shown", 256)?;
            let mut number = 0u16;
            for _ in 0..rows {
                let mut bytes = [0u8; 256];
                for to in bytes.as_chunks_mut().0.iter_mut().take(width) {
                    *to = number.to_le_bytes();
                    number = number.saturating_add(1);
                }
                shown.insert(&bytes, &limits)?;
            }
            self.shown = shown;
        }
        let time = cx.input().time();
        let mut shows = Hash::new();
        for animation in self.animations.iter() {
            let number = Tile::new(animation.tile).0;
            if let Some(tile) = animation.at(time).filter(|_| number != Tile::EMPTY.0) {
                let offset = usize::from(number % 128).saturating_mul(2);
                let bytes = Tile::new(tile).0.to_le_bytes();
                self.shown.write(u32::from(number / 128), offset, &bytes);
                let number = usize::from(number);
                let word = self.used.get(number >> 6).copied().unwrap_or(0);
                if word & 1u64.wrapping_shl((number & 63) as u32) != 0 {
                    shows.add(u64::from(tile));
                }
            }
        }
        self.shows = shows.0;
        for table in [&mut self.table, &mut self.shown] {
            let done = cx.sync_resident(table)?;
            if let Some(old) = done.replaced {
                let _ = cx.device().destroy_buffer(old);
            }
        }
        Ok(())
    }

    /// Calls `found` with every part that has tiles and that `volume` sees, column and row in 16 bits each.
    /// `corner`: the lower left corner of the map, its sides from there to the right and up.
    pub(super) fn parts<E>(
        &self,
        volume: &LocalVolume,
        [origin, right, up]: [Vec3; 3],
        slack: f32,
        mut found: impl FnMut(u32) -> Result<(), E>,
    ) -> Result<(), E> {
        let (width, height) = self.tiles.size();
        let grid = (width.div_ceil(CHUNK), height.div_ceil(CHUNK));
        // Left to do: column, row and side of a square of parts, a power of two. At most three more than
        // the one that is looked at for every halving.
        let mut stack = [(0u32, 0u32, 0u32); 64];
        let mut depth = 1usize;
        if let Some(first) = stack.first_mut() {
            *first = (0, 0, grid.0.max(grid.1).next_power_of_two());
        }
        while let Some(at) = depth.checked_sub(1) {
            depth = at;
            let Some(&(x, y, side)) = stack.get(at) else {
                break;
            };
            if x >= grid.0 || y >= grid.1 {
                continue;
            }
            if side == 1 && !self.tiles.has(x, y) {
                continue;
            }
            let span = |from: u32, all: u32| {
                let low = from.saturating_mul(CHUNK);
                let high = low.saturating_add(side.saturating_mul(CHUNK)).min(all);
                let half = 0.5 / all as f32;
                let (low, high) = (low as f32, high as f32);
                ((low + high) * half, (high - low) * half)
            };
            let (across, half_across) = span(x, width);
            let (down, half_down) = span(y, height);
            let centre = origin + right * across + up * (1.0 - down);
            let (right, up) = (right * half_across, up * half_down);
            let outside = volume.planes().iter().any(|&[a, b, c, d]| {
                let normal = Vec3::new(a, b, c);
                let distance = normal.dot(centre) + d;
                // A little more, for what the numbers of a large map leave out. Not outside for a NaN.
                let reach = normal.dot(right).abs() + normal.dot(up).abs();
                distance + reach * 1.001 + slack < 0.0
            });
            if outside {
                continue;
            }
            if side == 1 {
                found(x | y << 16)?;
                continue;
            }
            let half = side / 2;
            for (dx, dy) in [(half, half), (0, half), (half, 0), (0, 0)] {
                if let Some(place) = stack.get_mut(depth) {
                    *place = (x.saturating_add(dx), y.saturating_add(dy), half);
                    depth = depth.saturating_add(1);
                }
            }
        }
        Ok(())
    }
}
