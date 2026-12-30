//! What a view draws: a list of sprites in their order, and its draws (DECISIONS.md #151).
//!
//! The list stays on the device while nothing that it depends on changes. When only the bounds of some
//! sprites did, and all of them are seen or not seen as before, it stays as well.

use pragma_math::{DVec2, Vec3};
use pragma_renderer_core::{
    LocalVolume, PrepareContext, RenderError, RenderLayers, ResidentBuffer, ResidentSync, ViewDesc,
    ViewIndex,
    pragma_rhi::{Buffer, BufferUsages, Limits},
};

use super::kinds::Family;
use super::lamps::Lamps;
use super::record::Bounds;
use super::store::{Span, Store};
use super::{in_chunks, oom};
use crate::occluder::Hash;
use crate::{LayerDesc, LayerSpace};

/// Sprites that one task tests.
const CHUNK: usize = 4096;
/// Entries of the list in one slot of its buffer: a slot is what is compared and uploaded.
const BLOCK: usize = 64;
/// Bytes of an entry: the sprite's slot and the row of its cell. Of glyphs and parts of tile maps see
/// their shaders.
pub(super) const ENTRY: u32 = 8;
/// More moved sprites than this, and the list is made anew without looking at each.
const FEW: usize = 256;

/// What sprites of a view must share to be in one draw, apart from their look.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Common {
    pub(super) luminance: f32,
    pub(super) depth_test: bool,
    pub(super) light: Light,
}

/// Which light a layer is in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Light {
    /// None: drawn as it is.
    None,
    /// That of 2D, for these light layers.
    Plane(RenderLayers),
    /// That of the 3D scene.
    Scene,
}

/// One draw: entries `first..first + count` of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Run {
    pub(super) look: u32,
    /// The index in [`ViewList::commons`].
    pub(super) common: u32,
    pub(super) first: u32,
    pub(super) count: u32,
    /// Of a tile map: the row of its cell.
    pub(super) row: u32,
}

/// How a view sees sprites, besides what its description says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Eye {
    /// It is that of a 2D camera: nothing but sprites is in it.
    pub(super) flat: bool,
    /// Units that a sprite may be moved by to stand on a pixel.
    pub(super) slack: f32,
    /// Whether the light of the 3D scene in it is known.
    pub(super) scene_lights: bool,
    /// It sees only what stops light.
    pub(super) casters: bool,
}

/// What a list was made for.
#[derive(Debug, Clone, Copy)]
struct Seen {
    view: ViewDesc,
    eye: Eye,
    revision: u64,
    moves: u64,
    poses: u64,
    /// Of which lights there are for which layers.
    lamps: u64,
}

impl Seen {
    fn like(&self, other: &Self) -> bool {
        self.view.sees_like(&other.view)
            && self.view.layers() == other.view.layers()
            && self.view.is_overlay() == other.view.is_overlay()
            && self.eye == other.eye
            && self.view.pre_exposure() == other.view.pre_exposure()
            && self.revision == other.revision
            && self.poses == other.poses
            && self.lamps == other.lamps
    }
}

#[derive(Debug)]
pub(super) struct ViewList {
    seen: Option<Seen>,
    list: ResidentBuffer,
    blocks: Vec<u32>,
    pub(super) runs: Vec<Run>,
    pub(super) commons: Vec<Common>,
    /// The cells of the list, by row.
    pub(super) cells: Vec<u32>,
    /// A bit for each slot: whether the test let it through.
    passed: Vec<u64>,
    /// Entries of the list, and the sprites that they are of.
    pub(super) count: u32,
    pub(super) sprites: u32,
    pub(super) culled: u32,
}

/// A sprite that a view sees.
#[derive(Debug, Clone, Copy)]
struct Found {
    slot: u32,
    look: u32,
    cell: u32,
}

/// A part of a span for one task, and what it found.
#[derive(Debug, Default)]
struct Chunk {
    from: usize,
    to: usize,
    common: u32,
    found: Vec<Found>,
    /// How many of `found` a sprite covers that may fill the view.
    cover: Option<usize>,
    failed: bool,
}

