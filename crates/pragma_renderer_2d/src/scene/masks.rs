//! How much of each lamp with shadows reaches a view in 2D: a part of one texture for each (DECISIONS.md #209).
//!
//! From each lamp rays go through the picture of what stops light, one for each texel of a row. From its row comes the
//! part of the mask that the lamp has, over what it lights in the view. A row is made again when its lamp or that picture
//! changed, a part when its row or the view did. What draws the light reads the mask once for a lamp.

use std::f32::consts::{PI, TAU};

use pragma_math::{Vec2, scalar};
use pragma_renderer_core::pragma_rhi::{
    BindGroup, Buffer, Device, RenderPipeline, Texture, TextureFormat, TextureView,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, DrawState, GraphBinding, GraphTexture, LinearRgba, PassContext,
    PrepareContext, RenderError, RenderGraphBuilder, RingUse, TextureDesc, ViewIndex,
};

use super::SpriteFrame;
use super::lamps::{Ask, Paper};
use super::oom;
use super::pipelines::{MaskLayout, MaskPass, Pipelines};
use super::shades::{Ground, OnDevice, imported};
use super::store::Store;
use crate::{Light2dId, Shadow2dSettings};

/// Of the rows, and of the mask.
pub(super) const ROWS: TextureFormat = TextureFormat::Rgba16Float;
pub(super) const MASK: TextureFormat = TextureFormat::R8Unorm;
/// Rows of a light in the second texture: `LEVELS` in `pragma/mask2d.slang`.
const LEVELS: u32 = 7;
/// The mask gets higher by this many texels.
const HIGHER: u32 = 256;
/// Texels around what a lamp lights: the filter that reads the mask takes them too.
const BORDER: f32 = 1.0;
/// Parts of a texel that the place of a lamp is rounded to: where the camera moves its row stays as it is.
const PARTS: f32 = 64.0;
/// A lamp so many texels away is a sun.
const FAR: f32 = 1.0e5;

/// Of a texture.
type Size = (u32, u32);

/// A light as rays see it: the first three rows of one in `pragma/mask2d.slang`, and what kind it is.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ray {
    rows: [[f32; 4]; 3],
    kind: f32,
    coarse: f32,
}

/// Where the part of a light is in the mask and in the view.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Part {
    rect: [f32; 4],
    /// Where its corner is from the lamp, and the steps right and down.
    place: [f32; 4],
    down: Vec2,
    strength: f32,
    /// Texels of the picture of what stops light in one of the mask.
    texel: f32,
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    id: Light2dId,
    ray: Option<Ray>,
    part: Option<Part>,
    used: bool,
}

/// The part of a light before it has a place.
#[derive(Debug, Clone, Copy)]
struct Tile {
    ask: usize,
    /// In texels of the mask from the corner of the view.
    from: (i32, i32),
    size: (u32, u32),
    at: (u32, u32),
}

/// What the views have on the device.
#[derive(Debug, Default)]
pub(super) struct Masks {
    views: Vec<Own>,
    tiles: Vec<Tile>,
    /// Textures that something refers to until later.
    old: Vec<(Texture, TextureView)>,
}

#[derive(Debug, Default)]
struct Own {
    slots: Vec<Slot>,
    rows: Option<OnDevice>,
    mask: Option<OnDevice>,
    groups: Option<Groups>,
    /// The frames that went to the device before something was last drawn.
    submitted: Option<u64>,
}

/// Group 1 of the shaders with shadows: over the records, and over the details too.
#[derive(Debug, Clone, Copy)]
struct Groups {
    of: (Buffer, Option<Buffer>, TextureView),
    groups: [Option<BindGroup>; 2],
}

/// What the lit shaders need of a mask.
#[derive(Debug, Clone, Copy)]
pub(super) struct Masked {
    /// The row after `HEADER` in `pragma/light2d.slang`.
    pub(super) row: [f32; 4],
    pub(super) groups: [Option<BindGroup>; 2],
    pub(super) plan: MaskPlan,
}

/// What the passes of a view do about it.
#[derive(Debug, Clone, Copy)]
pub(super) struct MaskPlan {
    rows: (TextureView, (u32, u32)),
    mask: (TextureView, (u32, u32)),
    /// How many rows and parts are made, and whether they are the first ones of their texture.
    cast: u32,
    paint: u32,
    fresh: [bool; 2],
    layout: MaskLayout,
}

