//! Tile maps on the device (DECISIONS.md #157): a texture with 2 bytes for each tile, corrected where
//! something changed, and a small one that says what is shown in place of a tile now.

use std::sync::Arc;

use pragma_math::Vec3;
use pragma_renderer_core::pragma_rhi::*;
use pragma_renderer_core::{LocalVolume, PrepareContext, RenderError};

use super::oom;
use crate::tiles::CHUNK;
use crate::{Sprite, TexelRect, Tile, TileAnimation, TileMap, TileRegion, Tiles};

/// More changed regions than this, and one around all of them goes up.
const REGIONS: usize = 64;
/// Rows that go up at once.
const BAND: u32 = 256;
/// Width and height of the table of what is shown: all numbers of 13 bits.
const SHOWN: (u32, u32) = (256, 32);

#[derive(Debug)]
struct Image {
    texture: Texture,
    view: TextureView,
}

impl Image {
    fn new(
        device: &mut Device,
        label: &'static str,
        (width, height): (u32, u32),
    ) -> Result<Self, RenderError> {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            // There is no format of 16 bits without a sign that shaders read as numbers.
            format: TextureFormat::Rg8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            ..TextureDescriptor::default()
        })?;
        match device.create_texture_view(texture, &TextureViewDescriptor::default()) {
            Ok(view) => Ok(Self { texture, view }),
            Err(error) => {
                let _ = device.destroy_texture(texture);
                Err(error.into())
            }
        }
    }

    fn release(self, device: &mut Device) {
        let _ = device.destroy_texture_view(self.view);
        let _ = device.destroy_texture(self.texture);
    }

    fn write(
        &self,
        cx: &mut PrepareContext<'_>,
        region: TileRegion,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        for word in [region.x, region.y, region.width, region.height] {
            cx.capture(&word.to_le_bytes());
        }
        cx.capture(bytes);
        cx.device().upload_texture(
            TexelCopyTextureInfo {
                origin: Origin3d {
                    x: region.x,
                    y: region.y,
                    z: 0,
                },
                ..TexelCopyTextureInfo::new(self.texture)
            },
            bytes,
            TexelCopyBufferLayout::default(),
            Extent3d {
                width: region.width,
                height: region.height,
                depth_or_array_layers: 1,
            },
        )?;
        let counters = cx.counters();
        counters.upload_bytes = counters.upload_bytes.saturating_add(bytes.len() as u64);
        Ok(())
    }
}

#[derive(Debug)]
struct OnDevice {
    map: Image,
    shown: Image,
    size: (u32, u32),
}

impl OnDevice {
    fn release(self, device: &mut Device) {
        self.map.release(device);
        self.shown.release(device);
    }
}

#[derive(Debug)]
pub(super) struct MapState {
    tiles: Arc<Tiles>,
    animations: Arc<[TileAnimation]>,
    gpu: Option<OnDevice>,
    /// What is not there yet: all, or these.
    full: bool,
    dirty: Vec<TileRegion>,
    /// What the table has; empty until it is there.
    shown: Vec<u16>,
}