/// Lists that are filled again and again, shared by the views.
#[derive(Debug, Default)]
pub(super) struct Scratch {
    /// By cell index: the view in that cell.
    volumes: Vec<Option<LocalVolume>>,
    /// By cell index: 1 + the row in the list's cells.
    rows: Vec<u32>,
    chunks: Vec<Chunk>,
}

/// Whether the view sees the bounds.
fn sees(volumes: &[Option<LocalVolume>], bounds: &Bounds, slack: f32) -> bool {
    let Some(Some(volume)) = volumes.get(bounds.cell as usize) else {
        return false;
    };
    let mut outside = false;
    for &[x, y, z, d] in volume.planes() {
        let normal = Vec3::new(x, y, z);
        let distance = normal.dot(bounds.centre) + d;
        // Not outside for a NaN.
        outside |= distance + normal.abs().dot(bounds.half) + slack < 0.0;
    }
    !outside
}

impl ViewList {
    pub(super) fn new() -> Result<Self, RenderError> {
        let block = ENTRY.saturating_mul(BLOCK as u32);
        Ok(Self {
            seen: None,
            list: ResidentBuffer::new("sprite list", block)?.with_usage(BufferUsages::VERTEX),
            blocks: Vec::new(),
            runs: Vec::new(),
            commons: Vec::new(),
            cells: Vec::new(),
            passed: Vec::new(),
            count: 0,
            sprites: 0,
            culled: 0,
        })
    }

    pub(super) fn buffer(&self) -> Option<Buffer> {
        self.list.buffer()
    }

    /// The slots of the sprites, as they are on the device.
    #[cfg(test)]
    pub(super) fn entries(&self) -> Vec<u32> {
        let blocks = self.blocks.iter().filter_map(|slot| self.list.get(*slot));
        let words = blocks.flat_map(|block| block.as_chunks::<8>().0);
        let slot = |entry: &[u8; 8]| u64::from_le_bytes(*entry) as u32;
        words.map(slot).take(self.count as usize).collect()
    }