/// The data of these passes.
#[derive(Debug, Default)]
pub(super) struct MaskDraws {
    pipelines: [Option<RenderPipeline>; 3],
    params: [u32; 3],
    empty: Option<BindGroup>,
    /// The lights of the first two, and of the last one.
    cast: Vec<[[f32; 4]; 7]>,
    paint: Vec<[[f32; 4]; 7]>,
}

impl Ray {
    /// `at`: the place of a lamp or the direction to a sun, in texels of the picture of what stops light.
    fn of(ask: &Ask, at: Vec2, ground: &Ground, rays: f32) -> Self {
        let size = Vec2::new(ground.size.0 as f32, ground.size.1 as f32);
        let middle = size * 0.5;
        // Around all of it.
        let round = middle.length();
        let texels = |units: f32| (units * ground.texels).min(1.0e6);
        let whole = rays - 2.0;
        let long = texels(ask.length).max(1.0e-3);
        let sun = |way: Vec2, slope: f32| {
            let step = 2.0 * round / whole;
            Self {
                rows: [
                    [middle.x, middle.y, way.x, way.y],
                    [0.0, 2.0 * round, -round, step],
                    [1.0, round, slope / step, long],
                ],
                kind: 2.0,
                coarse: 1.0 / 16.0,
            }
        };
        if ask.sun {
            return sun(at.normalize_or(Vec2::X), ask.radius);
        }
        let at = Vec2::new(scalar::round(at.x * PARTS), scalar::round(at.y * PARTS)) / PARTS;
        let radius = texels(ask.radius);
        let to = middle - at;
        let off = to.length();
        if off > FAR {
            return sun(-to / off, radius / off);
        }
        let end = texels(ask.reach).min(off + round).max(radius + 1.0);
        // All around it, or where the picture is seen from it.
        let (kind, first, step, scale, zero) = if off <= round * 1.05 {
            (0.0, 0.0, TAU / whole, 64.0, 0.0)
        } else {
            let half = (scalar::atan2(round, (off * off - round * round).sqrt()) * 1.02).min(PI);
            let first = scalar::atan2(to.y, to.x) - half;
            (1.0, first, 2.0 * half / whole, off * off / round, 1.0 / off)
        };
        Self {
            rows: [
                [at.x, at.y, 0.0, 0.0],
                [radius, end, first, step],
                [scale, zero, radius / (scale * step), long],
            ],
            kind,
            coarse: 1.0 / radius.max(1.0),
        }
    }

    fn origin(&self) -> Vec2 {
        let [[x, y, ..], ..] = self.rows;
        Vec2::new(x, y)
    }
}

/// The rows of a light in the ring.
fn rows(ray: &Ray, part: Option<&Part>, number: usize) -> [[f32; 4]; 7] {
    let [a, b, c] = ray.rows;
    let kind = [number as f32, ray.kind, ray.coarse, 0.0];
    let (rect, place, rest) = part.map_or_else(Default::default, |part| {
        let rest = [part.down.x, part.down.y, part.strength, part.texel];
        (part.rect, part.place, rest)
    });
    [a, b, c, rect, place, rest, kind]
}

/// Finds a place for each tile, the highest first, in lines of this width; returns how high all of them are.
fn pack(tiles: &mut [Tile], width: u32) -> Option<u32> {
    tiles.sort_unstable_by(|a, b| b.size.1.cmp(&a.size.1).then(a.ask.cmp(&b.ask)));
    let (mut x, mut y, mut line) = (0u32, 0u32, 0u32);
    for tile in tiles {
        let (wide, high) = tile.size;
        if wide > width {
            return None;
        }
        if x.checked_add(wide).is_none_or(|end| end > width) {
            y = y.checked_add(line)?;
            (x, line) = (0, 0);
        }
        tile.at = (x, y);
        x = x.saturating_add(wide);
        line = line.max(high);
    }
    y.checked_add(line)
}