impl MapState {
    /// The sprite around a map, what its shader needs, and the rest.
    pub(super) fn of(map: TileMap) -> (Sprite, [u32; 16], Self) {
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
            gpu: None,
            full: true,
            dirty: Vec::new(),
            shown: Vec::new(),
        };
        (sprite, style, state)
    }

    pub(super) fn like(&self, other: &Self) -> bool {
        (Arc::ptr_eq(&self.tiles, &other.tiles) || self.tiles == other.tiles)
            && (Arc::ptr_eq(&self.animations, &other.animations)
                || self.animations == other.animations)
    }

    /// Changes tiles: `None` when they do not fit, else whether a part came or went.
    pub(super) fn set(&mut self, region: TileRegion, tiles: &[Tile]) -> Option<bool> {
        let parts = Arc::make_mut(&mut self.tiles).change(region, tiles)?;
        self.mark(region);
        Some(parts)
    }

    fn mark(&mut self, region: TileRegion) {
        if self.full {
            return;
        }
        if self.dirty.len() < REGIONS && self.dirty.try_reserve(1).is_ok() {
            self.dirty.push(region);
            return;
        }
        let around = self.dirty.drain(..).fold(region, |a, b| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            let end = |a: u32, along: u32, b: u32, other: u32| {
                a.saturating_add(along).max(b.saturating_add(other))
            };
            TileRegion {
                x,
                y,
                width: end(a.x, a.width, b.x, b.width).saturating_sub(x),
                height: end(a.y, a.height, b.y, b.height).saturating_sub(y),
            }
        });
        self.dirty.push(around);
    }

    /// Uses what the map had that this one is in place of.
    pub(super) fn take_over(&mut self, old: &mut Self) {
        let size = self.tiles.size();
        if old.full
            || self.animations.is_empty() != old.animations.is_empty()
            || old.gpu.as_ref().is_none_or(|gpu| gpu.size != size)
        {
            return;
        }
        self.gpu = old.gpu.take();
        self.full = false;
        self.dirty = std::mem::take(&mut old.dirty);
        self.shown = std::mem::take(&mut old.shown);
        if Arc::ptr_eq(&self.tiles, &old.tiles) {
            return;
        }
        let (width, height) = size;
        let mut from = None;
        for y in 0..=height {
            let same = y == height || self.tiles.row(0, y, width) == old.tiles.row(0, y, width);
            match (from, same) {
                (None, false) => from = Some(y),
                (Some(first), true) => {
                    from = None;
                    self.mark(TileRegion {
                        x: 0,
                        y: first,
                        width,
                        height: y.saturating_sub(first),
                    });
                }
                _ => {}
            }
        }
    }

    /// The device is gone.
    pub(super) fn lost(&mut self) {
        self.gpu = None;
        self.full = true;
        self.dirty.clear();
        self.shown.clear();
    }

    pub(super) fn release(self, device: &mut Device) {
        if let Some(gpu) = self.gpu {
            gpu.release(device);
        }
    }

    pub(super) fn views(&self) -> Option<[TextureView; 2]> {
        self.gpu.as_ref().map(|gpu| [gpu.map.view, gpu.shown.view])
    }

    /// Brings what changed to the device.
    pub(super) fn sync(
        &mut self,
        cx: &mut PrepareContext<'_>,
        scratch: &mut Vec<u8>,
    ) -> Result<(), RenderError> {
        let size = self.tiles.size();
        if self.gpu.is_none() {
            let most = cx.device().limits().max_texture_dimension_2d;
            let side = size.0.max(size.1);
            if side > most {
                return Err(RenderError::limit_exceeded(
                    "max_texture_dimension_2d for a tile map",
                    u64::from(side),
                    u64::from(most),
                ));
            }
            let map = Image::new(cx.device(), "tile map", size)?;
            let table = if self.animations.is_empty() {
                (1, 1)
            } else {
                SHOWN
            };
            match Image::new(cx.device(), "tiles shown", table) {
                Ok(shown) => self.gpu = Some(OnDevice { map, shown, size }),
                Err(error) => {
                    map.release(cx.device());
                    return Err(error);
                }
            }
            self.full = true;
            self.shown.clear();
        }
        if self.full {
            self.dirty.clear();
            self.dirty.try_reserve(1).map_err(oom)?;
            self.dirty.push(TileRegion {
                x: 0,
                y: 0,
                width: size.0,
                height: size.1,
            });
        }
        let Some(gpu) = &self.gpu else {
            return Ok(());
        };
        for region in &self.dirty {
            let end = region.y.saturating_add(region.height);
            let mut y = region.y;
            while y < end {
                let height = end.saturating_sub(y).min(BAND);
                scratch.clear();
                let bytes = (region.width as usize)
                    .saturating_mul(height as usize)
                    .saturating_mul(2);
                scratch.try_reserve(bytes).map_err(oom)?;
                for row in y..y.saturating_add(height) {
                    let tiles = self.tiles.row(region.x, row, region.width);
                    scratch.extend(tiles.iter().flat_map(|tile| tile.0.to_le_bytes()));
                }
                gpu.map.write(
                    cx,
                    TileRegion {
                        y,
                        height,
                        ..*region
                    },
                    scratch,
                )?;
                y = y.saturating_add(height);
            }
        }
        self.dirty.clear();
        self.full = false;
        Ok(())
    }

    /// Shows the pictures of this time.
    pub(super) fn animate(
        &mut self,
        cx: &mut PrepareContext<'_>,
        scratch: &mut Vec<u8>,
    ) -> Result<(), RenderError> {
        let Some(gpu) = self.gpu.as_ref().filter(|_| !self.animations.is_empty()) else {
            return Ok(());
        };
        let (width, height) = SHOWN;
        let new = self.shown.is_empty();
        if new {
            let all = width.saturating_mul(height);
            self.shown.try_reserve(all as usize).map_err(oom)?;
            self.shown
                .extend((0..all).map(|number| u16::try_from(number).unwrap_or(0)));
        }
        let time = cx.input().time();
        // A bit for each row.
        let mut rows = if new { u32::MAX } else { 0 };
        for animation in self.animations.iter() {
            let Some(tile) = animation.at(time) else {
                continue;
            };
            let number = Tile::new(animation.tile).0;
            let Some(shown) = self.shown.get_mut(number as usize).filter(|_| number > 0) else {
                continue;
            };
            let tile = Tile::new(tile).0;
            if *shown != tile {
                *shown = tile;
                rows |= 1u32.wrapping_shl(u32::from(number >> 8));
            }
        }
        for (y, row) in (0u32..).zip(self.shown.chunks(width as usize)) {
            if rows & 1u32.wrapping_shl(y) == 0 {
                continue;
            }
            scratch.clear();
            scratch
                .try_reserve(row.len().saturating_mul(2))
                .map_err(oom)?;
            scratch.extend(row.iter().flat_map(|number| number.to_le_bytes()));
            let region = TileRegion {
                x: 0,
                y,
                width,
                height: 1,
            };
            gpu.shown.write(cx, region, scratch)?;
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