    pub(super) fn sync(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<ResidentSync, RenderError> {
        cx.sync_resident(&mut self.list)
    }

    /// Makes the list for view `index` if it is not as it was.
    pub(super) fn update(
        &mut self,
        cx: &PrepareContext<'_>,
        (store, lamps): (&Store, &Lamps),
        scratch: &mut Scratch,
        index: ViewIndex,
        eye: Eye,
        limits: &Limits,
    ) -> Result<(), RenderError> {
        let Some(&view) = cx.views().get(index.0 as usize) else {
            return Ok(());
        };
        let now = Seen {
            view,
            eye,
            revision: store.revision,
            moves: store.moves,
            poses: cx.poses_revision(),
            lamps: lamps.revision,
        };
        if let Some(seen) = &mut self.seen
            && seen.like(&now)
        {
            if seen.moves == now.moves {
                return Ok(());
            }
            if seen.moves.wrapping_add(1) == now.moves
                && !store.moved_many
                && store.moved.len() <= FEW
                && self.still_right(cx, store, scratch, &now, lamps)
            {
                self.seen = Some(now);
                return Ok(());
            }
        }
        self.seen = None;
        self.make(cx, store, scratch, &now, lamps, limits)?;
        self.seen = Some(now);
        Ok(())
    }

    /// Makes the list of what stops light in `view`, which is none of the views of the frame.
    pub(super) fn casters(
        &mut self,
        cx: &PrepareContext<'_>,
        (store, lamps): (&Store, &Lamps),
        scratch: &mut Scratch,
        view: ViewDesc,
        limits: &Limits,
    ) -> Result<(), RenderError> {
        let now = Seen {
            view,
            eye: Eye {
                flat: true,
                slack: 0.0,
                scene_lights: false,
                casters: true,
            },
            revision: store.revision,
            moves: store.moves,
            poses: cx.poses_revision(),
            lamps: lamps.revision,
        };
        self.make(cx, store, scratch, &now, lamps, limits)
    }

    /// Another number for other sprites.
    pub(super) fn hash(&self, hash: &mut Hash) {
        for word in &self.passed {
            hash.add(*word);
        }
    }

    /// Whether every sprite that moved is seen as before.
    fn still_right(
        &self,
        cx: &PrepareContext<'_>,
        store: &Store,
        scratch: &mut Scratch,
        now: &Seen,
        lamps: &Lamps,
    ) -> bool {
        scratch.volumes.clear();
        let volume = cx.view_volume(&now.view);
        store.moved.iter().all(|&slot| {
            let Some(bounds) = store.bounds.get(slot as usize) else {
                return false;
            };
            let layer = store.layer_of(slot).map(|layer| store.layer(layer));
            if !layer.is_some_and(|desc| common(&desc, now, lamps).is_some()) {
                return true;
            }
            // One that covers others is more than its own place in the list, and of a tile map there are
            // the parts that are seen.
            if (bounds.opaque && now.eye.flat) || store.family(slot) == Family::Tiles {
                return false;
            }
            let place = cx.cell_place(bounds.cell);
            let sees_it = place.is_some_and(|(frame, centre)| {
                cx.volume_in(&volume, frame).is_some_and(|volume| {
                    let volumes = [Some(volume.at(centre))];
                    sees(&volumes, &Bounds { cell: 0, ..*bounds }, now.eye.slack)
                })
            });
            let word = self.passed.get((slot >> 6) as usize).copied().unwrap_or(0);
            let passed = word & 1u64.wrapping_shl(slot) != 0;
            sees_it == passed
        })
    }

    fn make(
        &mut self,
        cx: &PrepareContext<'_>,
        store: &Store,
        scratch: &mut Scratch,
        now: &Seen,
        lamps: &Lamps,
        limits: &Limits,
    ) -> Result<(), RenderError> {
        self.runs.clear();
        self.commons.clear();
        self.cells.clear();
        self.passed.clear();
        self.count = 0;
        self.sprites = 0;
        self.culled = 0;
        let chunks = self.plan(store, scratch, now, lamps)?;
        if chunks == 0 {
            return Ok(());
        }
        let covering = Covering::of(now);
        volumes(cx, store, scratch, &now.view)?;
        let Scratch {
            volumes,
            rows,
            chunks: all,
        } = scratch;
        let all = all.get_mut(..chunks).unwrap_or_default();
        let volumes: &[Option<LocalVolume>] = volumes;
        in_chunks(cx.pool(), all, 1, |_, chunks| {
            for chunk in chunks {
                chunk.test(store, volumes, &now.eye, covering.as_ref());
            }
        })?;
        if all.iter().any(|chunk| chunk.failed) {
            return Err(RenderError::out_of_memory(CHUNK));
        }
        let words = store.bounds.len().div_ceil(64);
        self.passed.try_reserve(words).map_err(oom)?;
        self.passed.resize(words, 0);
        // What the uppermost sprite that fills the view hides, is not drawn (DECISIONS.md #151).
        let mut first = (0usize, 0usize);
        if let Some(covering) = &covering {
            for (at, chunk) in all.iter().enumerate().rev() {
                let mut end = chunk.cover;
                while let Some(cover) = end {
                    let item = chunk.found.get(cover);
                    if item.is_some_and(|item| covering.covered_by(cx, store, item.slot)) {
                        first = (at, cover);
                        break;
                    }
                    let before = chunk.found.get(..cover).unwrap_or_default();
                    end = before
                        .iter()
                        .rposition(|item| covering.may_cover(store.bounds.get(item.slot as usize)));
                }
                if end.is_some() {
                    break;
                }
            }
        }
        rows.clear();
        let tested = all
            .iter()
            .map(|chunk| chunk.to.saturating_sub(chunk.from))
            .fold(0, usize::saturating_add);
        let mut last = None;
        // The look of the last one, and its shader.
        let mut family = (u32::MAX, Family::Sprite);
        let mut out = Writer {
            block: [[0; 2]; BLOCK],
            filled: 0,
            blocks: 0,
        };
        for (at, chunk) in all.iter().enumerate() {
            for item in &chunk.found {
                if let Some(word) = self.passed.get_mut((item.slot >> 6) as usize) {
                    *word |= 1u64.wrapping_shl(item.slot);
                }
            }
            let from = match at.cmp(&first.0) {
                std::cmp::Ordering::Less => continue,
                std::cmp::Ordering::Equal => first.1,
                std::cmp::Ordering::Greater => 0,
            };
            for item in chunk.found.get(from..).unwrap_or_default() {
                let row = match last {
                    Some((cell, row)) if cell == item.cell => row,
                    _ => row_of(rows, &mut self.cells, item.cell)?,
                };
                last = Some((item.cell, row));
                if family.0 != item.look {
                    let look = store.look(item.look);
                    family = (item.look, look.map_or(Family::Sprite, |look| look.family));
                }
                let of_map = family.1 == Family::Tiles;
                let same =
                    |run: &&mut Run| run.look == item.look && run.common == chunk.common && !of_map;
                if self.runs.last_mut().filter(same).is_none() {
                    self.runs.try_reserve(1).map_err(oom)?;
                    self.runs.push(Run {
                        look: item.look,
                        common: chunk.common,
                        first: self.count,
                        count: 0,
                        row,
                    });
                }
                let before = self.count;
                match family.1 {
                    Family::Sprite | Family::Slices | Family::Shapes => {
                        out.push(self, limits, [item.slot, row])?;
                    }
                    Family::Glyphs => {
                        let extra = store.extra(item.slot);
                        for (glyph, part) in extra.into_iter().flat_map(|extra| extra.glyphs()) {
                            out.push(self, limits, [glyph, row | part << 30])?;
                        }
                    }
                    Family::Tiles => {
                        let map = store.look(item.look).and_then(|look| store.map(look.map));
                        let volume = volumes.get(item.cell as usize).copied().flatten();
                        if let (Some(map), Some(volume), Some(corner)) =
                            (map, volume, store.corner(item.slot))
                        {
                            map.parts(&volume, corner, now.eye.slack, |part| {
                                out.push(self, limits, [part, item.slot])
                            })?;
                        }
                    }
                }
                self.sprites = self.sprites.saturating_add(1);
                if let Some(run) = self.runs.last_mut() {
                    run.count = run.count.saturating_add(self.count.saturating_sub(before));
                }
            }
        }
        out.finish(self, limits)?;
        let tested = u32::try_from(tested).unwrap_or(u32::MAX);
        self.culled = tested.saturating_sub(self.sprites);
        Ok(())
    }

    /// The chunks of the layers that the view draws; returns how many.
    fn plan(
        &mut self,
        store: &Store,
        scratch: &mut Scratch,
        now: &Seen,
        lamps: &Lamps,
    ) -> Result<usize, RenderError> {
        let mut used = 0usize;
        for &Span { layer, from, to } in &store.spans {
            let Some(common) = common(&store.layer(layer), now, lamps) else {
                continue;
            };
            let common = match self.commons.iter().position(|other| *other == common) {
                Some(at) => at,
                None => {
                    self.commons.try_reserve(1).map_err(oom)?;
                    self.commons.push(common);
                    self.commons.len().saturating_sub(1)
                }
            };
            let mut at = from;
            while at < to {
                let end = at.saturating_add(CHUNK).min(to);
                if used == scratch.chunks.len() {
                    scratch.chunks.try_reserve(1).map_err(oom)?;
                    scratch.chunks.push(Chunk::default());
                }
                if let Some(chunk) = scratch.chunks.get_mut(used) {
                    chunk.from = at;
                    chunk.to = end;
                    chunk.common = u32::try_from(common).unwrap_or(0);
                }
                used = used.saturating_add(1);
                at = end;
            }
        }
        Ok(used)
    }
}

/// What the sprites of a layer have in common in a view; `None` when it does not draw the layer.
fn common(desc: &LayerDesc, seen: &Seen, lamps: &Lamps) -> Option<Common> {
    let view = &seen.view;
    if desc.layers.0 & view.layers().0 == 0 || !desc.has_light() {
        return None;
    }
    match desc.space {
        LayerSpace::World { depth_test } if !view.is_overlay() => Some(Common {
            // Finite: 0 times infinity is no number.
            luminance: (desc.luminance * view.pre_exposure()).min(f32::MAX),
            // There is no depth in the scene of a 2D camera.
            depth_test: depth_test && !seen.eye.flat,
            light: if seen.eye.flat {
                if lamps.has(view.layers(), desc.light_layers) {
                    Light::Plane(desc.light_layers)
                } else {
                    Light::None
                }
            } else if desc.scene_lights && seen.eye.scene_lights {
                Light::Scene
            } else {
                Light::None
            },
        }),
        LayerSpace::Overlay if view.is_overlay() => Some(Common {
            luminance: 1.0,
            depth_test: false,
            light: Light::None,
        }),
        _ => None,
    }
}

impl Chunk {
    fn test(
        &mut self,
        store: &Store,
        volumes: &[Option<LocalVolume>],
        eye: &Eye,
        covering: Option<&Covering>,
    ) {
        self.found.clear();
        self.cover = None;
        let items = store.order.get(self.from..self.to).unwrap_or_default();
        self.failed = self.found.try_reserve(items.len()).is_err();
        if self.failed {
            return;
        }
        for item in items {
            let Some(bounds) = store.bounds.get(item.slot as usize) else {
                continue;
            };
            if (bounds.casts || !eye.casters) && sees(volumes, bounds, eye.slack) {
                if bounds.opaque && covering.is_some_and(|c| c.may_cover(Some(bounds))) {
                    self.cover = Some(self.found.len());
                }
                self.found.push(Found {
                    slot: item.slot,
                    look: item.look,
                    cell: bounds.cell,
                });
            }
        }
    }
}

/// Whether a change of what stops light since `casts` may be seen in `view`.
pub(super) fn sees_casters(
    cx: &PrepareContext<'_>,
    store: &Store,
    view: &ViewDesc,
    casts: u64,
) -> bool {
    if casts == store.casts {
        return false;
    }
    if casts.wrapping_add(1) != store.casts || store.cast_many {
        return true;
    }
    let volume = cx.view_volume(view);
    let seen = |bounds: &Bounds| {
        let place = cx.cell_place(bounds.cell);
        let volume = place.and_then(|(frame, centre)| {
            let volume = cx.volume_in(&volume, frame)?;
            Some([Some(volume.at(centre))])
        });
        // One that is gone may have been anywhere.
        volume.is_none_or(|volumes| sees(&volumes, &Bounds { cell: 0, ..*bounds }, 0.0))
    };
    store.cast_moves.iter().any(|(slot, before)| {
        let now = store.bounds.get(*slot as usize).copied();
        let now = now.unwrap_or_default();
        let left = before.casts && before.cell != now.cell;
        left || (before.casts && seen(before)) || (now.casts && seen(&now))
    })
}

/// The view in every cell that a sprite may be in.
fn volumes(
    cx: &PrepareContext<'_>,
    store: &Store,
    scratch: &mut Scratch,
    view: &ViewDesc,
) -> Result<(), RenderError> {
    let volume = cx.view_volume(view);
    let cells = store.cells();
    scratch.volumes.clear();
    scratch.volumes.try_reserve(cells.len()).map_err(oom)?;
    let mut last = None;
    for (cell, &users) in (0u32..).zip(cells) {
        let local =
            (users > 0)
                .then(|| cx.cell_place(cell))
                .flatten()
                .and_then(|(frame, centre)| {
                    if last.as_ref().is_none_or(|(other, _)| *other != frame) {
                        last = Some((frame, cx.volume_in(&volume, frame)));
                    }
                    let (_, volume) = last.as_ref()?;
                    Some(volume.as_ref()?.at(centre))
                });
        scratch.volumes.push(local);
    }
    Ok(())
}

/// The row of `cell` in the list's cells.
fn row_of(rows: &mut Vec<u32>, cells: &mut Vec<u32>, cell: u32) -> Result<u32, RenderError> {
    let at = cell as usize;
    if rows.len() <= at {
        let more = at.saturating_add(1).saturating_sub(rows.len());
        rows.try_reserve(more).map_err(oom)?;
        rows.resize(at.saturating_add(1), 0);
    }
    let Some(row) = rows.get_mut(at) else {
        return Ok(0);
    };
    if *row == 0 {
        cells.try_reserve(1).map_err(oom)?;
        cells.push(cell);
        *row = u32::try_from(cells.len()).unwrap_or(u32::MAX);
    }
    Ok(row.saturating_sub(1))
}

/// Fills the list's buffer block by block.
struct Writer {
    block: [[u32; 2]; BLOCK],
    filled: usize,
    blocks: usize,
}

impl Writer {
    fn push(
        &mut self,
        list: &mut ViewList,
        limits: &Limits,
        entry: [u32; 2],
    ) -> Result<(), RenderError> {
        if let Some(place) = self.block.get_mut(self.filled) {
            *place = entry;
        }
        self.filled = self.filled.saturating_add(1);
        list.count = list.count.saturating_add(1);
        if self.filled == BLOCK {
            self.finish(list, limits)?;
        }
        Ok(())
    }