/// What each light lights of the view, in texels of a mask with so many for a pixel.
fn tiles(tiles: &mut Vec<Tile>, asks: &[Ask], paper: &Paper, scale: f32) {
    tiles.clear();
    for (ask, light) in asks.iter().enumerate() {
        let (from, to) = if light.sun {
            (Vec2::ZERO, paper.size)
        } else {
            let middle = (light.centre - paper.corner) / paper.step;
            let half = Vec2::splat(light.around) / paper.step.abs();
            (
                (middle - half).clamp(Vec2::ZERO, paper.size),
                (middle + half).clamp(Vec2::ZERO, paper.size),
            )
        };
        let whole = |v: f32, up: f32| scalar::floor(v * scale + up) as i32;
        let from = (whole(from.x, -BORDER), whole(from.y, -BORDER));
        let to = (whole(to.x, 1.0 + BORDER), whole(to.y, 1.0 + BORDER));
        let long = |a: i32, b: i32| u32::try_from(b.saturating_sub(a)).unwrap_or(0).max(1);
        tiles.push(Tile {
            ask,
            from,
            size: (long(from.0, to.0), long(from.1, to.1)),
            at: (0, 0),
        });
    }
}

impl Masks {
    /// The device is another one: nothing is there any more.
    pub(super) fn forget(&mut self) {
        self.old.clear();
        self.views.clear();
    }

    /// Before the views of a frame: gives back what is not needed any more.
    pub(super) fn begin(&mut self, device: &mut Device, submitted: u64, views: usize) {
        for own in &mut self.views {
            if own.submitted.take() == Some(submitted) {
                // The frame that should have drawn it did not go to the device.
                own.stale();
            }
        }
        while self.views.len() > views {
            if let Some(own) = self.views.pop() {
                own.release(device, &mut self.old);
            }
        }
        self.old.retain(|(texture, view)| {
            let _ = device.destroy_texture_view(*view);
            device.destroy_texture(*texture).is_err()
        });
    }

    /// What stops light in a view is another: whether its lamps are looked at in this frame or in a later one, all of theirs
    /// is made again.
    pub(super) fn stale(&mut self, index: ViewIndex) {
        if let Some(own) = self.views.get_mut(index.0 as usize) {
            own.stale();
        }
    }