    fn finish(&mut self, list: &mut ViewList, limits: &Limits) -> Result<(), RenderError> {
        if self.filled == 0 {
            return Ok(());
        }
        let mut bytes = [0u8; BLOCK * ENTRY as usize];
        let entries = self.block.iter().take(self.filled);
        for (to, [slot, row]) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(entries) {
            *to = (u64::from(*slot) | u64::from(*row) << 32).to_le_bytes();
        }
        // The slots are never given back, so they follow each other.
        if self.blocks == list.blocks.len() {
            list.blocks.try_reserve(1).map_err(oom)?;
            let slot = list.list.insert(&bytes, limits)?;
            list.blocks.push(slot);
        } else if let Some(&slot) = list.blocks.get(self.blocks) {
            list.list.write(slot, 0, &bytes);
        }
        self.blocks = self.blocks.saturating_add(1);
        self.filled = 0;
        Ok(())
    }
}

/// The rectangle that a view without perspective sees, to find a sprite that fills it.
#[derive(Debug, Clone, Copy)]
struct Covering {
    /// Half of it.
    half: DVec2,
    view: ViewDesc,
}

impl Covering {
    /// `None` for a view of a 3D camera: its sprites do not hide its scene.
    fn of(seen: &Seen) -> Option<Self> {
        let projection = seen.view.projection();
        let (x, y) = (projection.x_axis.x, projection.y_axis.y);
        (seen.eye.flat && x > 0.0 && y > 0.0).then(|| Self {
            half: DVec2::new(1.0 / f64::from(x), 1.0 / f64::from(y))
                + DVec2::splat(f64::from(seen.eye.slack)),
            view: seen.view,
        })
    }