    /// The mask of a view, and what is to be drawn of it in this frame. Says in `asks` where the part of each is.
    pub(super) fn update(
        &mut self,
        cx: &mut PrepareContext<'_>,
        (store, pipelines): (&Store, &mut Pipelines),
        (settings, index): (&Shadow2dSettings, ViewIndex),
        (ground, paper): (&Ground, &Paper),
        asks: &mut [Ask],
        out: &mut MaskDraws,
    ) -> Result<Option<Masked>, RenderError> {
        let index = index.0 as usize;
        while self.views.len() <= index {
            self.views.try_reserve(1).map_err(oom)?;
            self.views.push(Own::default());
        }
        let Some(own) = self.views.get_mut(index) else {
            return Ok(None);
        };
        out.cast.clear();
        out.paint.clear();
        if asks.is_empty() {
            return Ok(None);
        }
        out.empty = Some(pipelines.empty);
        for (to, pass) in
            out.pipelines
                .iter_mut()
                .zip([MaskPass::Hits, MaskPass::Soft, MaskPass::Mask])
        {
            *to = pipelines.mask(cx, pass)?;
            if to.is_none() {
                return Ok(None);
            }
        }
        let most = cx.device().limits().max_texture_dimension_2d;
        let lights = settings.max_lights;
        let mut fresh = [false; 2];
        let size = (settings.rays.min(most), lights.saturating_mul(LEVELS));
        if own.rows.is_none_or(|rows| rows.size != size) {
            // As many as a view may have.
            let count = lights as usize;
            own.slots.clear();
            own.slots.try_reserve(count).map_err(oom)?;
            self.old.try_reserve(1).map_err(oom)?;
            self.old.extend(own.rows.take().map(OnDevice::parts));
            own.rows = Some(OnDevice::new(cx.device(), "2d rays", ROWS, size)?);
            fresh[0] = true;
        }
        // Coarser where there is no room. A picture of large pixels has few of them, and shows each texel.
        let mut scale = if paper.pixels {
            1.0
        } else {
            1.0 / settings.mask_pixels as f32
        };
        self.tiles.try_reserve(asks.len()).map_err(oom)?;
        let width = settings.mask_size.min(most);
        let high = loop {
            tiles(&mut self.tiles, asks, paper, scale);
            match pack(&mut self.tiles, width).filter(|high| *high <= width) {
                Some(high) => break high,
                None if scale < 1.0e-3 => return Ok(None),
                None => scale *= 0.5,
            }
        };
        if own.mask.is_none_or(|mask| {
            let (wide, there) = mask.size;
            wide != width || there < high
        }) {
            let high = high.next_multiple_of(HIGHER).min(width);
            self.old.try_reserve(1).map_err(oom)?;
            self.old.extend(own.mask.take().map(OnDevice::parts));
            for slot in &mut own.slots {
                slot.part = None;
            }
            own.mask = Some(OnDevice::new(cx.device(), "2d masks", MASK, (width, high))?);
            fresh[1] = true;
        }
        let (Some(rays), Some(mask)) = (own.rows, own.mask) else {
            return Ok(None);
        };
        for slot in &mut own.slots {
            slot.used = asks.iter().any(|ask| ask.id == slot.id);
        }
        out.cast.try_reserve(asks.len()).map_err(oom)?;
        out.paint.try_reserve(asks.len()).map_err(oom)?;
        let along = Vec2::new(paper.step.x, 0.0) / scale;
        let down = Vec2::new(0.0, paper.step.y) / scale;
        let (right, down) = (ground.turned(along), ground.turned(down));
        for tile in &self.tiles {
            let Some(ask) = asks.get_mut(tile.ask) else {
                continue;
            };
            let at = if ask.sun {
                ground.turned(ask.place)
            } else {
                ground.placed(ask.place)
            };
            let ray = Ray::of(ask, at, ground, size.0 as f32);
            let from = Vec2::new(tile.from.0 as f32, tile.from.1 as f32) / scale;
            let corner = ground.placed(paper.corner + from * paper.step) - ray.origin();
            let ((x, y), (wide, high)) = (tile.at, tile.size);
            let rect = [x, y, x.saturating_add(wide), y.saturating_add(high)].map(|v| v as f32);
            let part = Part {
                rect,
                place: [corner.x, corner.y, right.x, right.y],
                down,
                strength: ask.strength,
                texel: right.length(),
            };
            let known = own.slots.iter().position(|slot| slot.id == ask.id);
            let number = match known.or_else(|| own.slots.iter().position(|slot| !slot.used)) {
                Some(number) => number,
                None => own.slots.len(),
            };
            let new = Slot {
                id: ask.id,
                ray: Some(ray),
                part: Some(part),
                used: true,
            };
            let old = match own.slots.get_mut(number) {
                Some(slot) => {
                    let old = std::mem::replace(slot, new);
                    Some(old).filter(|old| old.id == ask.id)
                }
                None if number < lights as usize => {
                    own.slots.push(new);
                    None
                }
                // There are no more lights than places.
                None => continue,
            };
            let cast = old.and_then(|old| old.ray) != Some(ray);
            if cast {
                out.cast.push(rows(&ray, None, number));
            }
            if cast || old.and_then(|old| old.part) != Some(part) {
                out.paint.push(rows(&ray, Some(&part), number));
            }
            // As `reaches` in `pragma/light2d.slang` has it: how much farther right and down than in the view.
            let off = |at: u32, from: i32| {
                let off = i32::try_from(at).unwrap_or(0).saturating_sub(from);
                u32::try_from(off.saturating_add(16384).clamp(0, 0x7FFF)).unwrap_or(0)
            };
            ask.mask = off(x, tile.from.0) | off(y, tile.from.1) << 15 | 1 << 31;
        }
        // What has no part now may be drawn over.
        for slot in own.slots.iter_mut().filter(|slot| !slot.used) {
            slot.part = None;
            slot.ray = None;
        }
        let count = |list: &[_]| u32::try_from(list.len()).unwrap_or(u32::MAX);
        let (cast, paint) = (count(&out.cast), count(&out.paint));
        let written = write(cx, size.0, (ground.size, rays.size, mask.size, lights), out);
        if written.is_err() {
            own.stale();
        }
        written?;
        if paint > 0 {
            own.submitted = Some(cx.submitted_frames());
        }
        let counts = &mut cx.counters().shadows;
        counts.masks = counts.masks.saturating_add(paint);
        let groups = own.groups(cx.device(), store, pipelines, mask.view)?;
        let (width, high) = mask.size;
        Ok(Some(Masked {
            row: [scale, 1.0 / width as f32, 1.0 / high as f32, 0.0],
            groups,
            plan: MaskPlan {
                rows: (rays.view, rays.size),
                mask: (mask.view, mask.size),
                cast,
                paint,
                fresh,
                layout: pipelines.masks,
            },
        }))
    }
}

/// Brings what the three passes read to the ring.
fn write(
    cx: &mut PrepareContext<'_>,
    rays: u32,
    (ground, rows, mask, lights): (Size, Size, Size, u32),
    out: &mut MaskDraws,
) -> Result<(), RenderError> {
    if out.paint.is_empty() {
        return Ok(());
    }
    let mut table = |lights: &[[[f32; 4]; 7]]| {
        if lights.is_empty() {
            return Ok(0);
        }
        let bytes = u32::try_from(size_of_val(lights)).unwrap_or(u32::MAX);
        let (at, bytes) = cx.ring().alloc(bytes, RingUse::Table)?;
        let mut w = ByteWriter::new(bytes);
        for row in lights.iter().flatten() {
            w.f32s(row);
        }
        Ok::<_, RenderError>(at.offset / 16)
    };
    let cast = table(&out.cast)?;
    let paint = table(&out.paint)?;
    let hits = (rays, lights);
    let passes = [
        (cast, ground, hits),
        (cast, hits, rows),
        (paint, rows, mask),
    ];
    for (to, (first, from, target)) in out.params.iter_mut().zip(passes) {
        *to = params(cx, first, rays, from, target)?;
    }
    Ok(())
}

/// `Params` in `pragma/mask2d.slang`.
pub(super) fn params(
    cx: &mut PrepareContext<'_>,
    first: u32,
    rays: u32,
    from: (u32, u32),
    target: (u32, u32),
) -> Result<u32, RenderError> {
    let mut bytes = [0u8; 32];
    let mut w = ByteWriter::new(&mut bytes);
    w.u32(first);
    w.f32s(&[rays as f32]);
    for (width, height) in [from, target] {
        w.f32s(&[1.0 / width as f32, 1.0 / height as f32]);
    }
    Ok(cx.ring().write(&bytes, RingUse::Draw)?.offset)
}

impl Own {
    fn stale(&mut self) {
        for slot in &mut self.slots {
            slot.ray = None;
            slot.part = None;
        }
    }

    fn release(self, device: &mut Device, old: &mut Vec<(Texture, TextureView)>) {
        for group in self
            .groups
            .iter()
            .flat_map(|groups| groups.groups)
            .flatten()
        {
            let _ = device.destroy_bind_group(group);
        }
        let textures = [self.rows, self.mask];
        // Without memory for the list they go with the device.
        if old.try_reserve(textures.len()).is_ok() {
            old.extend(textures.into_iter().flatten().map(OnDevice::parts));
        }
    }

    fn groups(
        &mut self,
        device: &mut Device,
        store: &Store,
        pipelines: &Pipelines,
        view: TextureView,
    ) -> Result<[Option<BindGroup>; 2], RenderError> {
        let Some(records) = store.records.buffer() else {
            return Ok([None; 2]);
        };
        let details = &store.details;
        let details = details.buffer().filter(|_| !details.is_empty());
        let of = (records, details, view);
        if let Some(groups) = &self.groups
            && groups.of == of
        {
            return Ok(groups.groups);
        }
        if let Some(old) = self.groups.take() {
            for group in old.groups.into_iter().flatten() {
                let _ = device.destroy_bind_group(group);
            }
        }
        let first = pipelines.shaded(device, (records, None, view))?;
        let second = match details {
            Some(_) => Some(pipelines.shaded(device, of)?),
            None => None,
        };
        let groups = [Some(first), second];
        self.groups = Some(Groups { of, groups });
        Ok(groups)
    }
}