    /// The bounds are large enough. They are along the axes of the frame, the view may be turned.
    fn may_cover(&self, bounds: Option<&Bounds>) -> bool {
        let least = self.half.x.min(self.half.y) as f32;
        bounds.is_some_and(|b| b.opaque && b.half.x >= least && b.half.y >= least)
    }

    /// Whether the sprite in `slot` is behind every pixel of the view.
    fn covered_by(&self, cx: &PrepareContext<'_>, store: &Store, slot: u32) -> bool {
        let (Some(bounds), Some([origin, right, up])) =
            (store.bounds.get(slot as usize), store.corner(slot))
        else {
            return false;
        };
        let Some((frame, centre)) = cx.cell_place(bounds.cell) else {
            return false;
        };
        let Some(volume) = cx.volume_in(&cx.view_volume(&self.view), frame) else {
            return false;
        };
        let turn = self.view.rotation().conjugate();
        let seen = |v: Vec3| {
            let v = turn.mul_vec3(v);
            DVec2::new(f64::from(v.x), f64::from(v.y))
        };
        let from = seen(volume.relative(centre + origin.as_dvec3()));
        let (right, up) = (seen(volume.direction(right)), seen(volume.direction(up)));
        let area = right.x * up.y - right.y * up.x;
        let inside = |x: f64, y: f64| {
            let p = DVec2::new(self.half.x * x, self.half.y * y) - from;
            let across = (p.x * up.y - p.y * up.x) / area;
            let along = (right.x * p.y - right.y * p.x) / area;
            // A little less than all of it: a pixel of the edge that shows would be seen.
            let within = 1.0e-4..=1.0 - 1.0e-4;
            within.contains(&across) && within.contains(&along)
        };
        // Not for an area of 0: then nothing is inside.
        [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
            .iter()
            .all(|&(x, y)| inside(x, y))
    }
}