/// The passes that make what changed of the mask of a view, from the picture of what stops light: returns the mask, to
/// be read.
pub(super) fn build(
    graph: &mut RenderGraphBuilder,
    index: ViewIndex,
    plan: &MaskPlan,
    stops: GraphTexture,
) -> GraphTexture {
    let mask = graph.import_texture("2d masks", imported(plan.mask, MASK));
    if plan.paint == 0 {
        return mask;
    }
    let MaskLayout { layout, sampler } = plan.layout;
    let clear = ColorLoad::Clear(LinearRgba::TRANSPARENT);
    let load = |fresh| if fresh { clear } else { ColorLoad::Load };
    let [new_rows, new_mask] = plan.fresh;
    let mut rows = graph.import_texture("2d rays", imported(plan.rows, ROWS));
    let read = |texture| {
        [
            (0, GraphBinding::Texture(texture)),
            (1, GraphBinding::Sampler(sampler)),
        ]
    };
    let count = plan.cast;
    if count > 0 {
        let (width, height) = plan.rows.1;
        let desc = TextureDesc::new(width, height.checked_div(LEVELS).unwrap_or(1).max(1), ROWS);
        let hits = graph.create_texture("2d hits", desc);
        let mut pass = graph.raster_pass("2d hits");
        let group = pass.bind_group(layout, &read(stops));
        let hits = pass.write_color(hits, clear);
        pass.record(move |ctx, rp| quads(ctx, rp, (index, 0, count), ctx.bind_group(group)?));
        let mut pass = graph.raster_pass("2d rays");
        let group = pass.bind_group(layout, &read(hits));
        rows = pass.write_color(rows, load(new_rows));
        pass.record(move |ctx, rp| quads(ctx, rp, (index, 1, count), ctx.bind_group(group)?));
    }
    let count = plan.paint;
    let mut pass = graph.raster_pass("2d masks");
    let group = pass.bind_group(layout, &read(rows));
    let mask = pass.write_color(mask, load(new_mask));
    pass.record(move |ctx, rp| quads(ctx, rp, (index, 2, count), ctx.bind_group(group)?));
    mask
}

/// Draws a quad for each light.
fn quads(
    ctx: &PassContext<'_>,
    rp: &mut pragma_renderer_core::pragma_rhi::RenderPass<'_>,
    (index, step, count): (ViewIndex, usize, u32),
    group: BindGroup,
) -> Result<(), RenderError> {
    let masks = &ctx.data::<SpriteFrame>()?.view(index)?.masks;
    let (Some(pipeline), Some(empty), Some(params)) = (
        masks.pipelines.get(step).copied().flatten(),
        masks.empty,
        masks.params.get(step),
    ) else {
        return Ok(());
    };
    let (view_group, offset) = ctx.view_bind_group();
    let mut state = DrawState::new(ctx);
    state.pipeline(rp, pipeline);
    state.bind_group(rp, 0, view_group, &[offset]);
    state.bind_group(rp, 1, group, &[]);
    state.bind_group(rp, 2, empty, &[]);
    state.bind_group(rp, 3, ctx.draw_bind_group(), &[*params]);
    rp.draw(0..4, 0..count);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_never_lie_over_each_other() {
        let sizes = [
            (100, 40),
            (900, 300),
            (30, 300),
            (400, 12),
            (1024, 1),
            (1, 1),
        ];
        let mut all: Vec<Tile> = (0..24)
            .map(|ask| Tile {
                ask,
                from: (0, 0),
                size: sizes[ask % sizes.len()],
                at: (0, 0),
            })
            .collect();
        let high = pack(&mut all, 1024).unwrap();
        for (i, a) in all.iter().enumerate() {
            assert!(a.at.0 + a.size.0 <= 1024 && a.at.1 + a.size.1 <= high);
            for b in all.iter().skip(i + 1) {
                let apart = |a: (u32, u32), b: (u32, u32)| a.0 + a.1 <= b.0 || b.0 + b.1 <= a.0;
                assert!(
                    apart((a.at.0, a.size.0), (b.at.0, b.size.0))
                        || apart((a.at.1, a.size.1), (b.at.1, b.size.1))
                );
            }
        }
        assert!(pack(&mut all, 1000).is_none());
    }
}
