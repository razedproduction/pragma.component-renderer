//! What each view sees (DECISIONS.md #78 to #81): objects in groups by cell, tests from coarse to
//! fine, and the list of objects that each view draws.

use std::collections::HashMap;
use std::sync::Arc;

use pragma_math::{Containment, DAabb, DVec3, Vec3};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{Grain, ThreadPool};
use pragma_renderer_core::{
    CullCounts, Listed, LocalVolume, LodCounts, ObjectId, PrepareContext, RenderError,
    RenderLayers, SpatialFrameId, ViewDesc, ViewIndex,
};

use crate::lod::{Bucket, Clock, LodSettings, LodTable, Look, is_old, slot_of, ticks};
use crate::{CameraId, InstanceGroupId, MeshInstanceId};

/// Objects in a block: a power of two that vector registers divide.
const LANES: usize = 16;
/// Objects with a larger half size, in metres, are apart from the others of their cell.
const LARGE: f32 = 256.0;
/// Groups and blocks in a task of the pool. Fixed: the results do not depend on it, but their
/// cost should not depend on the workers either.
const GROUP_CHUNK: usize = 512;
const BLOCK_CHUNK: usize = 256;
/// With fewer of them in a view the calling thread is done before workers would help: a block takes
/// about 30 ns, and a task tens of microseconds to start (measured, DECISIONS.md #83).
const GROUPS_ALONE: usize = 8_192;
const BLOCKS_ALONE: usize = 4_096;
/// Views are found side by side from this many objects times views on.
const VIEWS_TOGETHER: usize = 65_536;
/// A small object comes back at this many times the threshold.
const RETURN: f32 = 1.25;
/// Rounding, when a group answers for its objects.
const ROUND: f32 = 1.0e-4;
const NOWHERE: u32 = u32::MAX;
/// The plane of depth 0 among those of a volume: with reversed depth the far one, whose inside is towards
/// the camera.
const FAR: usize = 4;

/// How [`Scene3d`](crate::Scene3d) decides what a view draws. Set it with
/// [`Renderer::apply_settings`](pragma_renderer_core::Renderer::apply_settings).
///
/// ```
/// use pragma_renderer_3d::CullSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // Draw objects of half a pixel too.
/// settings.set(CullSettings { min_screen_size: 0.5, ..CullSettings::default() });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CullSettings {
    /// Leave out what a view cannot see. Without it, only `visible` and the render layers count:
    /// for measurements and to look for errors.
    pub enabled: bool,
    /// The diameter in pixels of an object's bounding sphere under which it is not drawn; it comes
    /// back at 1.25 times that. 0 draws everything. Shadow views will use their own texels.
    pub min_screen_size: f32,
    /// Freezes what is drawn at what this camera sees when the setting takes effect: every camera
    /// then draws that, so another one can look at it from outside. `None` goes on.
    pub freeze: Option<CameraId>,
}

impl Default for CullSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            min_screen_size: 1.0,
            freeze: None,
        }
    }
}

/// What an object belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Mesh(MeshInstanceId),
    /// And its number in the group.
    Group(InstanceGroupId, u32),
}

/// A part of the grid that the instances of one group are sorted into (DECISIONS.md #203): `step` halves of a cell,
/// and where in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Tile {
    pub group: InstanceGroupId,
    pub cell: u32,
    pub step: u8,
    pub at: [u16; 3],
}

/// The groups that share a number: those of a cell, and one of the tiles.
const KINDS: u32 = 3;

/// An object as visibility sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Item {
    /// Its box relative to the centre of its cell, padded for rounding.
    pub centre: Vec3,
    pub half: Vec3,
    /// Of the sphere around the box.
    pub radius: f32,
    /// The draw distance; infinite without one.
    pub limit: f32,
    pub always: bool,
    pub layers: RenderLayers,
    pub slot: u32,
    /// What it is drawn with: an index that stays the same while objects have it.
    pub batch: u32,
    /// The radius that its level of detail goes by, for a mesh that has some: unlike `radius` it
    /// stays the same when the object turns.
    pub sphere: Option<f32>,
}

/// Sixteen objects, an array for each value, so that a loop over one compiles to vectors.
#[derive(Debug, Clone)]
struct Block {
    x: [f32; LANES],
    y: [f32; LANES],
    z: [f32; LANES],
    half_x: [f32; LANES],
    half_y: [f32; LANES],
    half_z: [f32; LANES],
    radius: [f32; LANES],
    limit: [f32; LANES],
    /// The radius; infinite for an object that is always drawn.
    size: [f32; LANES],
    layers: [u32; LANES],
}

/// What a list needs of a block, apart from what the tests need: a view of everything reads only
/// this.
#[derive(Debug, Clone)]
struct Tags {
    slot: [u32; LANES],
    batch: [u32; LANES],
    /// Those with levels of detail.
    leveled: u16,
}

impl Tags {
    const EMPTY: Self = Self {
        slot: [0; LANES],
        batch: [0; LANES],
        leveled: 0,
    };
}

impl Block {
    const EMPTY: Self = Self {
        x: [0.0; LANES],
        y: [0.0; LANES],
        z: [0.0; LANES],
        half_x: [0.0; LANES],
        half_y: [0.0; LANES],
        half_z: [0.0; LANES],
        radius: [0.0; LANES],
        limit: [0.0; LANES],
        size: [0.0; LANES],
        layers: [0; LANES],
    };

    fn put(&mut self, lane: usize, item: &Item) {
        let size = if item.always {
            f32::INFINITY
        } else {
            item.radius
        };
        for (array, value) in [
            (&mut self.x, item.centre.x),
            (&mut self.y, item.centre.y),
            (&mut self.z, item.centre.z),
            (&mut self.half_x, item.half.x),
            (&mut self.half_y, item.half.y),
            (&mut self.half_z, item.half.z),
            (&mut self.radius, item.radius),
            (&mut self.limit, item.limit),
            (&mut self.size, size),
        ] {
            if let Some(out) = array.get_mut(lane) {
                *out = value;
            }
        }
        if let Some(out) = self.layers.get_mut(lane) {
            *out = item.layers.0;
        }
    }

    fn get(&self, tags: &Tags, lane: usize) -> Option<Item> {
        let radius = *self.radius.get(lane)?;
        Some(Item {
            centre: Vec3::new(*self.x.get(lane)?, *self.y.get(lane)?, *self.z.get(lane)?),
            half: Vec3::new(
                *self.half_x.get(lane)?,
                *self.half_y.get(lane)?,
                *self.half_z.get(lane)?,
            ),
            radius,
            limit: *self.limit.get(lane)?,
            always: *self.size.get(lane)? != radius,
            layers: RenderLayers(*self.layers.get(lane)?),
            slot: *tags.slot.get(lane)?,
            batch: *tags.batch.get(lane)?,
            // The group has it.
            sphere: None,
        })
    }

    /// The objects in one of `layers`.
    fn in_layers(&self, layers: RenderLayers) -> u16 {
        let mut hit = [false; LANES];
        for (hit, mask) in hit.iter_mut().zip(&self.layers) {
            *hit = mask & layers.0 != 0;
        }
        bits(hit)
    }

    /// The squared distances of the centres from `camera`.
    fn distances(&self, camera: Vec3) -> [f32; LANES] {
        let mut out = [0.0; LANES];
        for (((out, x), y), z) in out.iter_mut().zip(&self.x).zip(&self.y).zip(&self.z) {
            let (x, y, z) = (x - camera.x, y - camera.y, z - camera.z);
            *out = x * x + y * y + z * z;
        }
        out
    }

    /// The objects within their draw distance and `limit`.
    fn in_reach(&self, distances: &[f32; LANES], limit: f32) -> u16 {
        let mut hit = [false; LANES];
        for (((hit, distance), own), radius) in hit
            .iter_mut()
            .zip(distances)
            .zip(&self.limit)
            .zip(&self.radius)
        {
            let reach = if *own < limit { *own } else { limit } + radius;
            *hit = *distance <= reach * reach;
        }
        bits(hit)
    }

    /// The objects that are not outside one of `planes`. A NaN is not outside.
    fn within(&self, planes: &[[f32; 4]]) -> u16 {
        let mut worst = [f32::INFINITY; LANES];
        for &[nx, ny, nz, d] in planes {
            let (ax, ay, az) = (nx.abs(), ny.abs(), nz.abs());
            for ((((((worst, x), y), z), hx), hy), hz) in worst
                .iter_mut()
                .zip(&self.x)
                .zip(&self.y)
                .zip(&self.z)
                .zip(&self.half_x)
                .zip(&self.half_y)
                .zip(&self.half_z)
            {
                let near = nx * x + ny * y + nz * z + d + (ax * hx + ay * hy + az * hz);
                *worst = if near < *worst { near } else { *worst };
            }
        }
        let mut out = [false; LANES];
        for (out, worst) in out.iter_mut().zip(&worst) {
            *out = *worst < 0.0;
        }
        !bits(out)
    }

    /// The squares of the diameters in pixels of `spheres` around the objects, times `bias`.
    fn sizes(&self, spheres: &[f32; LANES], volume: &LocalVolume, bias: f32) -> [f32; LANES] {
        let mut out = self.distances(volume.camera());
        let scale = scale(volume) * bias;
        for (out, radius) in out.iter_mut().zip(spheres) {
            let distance = if volume.perspective() { *out } else { 1.0 };
            let size = radius * scale;
            *out = size * size / distance;
        }
        out
    }

    /// The objects smaller than `threshold` pixels.
    fn smaller(&self, distances: &[f32; LANES], volume: &LocalVolume, threshold: f32) -> u16 {
        let mut hit = [false; LANES];
        let (scale, threshold) = (scale(volume), threshold * threshold);
        for ((hit, distance), size) in hit.iter_mut().zip(distances).zip(&self.size) {
            let distance = if volume.perspective() { *distance } else { 1.0 };
            let size = size * scale;
            *hit = size * size < threshold * distance;
        }
        bits(hit)
    }
}

fn bits(lanes: [bool; LANES]) -> u16 {
    let mut out = 0u16;
    for (lane, set) in (0u32..).zip(lanes) {
        out |= u16::from(set).wrapping_shl(lane);
    }
    out
}

/// The lanes that are set.
fn lanes(mut mask: u16) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let lane = mask.trailing_zeros();
        mask &= mask.wrapping_sub(1);
        (lane < LANES as u32).then_some(lane as usize)
    })
}

const fn one_lane(lane: usize) -> u16 {
    1u16.wrapping_shl(lane as u32)
}

/// The first `count` lanes.
fn first_lanes(count: usize) -> u16 {
    if count >= LANES {
        u16::MAX
    } else {
        1u16.wrapping_shl(count as u32).wrapping_sub(1)
    }
}

/// The least and the greatest of what a group's objects have.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Extent {
    lo: Vec3,
    hi: Vec3,
    /// Of `Block::size`.
    sizes: (f32, f32),
    limits: (f32, f32),
    radius: f32,
    /// The layers of any and of all objects.
    any: u32,
    all: u32,
    /// Whether one may have levels of detail.
    leveled: bool,
}

impl Extent {
    const EMPTY: Self = Self {
        lo: Vec3::splat(f32::INFINITY),
        hi: Vec3::splat(f32::NEG_INFINITY),
        sizes: (f32::INFINITY, 0.0),
        limits: (f32::INFINITY, 0.0),
        radius: 0.0,
        any: 0,
        all: u32::MAX,
        leveled: false,
    };

    fn of(item: &Item) -> Self {
        let size = if item.always {
            f32::INFINITY
        } else {
            item.radius
        };
        Self {
            lo: item.centre - item.half,
            hi: item.centre + item.half,
            sizes: (size, size),
            limits: (item.limit, item.limit),
            radius: item.radius,
            any: item.layers.0,
            all: item.layers.0,
            leveled: item.sphere.is_some(),
        }
    }

    fn join(&mut self, other: &Self) {
        self.lo = self.lo.min(other.lo);
        self.hi = self.hi.max(other.hi);
        for (a, b) in [
            (&mut self.sizes, other.sizes),
            (&mut self.limits, other.limits),
        ] {
            *a = (a.0.min(b.0), a.1.max(b.1));
        }
        self.radius = self.radius.max(other.radius);
        self.any |= other.any;
        self.all &= other.all;
        self.leveled |= other.leveled;
    }

    /// Whether the extent of the rest may be smaller when `other` leaves.
    fn rests_on(&self, other: &Self) -> bool {
        let same = |a: Vec3, b: Vec3| a.to_array().iter().zip(b.to_array()).any(|(a, b)| *a == b);
        let end =
            |all: (f32, f32), one: (f32, f32)| all.0 != all.1 && (all.0 == one.0 || all.1 == one.1);
        same(self.lo, other.lo)
            || same(self.hi, other.hi)
            || end(self.sizes, other.sizes)
            || end(self.limits, other.limits)
            || self.any != self.all
    }
}

/// The objects of one cell with the same class of size, or those of a tile.
#[derive(Debug, Clone)]
struct Group {
    blocks: Vec<Block>,
    /// As long as `blocks`.
    tags: Vec<Tags>,
    /// `Item::sphere` of those that have one: empty until one has, and then as long.
    spheres: Vec<[f32; LANES]>,
    len: usize,
    extent: Extent,
    /// How often something left that the extent rests on. It is never too small, so it is
    /// measured again only when that is worth it.
    loose: usize,
    /// Whether it waits in [`CullSet::loose`].
    waits: bool,
    /// Its frame's place in [`CullSet::frames`], and its place there.
    home: u32,
    home_at: u32,
    /// The index of the cell, and its centre in the frame.
    cell: u32,
    centre: DVec3,
    /// While something is in it.
    tile: Option<Tile>,
}

impl Group {
    const EMPTY: Self = Self {
        blocks: Vec::new(),
        tags: Vec::new(),
        spheres: Vec::new(),
        len: 0,
        extent: Extent::EMPTY,
        loose: 0,
        waits: false,
        home: NOWHERE,
        home_at: 0,
        cell: 0,
        centre: DVec3::ZERO,
        tile: None,
    };

    /// The lanes with an object of each block that has one.
    fn filled(&self) -> impl Iterator<Item = u16> + use<> {
        let full = self.len.div_euclid(LANES);
        let rest = first_lanes(self.len.rem_euclid(LANES));
        std::iter::repeat_n(u16::MAX, full).chain((rest != 0).then_some(rest))
    }

    fn get(&self, at: usize) -> Option<Item> {
        let (block, lane) = (at.div_euclid(LANES), at.rem_euclid(LANES));
        let tags = self.tags.get(block)?;
        let item = self.blocks.get(block)?.get(tags, lane)?;
        let sphere = if tags.leveled & one_lane(lane) == 0 {
            None
        } else {
            self.spheres.get(block)?.get(lane).copied()
        };
        Some(Item { sphere, ..item })
    }

    fn put(&mut self, at: usize, item: &Item) {
        let (block, lane) = (at.div_euclid(LANES), at.rem_euclid(LANES));
        if let (Some(block), Some(tags)) = (self.blocks.get_mut(block), self.tags.get_mut(block)) {
            block.put(lane, item);
            if let (Some(slot), Some(batch)) = (tags.slot.get_mut(lane), tags.batch.get_mut(lane)) {
                (*slot, *batch) = (item.slot, item.batch);
            }
            if let Some(sphere) = item.sphere {
                let out = self.spheres.get_mut(at.div_euclid(LANES));
                if let Some(out) = out.and_then(|spheres| spheres.get_mut(lane)) {
                    *out = sphere;
                }
                tags.leveled |= one_lane(lane);
            } else {
                tags.leveled &= !one_lane(lane);
            }
        }
    }

    /// Notes that an object with the extent `gone` left. Returns whether to measure the group.
    fn loosen(&mut self, gone: Option<&Extent>) -> bool {
        if !gone.is_some_and(|gone| self.extent.rests_on(gone)) {
            return false;
        }
        // Measuring costs as much as a few changes for each object, however large the group is.
        self.loose = self.loose.saturating_add(1);
        !self.waits && self.loose.saturating_mul(4) > self.len && {
            self.waits = true;
            true
        }
    }

    fn measure(&mut self) {
        let mut extent = Extent::EMPTY;
        for item in (0..self.len).filter_map(|at| self.get(at)) {
            extent.join(&Extent::of(&item));
        }
        self.extent = extent;
        self.loose = 0;
        self.waits = false;
    }

    fn slots(&self) -> impl Iterator<Item = u32> {
        self.tags.iter().flat_map(|tags| tags.slot).take(self.len)
    }
}

/// The groups of one spatial frame.
#[derive(Debug, Clone, Default)]
struct Home {
    frame: Option<SpatialFrameId>,
    groups: Vec<u32>,
    objects: u32,
    /// Around all its groups, in the frame, and the layers of any object.
    bounds: Option<(DVec3, DVec3, u32)>,
}

#[derive(Debug, Clone, Copy)]
struct Place {
    group: u32,
    at: u32,
    owner: Owner,
}

/// Every object that a view may see, in groups.
#[derive(Debug, Clone, Default)]
pub(crate) struct CullSet {
    /// By cell, its objects and its large ones; and after the two of each cell one of the tiles, which have
    /// numbers of their own.
    groups: Vec<Group>,
    tiles: HashMap<Tile, u32>,
    free_tiles: Vec<u32>,
    /// How many tiles had a number at once.
    tiles_made: u32,
    homes: Vec<Home>,
    free_homes: Vec<u32>,
    by_frame: HashMap<Option<SpatialFrameId>, u32>,
    /// By object slot.
    places: Vec<Option<Place>>,
    /// The slot of an instance, by the index of its id.
    slots: Vec<Option<(MeshInstanceId, u32)>>,
    /// The revision that changed an object last, by its slot.
    changed: Vec<u64>,
    /// When it was changed last, and how long it has to rest after that.
    rests: Vec<Rest>,
    /// The number of the frame.
    frame: u64,
    /// Whether shadow maps draw an object of theirs, by its slot.
    casters: Vec<bool>,
    /// The slot of its material plus one, if that has holes; else 0. By its slot.
    holed: Vec<u32>,
    /// Objects with levels of detail.
    leveled: usize,
    /// Groups that must be measured again.
    loose: Vec<u32>,
    /// Changes with every change.
    revision: u64,
    /// The revision that was measured.
    measured: u64,
}

/// After so many frames without a change an object counts as one that rests.
const RESTS: u32 = 30;
/// At the most, for one that moves again and again after it rested.
const RESTS_MOST: u32 = 960;

/// When an object counts as one that rests: what it shows is then worth keeping (DECISIONS.md #223).
#[derive(Debug, Clone, Copy)]
struct Rest {
    since: u64,
    /// The frames that it has to stay as it is.
    needs: u32,
}

impl Rest {
    const NEW: Self = Self {
        since: 0,
        needs: RESTS,
    };

    const fn at(&self, frame: u64) -> bool {
        frame.saturating_sub(self.since) >= self.needs as u64
    }

    /// It changed. One that rested for no longer than it had to waits twice as long the next time, one that rested for much
    /// longer half as long.
    fn end(&mut self, frame: u64) {
        let rested = frame.saturating_sub(self.since);
        let needs = u64::from(self.needs);
        if rested >= needs.saturating_mul(4) {
            self.needs = (self.needs / 2).max(RESTS);
        } else if rested >= needs {
            self.needs = self.needs.saturating_mul(2).min(RESTS_MOST);
        }
        self.since = frame;
    }
}

fn grow<T: Clone>(list: &mut Vec<T>, index: usize, empty: T) -> Result<(), RenderError> {
    if list.len() <= index {
        let missing = index.saturating_add(1).saturating_sub(list.len());
        list.try_reserve(missing)
            .map_err(|_| RenderError::out_of_memory(missing.saturating_mul(size_of::<T>())))?;
        list.resize(index.saturating_add(1), empty);
    }
    Ok(())
}

impl CullSet {
    fn group(&self, index: u32) -> Option<&Group> {
        self.groups.get(index as usize)
    }

    fn place(&self, slot: u32) -> Option<Place> {
        *self.places.get(slot as usize)?
    }

    /// The instances in `frame`.
    pub(crate) fn in_frame(
        &self,
        frame: SpatialFrameId,
    ) -> impl Iterator<Item = MeshInstanceId> + '_ {
        self.by_frame
            .get(&Some(frame))
            .and_then(|&home| self.homes.get(home as usize))
            .into_iter()
            .flat_map(|home| &home.groups)
            .filter_map(|&group| self.group(group))
            .flat_map(Group::slots)
            .filter_map(|slot| match self.place(slot)?.owner {
                Owner::Mesh(id) => Some(id),
                Owner::Group(..) => None,
            })
    }

    /// The group for `tile`, a free one if there is none yet. It is the tile's while something is in it.
    fn group_of(&mut self, tile: Tile) -> Result<u32, RenderError> {
        if let Some(&group) = self.tiles.get(&tile) {
            return Ok(group);
        }
        let full = |_| RenderError::out_of_memory(size_of::<Group>());
        self.tiles.try_reserve(1).map_err(full)?;
        let number = match self.free_tiles.pop() {
            Some(number) => number,
            None => {
                let number = self.tiles_made;
                let made = number.saturating_add(1);
                // So that giving one back needs no memory.
                let room = (made as usize).saturating_sub(self.free_tiles.len());
                self.free_tiles.try_reserve(room).map_err(full)?;
                self.tiles_made = made;
                number
            }
        };
        let group = number
            .checked_mul(KINDS)
            .and_then(|group| group.checked_add(2))
            .ok_or_else(|| RenderError::out_of_memory(size_of::<Group>()))?;
        if let Err(error) = grow(&mut self.groups, group as usize, Group::EMPTY) {
            self.free_tiles.push(number);
            return Err(error);
        }
        self.tiles.insert(tile, group);
        Ok(group)
    }

    /// Gives back a tile that nothing came into.
    fn drop_empty(&mut self, group: u32) {
        let empty = self
            .groups
            .get(group as usize)
            .is_some_and(|group| group.len == 0);
        if empty && group.rem_euclid(KINDS) == 2 {
            self.tiles.retain(|_, of| *of != group);
            self.free_tiles.push(group.div_euclid(KINDS));
        }
    }

    /// Puts the object of `owner` where it belongs, or changes it there. `cell` is the index of its cell; with a
    /// tile it is among the others of that.
    fn set(
        &mut self,
        cx: &PrepareContext<'_>,
        owner: Owner,
        cell: u32,
        tile: Option<Tile>,
        item: &Item,
    ) -> Result<Option<Place>, RenderError> {
        let old = self.place(item.slot);
        let group = match tile {
            None => {
                let half = item.half;
                // A box without an end counts as large as well.
                let large = !(half.x <= LARGE && half.y <= LARGE && half.z <= LARGE);
                let group = cell
                    .checked_mul(KINDS)
                    .and_then(|group| group.checked_add(u32::from(large)))
                    .ok_or_else(|| RenderError::out_of_memory(size_of::<Group>()))?;
                grow(&mut self.groups, group as usize, Group::EMPTY)?;
                group
            }
            // Most stay where they are.
            Some(tile) => {
                let stays = old.map(|old| old.group).filter(|&at| {
                    self.group(at)
                        .is_some_and(|group| group.len > 0 && group.tile == Some(tile))
                });
                match stays {
                    Some(group) => group,
                    None => self.group_of(tile)?,
                }
            }
        };
        let done = self.set_in(cx, owner, group, cell, tile, old, item);
        if done.is_err() {
            self.drop_empty(group);
        }
        done
    }

    #[expect(clippy::too_many_arguments, reason = "one caller")]
    fn set_in(
        &mut self,
        cx: &PrepareContext<'_>,
        owner: Owner,
        group: u32,
        cell: u32,
        tile: Option<Tile>,
        old: Option<Place>,
        item: &Item,
    ) -> Result<Option<Place>, RenderError> {
        grow(&mut self.places, item.slot as usize, None)?;
        if let Owner::Mesh(id) = owner {
            grow(&mut self.slots, id.raw().index() as usize, None)?;
        }
        grow(&mut self.changed, item.slot as usize, 0)?;
        grow(&mut self.rests, item.slot as usize, Rest::NEW)?;
        grow(&mut self.casters, item.slot as usize, false)?;
        grow(&mut self.holed, item.slot as usize, 0)?;
        self.revision = self.revision.wrapping_add(1);
        if let Some(changed) = self.changed.get_mut(item.slot as usize) {
            *changed = self.revision;
        }
        if let Some(rest) = self.rests.get_mut(item.slot as usize) {
            match old {
                Some(old) if old.owner == owner => rest.end(self.frame),
                _ => {
                    *rest = Rest {
                        since: self.frame,
                        ..Rest::NEW
                    }
                }
            }
        }
        if let Some(place) = old
            && place.group == group
            && place.owner == owner
        {
            self.make_room(group, item)?;
            self.overwrite(place, item);
            return Ok(old);
        }
        self.take(item.slot);
        let at = self.groups.get(group as usize).map_or(0, |entry| entry.len);
        if let Some(entry) = self.groups.get_mut(group as usize) {
            grow(&mut entry.blocks, at.div_euclid(LANES), Block::EMPTY)?;
            grow(&mut entry.tags, at.div_euclid(LANES), Tags::EMPTY)?;
        }
        self.make_room(group, item)?;
        if at == 0 {
            self.settle(cx, group, cell, tile)?;
        }
        let Some(entry) = self.groups.get_mut(group as usize) else {
            return Ok(old);
        };
        entry.put(at, item);
        self.leveled = self
            .leveled
            .saturating_add(usize::from(item.sphere.is_some()));
        entry.len = at.saturating_add(1);
        entry.extent.join(&Extent::of(item));
        if let Some(home) = self.homes.get_mut(entry.home as usize) {
            home.objects = home.objects.saturating_add(1);
            home.bounds = None;
        }
        let place = Place {
            group,
            at: at as u32, // Objects are fewer than slots.
            owner,
        };
        if let Some(entry) = self.places.get_mut(item.slot as usize) {
            *entry = Some(place);
        }
        if let Owner::Mesh(id) = owner
            && let Some(entry) = self.slots.get_mut(id.raw().index() as usize)
        {
            *entry = Some((id, item.slot));
        }
        Ok(old)
    }

    /// Makes room for the spheres of the group's objects when `item` has one.
    fn make_room(&mut self, group: u32, item: &Item) -> Result<(), RenderError> {
        match self.groups.get_mut(group as usize) {
            Some(group) if item.sphere.is_some() && !group.blocks.is_empty() => {
                let last = group.blocks.len().saturating_sub(1);
                grow(&mut group.spheres, last, [0.0; LANES])
            }
            _ => Ok(()),
        }
    }

    fn overwrite(&mut self, place: Place, item: &Item) {
        let Some(group) = self.groups.get_mut(place.group as usize) else {
            return;
        };
        let old = group.get(place.at as usize);
        group.put(place.at as usize, item);
        let had = old.is_some_and(|old| old.sphere.is_some());
        self.leveled = self
            .leveled
            .saturating_sub(usize::from(had))
            .saturating_add(usize::from(item.sphere.is_some()));
        if group.loosen(old.map(|old| Extent::of(&old)).as_ref()) {
            self.loose.push(place.group);
        }
        group.extent.join(&Extent::of(item));
        if let Some(home) = self.homes.get_mut(group.home as usize) {
            home.bounds = None;
        }
    }

    /// Gives an empty group its frame.
    fn settle(
        &mut self,
        cx: &PrepareContext<'_>,
        group: u32,
        cell: u32,
        tile: Option<Tile>,
    ) -> Result<(), RenderError> {
        let (frame, centre) = cx
            .cell_place(cell)
            .ok_or(RenderError::invalid("mesh instance", "its cell is empty"))?;
        let home = match self.by_frame.get(&frame) {
            Some(&home) => home,
            None => {
                let home = match self.free_homes.pop() {
                    Some(home) => home,
                    None => {
                        let home = self.homes.len();
                        grow(&mut self.homes, home, Home::default())?;
                        home as u32 // As many as groups, at the most.
                    }
                };
                if let Some(entry) = self.homes.get_mut(home as usize) {
                    entry.frame = frame;
                }
                self.by_frame.insert(frame, home);
                home
            }
        };
        if let (Some(entry), Some(home_entry)) = (
            self.groups.get_mut(group as usize),
            self.homes.get_mut(home as usize),
        ) {
            entry.home = home;
            (entry.cell, entry.centre) = (cell, centre);
            entry.tile = tile;
            entry.extent = Extent::EMPTY;
            entry.loose = 0;
            entry.home_at = home_entry.groups.len() as u32;
            home_entry.groups.push(group);
        }
        Ok(())
    }

    /// Takes the object in `slot` out.
    fn take(&mut self, slot: u32) -> Option<Place> {
        let place = self.places.get_mut(slot as usize)?.take()?;
        self.revision = self.revision.wrapping_add(1);
        if let Owner::Mesh(id) = place.owner
            && let Some(entry) = self.slots.get_mut(id.raw().index() as usize)
        {
            *entry = None;
        }
        let group = self.groups.get_mut(place.group as usize)?;
        let (at, last) = (place.at as usize, group.len.checked_sub(1)?);
        let gone = group.get(at)?;
        self.leveled = self
            .leveled
            .saturating_sub(usize::from(gone.sphere.is_some()));
        if at != last {
            let moved = group.get(last)?;
            group.put(at, &moved);
            if let Some(Some(entry)) = self.places.get_mut(moved.slot as usize) {
                entry.at = place.at;
            }
        }
        group.len = last;
        let home = self.homes.get_mut(group.home as usize)?;
        home.objects = home.objects.saturating_sub(1);
        home.bounds = None;
        if last == 0 {
            // The group leaves its frame, and the frame goes with the last one.
            let home_at = group.home_at;
            if let Some(tile) = group.tile.take() {
                self.tiles.remove(&tile);
                // There is room: see `group_of`.
                self.free_tiles.push(place.group.div_euclid(KINDS));
            }
            let index = std::mem::replace(&mut group.home, NOWHERE);
            home.groups.swap_remove(home_at as usize);
            if home.groups.is_empty() {
                self.by_frame.remove(&home.frame);
                self.free_homes.push(index);
            } else if let Some(&moved) = home.groups.get(home_at as usize)
                && let Some(moved) = self.groups.get_mut(moved as usize)
            {
                moved.home_at = home_at;
            }
        } else if group.loosen(Some(&Extent::of(&gone))) {
            self.loose.push(place.group);
        }
        Some(place)
    }

    /// Measures again what became smaller. Call after the changes of a frame.
    fn measure(&mut self) {
        if std::mem::replace(&mut self.measured, self.revision) == self.revision {
            return;
        }
        while let Some(index) = self.loose.pop() {
            if let Some(group) = self.groups.get_mut(index as usize) {
                group.measure();
            }
        }
        for home in &mut self.homes {
            if home.bounds.is_none() && !home.groups.is_empty() {
                let mut bounds = (
                    DVec3::splat(f64::INFINITY),
                    DVec3::splat(f64::NEG_INFINITY),
                    0,
                );
                for group in &home.groups {
                    if let Some(group) = self.groups.get(*group as usize) {
                        bounds.0 = bounds.0.min(group.centre + group.extent.lo.as_dvec3());
                        bounds.1 = bounds.1.max(group.centre + group.extent.hi.as_dvec3());
                        bounds.2 |= group.extent.any;
                    }
                }
                home.bounds = Some(bounds);
            }
        }
    }
}

/// What a view wants to know.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Query {
    pub view: ViewDesc,
    pub layers: RenderLayers,
    /// The view's draw distance; infinite without one.
    pub limit: f32,
    /// In pixels.
    pub min_size: f32,
    pub enabled: bool,
    pub lod: LodSettings,
    /// Whether meshes may be drawn as pictures of them.
    pub pictures: bool,
}

impl PartialEq for Query {
    fn eq(&self, other: &Self) -> bool {
        self.view.sees_like(&other.view)
            && self.layers == other.layers
            && self.limit == other.limit
            && self.min_size == other.min_size
            && self.enabled == other.enabled
            && self.lod == other.lod
            && self.pictures == other.pictures
    }
}

/// The pixels of a sphere's diameter for each metre of its radius, at a distance of 1 m or, without
/// a perspective, at any.
fn scale(volume: &LocalVolume) -> f32 {
    volume.pixels() * 2.0
}

/// Why something is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    Layers,
    Distance,
    Small,
    Frustum,
}

/// Which tests the objects of a group need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Needs {
    layers: bool,
    distance: bool,
    small: bool,
    /// The planes that cut the group, a bit for each.
    planes: u8,
}

impl Needs {
    fn any(self) -> bool {
        self != Self::default()
    }
}

/// A group that passed the frames, and what became of it.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    group: u32,
    verdict: Result<Needs, Reason>,
    /// Coarse distance, nearest first.
    depth: u32,
    volume: LocalVolume,
}

/// A group that a view may see.
#[derive(Debug, Clone, Copy)]
struct Survivor {
    /// The coarse distance above the group: the order in which groups are drawn. A group keeps its
    /// step until the distance is more than one off, so that a slow camera rarely changes the
    /// order: that writes the whole list again.
    key: u64,
    group: u32,
    needs: Needs,
    volume: LocalVolume,
    /// The planes to test, the first `planes`.
    cut: [[f32; 4]; 6],
    planes: usize,
}

impl Survivor {
    fn same(&self, other: &Self) -> bool {
        self.key == other.key && self.needs == other.needs
    }
}

/// A block of a survivor and what its test said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Visit {
    survivor: u32,
    block: u32,
    filled: u16,
    /// After each test, what is left.
    in_layers: u16,
    in_reach: u16,
    large: u16,
    drawn: u16,
}

/// What of a group is marked as small in a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Marked {
    #[default]
    None,
    Some,
    All,
}

/// The objects of a view that are drawn with one batch and one level of detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Run {
    pub batch: u32,
    pub level: u8,
    /// Each object is in another run as well, with another level: both leave out pixels.
    pub fading: bool,
    /// In the view's list.
    pub first: u32,
    pub count: u32,
}

/// Whose view it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Viewer {
    Camera(CameraId),
    /// A tile of a shadow map.
    Shadow(u32),
}

/// The result of one view, kept from frame to frame.
#[derive(Debug, Clone)]
pub(crate) struct ViewState {
    viewer: Viewer,
    /// Whether this frame wants to know.
    asked: bool,
    /// Counts the lists.
    written: u64,
    /// The view of the last frame it had; `None` when it had none.
    index: Option<ViewIndex>,
    /// What to look for in this frame.
    query: Option<Query>,
    error: Option<RenderError>,
    /// What the result was made from.
    of: Option<(Query, u64, u64, u64)>,
    candidates: Vec<Candidate>,
    survivors: Vec<Survivor>,
    old_survivors: Vec<Survivor>,
    visits: Vec<Visit>,
    old_visits: Vec<Visit>,
    /// The first visit of each group, and its place among the survivors, by group: of the last
    /// time, so that they are checked against what is there.
    visit_of: Vec<u32>,
    rank_of: Vec<u32>,
    /// By object slot: small when it was looked at last.
    small: Vec<u64>,
    marked: Vec<Marked>,
    /// By object slot, once there are levels of detail.
    looks: Vec<Look>,
    /// By batch, a bit for each: whether an object wants a picture that is not there.
    wants: Vec<u64>,
    /// Counts the passes over the objects: see [`Clock::pass`].
    pass: u32,
    /// The view was not in the last frame.
    away: bool,
    /// Where the list has objects that fade, and their slots.
    fading: Vec<(u32, u32)>,
    lod_counts: LodCounts,
    counts: CullCounts,
    /// Objects as the ring wants them: the slot, and the row in `cells`.
    pub list: Vec<[u32; 2]>,
    pub cells: Vec<u32>,
    pub runs: Vec<Run>,
    /// By batch: how many objects, then where the next one goes.
    places: Vec<u32>,
    /// The transparent objects, the farthest first, and as the ring and the draws want them.
    over: Vec<Over>,
    pub over_list: Vec<[u32; 2]>,
    pub over_runs: Vec<Run>,
}

/// An object that lets light through, in the order of its draws.
#[derive(Debug, Clone, Copy)]
struct Over {
    depth: f32,
    words: [u32; 2],
    batch: u32,
    level: u8,
    fading: bool,
}

impl ViewState {
    /// What its list is for.
    pub(crate) fn desc(&self) -> Option<&ViewDesc> {
        self.of.as_ref().map(|(query, ..)| &query.view)
    }

    fn new(viewer: Viewer) -> Self {
        Self {
            viewer,
            asked: false,
            written: 0,
            index: None,
            query: None,
            error: None,
            of: None,
            candidates: Vec::new(),
            survivors: Vec::new(),
            old_survivors: Vec::new(),
            visits: Vec::new(),
            old_visits: Vec::new(),
            visit_of: Vec::new(),
            rank_of: Vec::new(),
            small: Vec::new(),
            marked: Vec::new(),
            looks: Vec::new(),
            wants: Vec::new(),
            // Not one after what a look has when it is new.
            pass: 1,
            away: false,
            fading: Vec::new(),
            lod_counts: LodCounts::default(),
            counts: CullCounts::default(),
            list: Vec::new(),
            cells: Vec::new(),
            runs: Vec::new(),
            places: Vec::new(),
            over: Vec::new(),
            over_list: Vec::new(),
            over_runs: Vec::new(),
        }
    }

    /// Puts what `blends` says of the batches into an order for blending: by the distance of the middle
    /// of the boxes, or without a perspective by their depth. In one place, by the slot.
    fn sort_over(
        &mut self,
        set: &CullSet,
        blends: impl Fn(u32) -> bool,
    ) -> Result<(), RenderError> {
        self.over.clear();
        self.over_list.clear();
        self.over_runs.clear();
        for run in self.runs.iter().filter(|run| blends(run.batch)) {
            let entries = run.first as usize..run.first.saturating_add(run.count) as usize;
            let entries = self.list.get(entries).unwrap_or_default();
            self.over
                .try_reserve(entries.len())
                .map_err(|_| RenderError::out_of_memory(size_of_val(entries)))?;
            for &words in entries {
                self.over.push(Over {
                    depth: self.depth_of(set, slot_of(words[0])).unwrap_or(0.0),
                    words,
                    batch: run.batch,
                    level: run.level,
                    fading: run.fading,
                });
            }
        }
        // Nothing is equal in all of them, so the order is always the same.
        self.over.sort_unstable_by(|a, b| {
            b.depth
                .total_cmp(&a.depth)
                .then_with(|| slot_of(a.words[0]).cmp(&slot_of(b.words[0])))
                .then_with(|| a.level.cmp(&b.level))
        });
        let len = self.over.len();
        let full = |_| RenderError::out_of_memory(len.saturating_mul(size_of::<Run>()));
        self.over_list.try_reserve(len).map_err(full)?;
        self.over_runs.try_reserve(len).map_err(full)?;
        for (first, over) in (0u32..).zip(&self.over) {
            self.over_list.push(over.words);
            match self.over_runs.last_mut() {
                Some(run)
                    if (run.batch, run.level, run.fading)
                        == (over.batch, over.level, over.fading) =>
                {
                    run.count = run.count.saturating_add(1);
                }
                _ => self.over_runs.push(Run {
                    batch: over.batch,
                    level: over.level,
                    fading: over.fading,
                    first,
                    count: 1,
                }),
            }
        }
        Ok(())
    }

    /// How far the middle of an object of the last result is from the camera.
    fn depth_of(&self, set: &CullSet, slot: u32) -> Option<f32> {
        let place = set.place(slot)?;
        let centre = set.group(place.group)?.get(place.at as usize)?.centre;
        let rank = *self.rank_of.get(place.group as usize)?;
        let volume = &self.survivors.get(rank as usize)?.volume;
        match volume.planes().get(FAR) {
            Some(&[x, y, z, d]) if !volume.perspective() => {
                Some(-(centre.dot(Vec3::new(x, y, z)) + d))
            }
            _ => Some(centre.distance(volume.camera())),
        }
    }

    pub(crate) const fn counts(&self) -> &CullCounts {
        &self.counts
    }

    pub(crate) const fn lods(&self) -> &LodCounts {
        &self.lod_counts
    }

    /// The first words of the entries of objects that fade: what changes while nothing else does.
    pub(crate) fn fades(&self) -> impl Iterator<Item = u32> {
        let at = self.fading.iter();
        at.filter_map(|(at, _)| self.list.get(*at as usize).map(|[word, _]| *word))
    }

    /// Another mesh or object is in `slot`: it has no past.
    fn renew(&mut self, slot: u32) {
        if let Some(look) = self.looks.get_mut(slot as usize) {
            *look = Look::default();
        }
    }

    fn is_small(&self, slot: u32) -> bool {
        self.small
            .get(slot as usize / 64)
            .is_some_and(|word| word & bit(slot) != 0)
    }

    fn mark(&mut self, slot: u32, small: bool) {
        if let Some(word) = self.small.get_mut(slot as usize / 64) {
            if small {
                *word |= bit(slot);
            } else {
                *word &= !bit(slot);
            }
        }
    }

    /// An object came into `group`: what the group's mark says must hold for it.
    fn joined(&mut self, slot: u32, group: u32) {
        let small = self.is_small(slot);
        if let Some(marked) = self.marked.get_mut(group as usize)
            && (small || *marked == Marked::All)
        {
            *marked = Marked::Some;
        }
    }

    fn mark_group(&mut self, set: &CullSet, index: u32, marked: Marked) {
        let old = self
            .marked
            .get_mut(index as usize)
            .map(|entry| std::mem::replace(entry, marked));
        if old != Some(marked)
            && let Some(group) = set.group(index)
        {
            for slot in group.slots() {
                self.mark(slot, marked == Marked::All);
            }
        }
    }

    /// Finds what the view sees. `order` has the batches in their order.
    fn update(
        &mut self,
        cx: &PrepareContext<'_>,
        set: &CullSet,
        lods: &LodTable,
        order: &[u32],
        query: &Query,
        pool: Option<&ThreadPool>,
    ) -> Result<(), RenderError> {
        let of = (*query, set.revision, cx.poses_revision(), lods.revision());
        // A view that was away has no past, and new settings are seen at once.
        let anew = std::mem::take(&mut self.away)
            || self.of.is_none_or(|(before, ..)| before.lod != query.lod);
        let clock = Clock {
            now: ticks(cx.input().time()),
            duration: query.lod.duration(),
            forced: query.lod.forced,
            pictures: query.pictures,
            pass: self.pass.wrapping_add(if anew { 2 } else { 1 }),
        };
        if self.of == Some(of) && !(anew && set.leveled > 0) {
            self.counts.groups_tested = 0;
            self.counts.tested = 0;
            // Only the fades go on.
            let looks = &self.looks;
            let ended = |(_, slot): &(u32, u32)| {
                looks
                    .get(*slot as usize)
                    .is_some_and(|look| look.ended(&clock))
            };
            if self.fading.iter().any(ended) {
                self.of = None;
                self.choose_levels(set, lods, query, &clock)?;
                self.write(set, lods, order, &clock)?;
                self.of = Some(of);
            } else {
                self.step_fades(&clock);
            }
            return Ok(());
        }
        let content = self
            .of
            .is_none_or(|(_, revision, ..)| revision != set.revision);
        // An error on the way leaves nothing to use again.
        self.of = None;
        self.counts = CullCounts::default();
        grow(&mut self.small, set.places.len() / 64, 0)?;
        grow(&mut self.marked, set.groups.len(), Marked::None)?;
        grow(&mut self.rank_of, set.groups.len(), 0)?;
        self.test_groups(cx, set, query, pool)?;
        let same = !content
            && self.survivors.len() == self.old_survivors.len()
            && self
                .survivors
                .iter()
                .zip(&self.old_survivors)
                .all(|(new, old)| new.same(old));
        let retest = !same || self.survivors.iter().any(|survivor| survivor.needs.any());
        if retest {
            std::mem::swap(&mut self.visits, &mut self.old_visits);
            self.test_objects(set, query, pool)?;
        }
        self.count();
        let relevel = self.choose_levels(set, lods, query, &clock)?;
        if !same || relevel || (retest && self.visits != self.old_visits) {
            self.write(set, lods, order, &clock)?;
        } else {
            self.step_fades(&clock);
        }
        self.of = Some(of);
        Ok(())
    }

    /// Frames, then groups: leaves `survivors` in the order in which they are drawn.
    fn test_groups(
        &mut self,
        cx: &PrepareContext<'_>,
        set: &CullSet,
        query: &Query,
        pool: Option<&ThreadPool>,
    ) -> Result<(), RenderError> {
        let volume = cx.view_volume(&query.view);
        self.candidates.clear();
        let mut tested = 0u32;
        for home in &set.homes {
            if home.groups.is_empty() {
                continue;
            }
            if home
                .bounds
                .is_some_and(|(_, _, layers)| layers & query.layers.0 == 0)
            {
                self.counts.layers = self.counts.layers.saturating_add(home.objects);
                continue;
            }
            let Some(frame) = cx.volume_in(&volume, home.frame) else {
                self.counts.frustum = self.counts.frustum.saturating_add(home.objects);
                continue;
            };
            // With one group its own test is as good.
            if query.enabled
                && home.groups.len() > 1
                && let Some((lo, hi, _)) = home.bounds
            {
                tested = tested.saturating_add(1);
                if frame.test(&DAabb::from_min_max(lo, hi)) == Containment::Outside {
                    self.counts.frustum = self.counts.frustum.saturating_add(home.objects);
                    continue;
                }
            }
            for &group in &home.groups {
                let Some(entry) = set.group(group) else {
                    continue;
                };
                self.candidates.push(Candidate {
                    group,
                    verdict: Ok(Needs::default()),
                    depth: 0,
                    volume: frame.at(entry.centre),
                });
            }
        }
        let test = |_: usize, chunk: &mut [Candidate]| {
            for candidate in chunk {
                if let Some(group) = set.group(candidate.group) {
                    candidate.test(group, query);
                }
            }
        };
        match pool.filter(|_| self.candidates.len() >= GROUPS_ALONE) {
            Some(pool) => in_chunks(pool, &mut self.candidates, GROUP_CHUNK, test)?,
            None => test(0, &mut self.candidates),
        }
        tested = tested.saturating_add(u32::try_from(self.candidates.len()).unwrap_or(u32::MAX));
        self.counts.groups_tested = tested;

        std::mem::swap(&mut self.survivors, &mut self.old_survivors);
        self.survivors.clear();
        let candidates = std::mem::take(&mut self.candidates);
        for candidate in &candidates {
            let index = candidate.group;
            let Some(group) = set.group(index) else {
                continue;
            };
            let objects = u32::try_from(group.len).unwrap_or(u32::MAX);
            let needs = match candidate.verdict {
                Ok(needs) => needs,
                Err(reason) => {
                    let count = match reason {
                        Reason::Layers => &mut self.counts.layers,
                        Reason::Distance => &mut self.counts.distance,
                        Reason::Small => &mut self.counts.small,
                        Reason::Frustum => &mut self.counts.frustum,
                    };
                    *count = count.saturating_add(objects);
                    if reason == Reason::Small {
                        self.mark_group(set, index, Marked::All);
                    }
                    continue;
                }
            };
            if !needs.small {
                self.mark_group(set, index, Marked::None);
            }
            let depth = self
                .rank_of
                .get(index as usize)
                .and_then(|&rank| self.old_survivors.get(rank as usize))
                .filter(|old| old.group == index)
                .and_then(|old| u32::try_from(old.key.wrapping_shr(32)).ok())
                .filter(|old| old.abs_diff(candidate.depth) <= 1)
                .unwrap_or(candidate.depth);
            let mut survivor = Survivor {
                key: u64::from(depth) << 32 | u64::from(index),
                group: index,
                needs,
                volume: candidate.volume,
                cut: [[0.0; 4]; 6],
                planes: 0,
            };
            let planes = candidate.volume.planes();
            let cut = (0u32..)
                .zip(planes)
                .filter(|(i, _)| needs.planes & 1u8.wrapping_shl(*i) != 0);
            for (out, (_, plane)) in survivor.cut.iter_mut().zip(cut) {
                *out = *plane;
                survivor.planes = survivor.planes.saturating_add(1);
            }
            self.survivors.push(survivor);
        }
        self.candidates = candidates;
        self.survivors.sort_unstable_by_key(|survivor| survivor.key);
        for (rank, survivor) in (0u32..).zip(&self.survivors) {
            if let Some(entry) = self.rank_of.get_mut(survivor.group as usize) {
                *entry = rank;
            }
        }
        Ok(())
    }

    /// The objects of the survivors, a block at a time.
    fn test_objects(
        &mut self,
        set: &CullSet,
        query: &Query,
        pool: Option<&ThreadPool>,
    ) -> Result<(), RenderError> {
        self.visits.clear();
        grow(&mut self.visit_of, set.groups.len(), 0)?;
        let mut tested = 0u32;
        let mut blocks = 0usize;
        for (index, survivor) in (0u32..).zip(&self.survivors) {
            let Some(group) = set.group(survivor.group) else {
                continue;
            };
            if let Some(first) = self.visit_of.get_mut(survivor.group as usize) {
                *first = u32::try_from(self.visits.len()).unwrap_or(u32::MAX);
            }
            if survivor.needs.any() {
                tested = tested.saturating_add(u32::try_from(group.len).unwrap_or(u32::MAX));
                blocks = blocks.saturating_add(group.len.div_ceil(LANES));
            }
            self.visits
                .extend((0u32..).zip(group.filled()).map(|(block, filled)| Visit {
                    survivor: index,
                    block,
                    filled,
                    in_layers: filled,
                    in_reach: filled,
                    large: filled,
                    drawn: filled,
                }));
        }
        self.counts.tested = tested;
        let (survivors, small, marked) = (&self.survivors, &self.small, &self.marked);
        let test = |_: usize, chunk: &mut [Visit]| {
            for visit in chunk {
                let Some(survivor) = survivors.get(visit.survivor as usize) else {
                    continue;
                };
                if survivor.needs.any()
                    && let Some(group) = set.group(survivor.group)
                    && let (Some(block), Some(tags)) = (
                        group.blocks.get(visit.block as usize),
                        group.tags.get(visit.block as usize),
                    )
                {
                    let marks = (marked.get(survivor.group as usize) != Some(&Marked::None))
                        .then_some(small.as_slice());
                    visit.test(block, survivor, query, marks.map(|marks| (marks, tags)));
                }
            }
        };
        match pool.filter(|_| blocks >= BLOCKS_ALONE) {
            Some(pool) => in_chunks(pool, &mut self.visits, BLOCK_CHUNK, test)?,
            None => test(0, &mut self.visits),
        }
        // The marks, on this thread: words are shared by groups.
        let visits = std::mem::take(&mut self.visits);
        for run in visits.chunk_by(|a, b| a.survivor == b.survivor) {
            let Some(survivor) = run
                .first()
                .and_then(|visit| self.survivors.get(visit.survivor as usize))
            else {
                continue;
            };
            let index = survivor.group;
            if !survivor.needs.small {
                continue;
            }
            let old = self.marked.get(index as usize).copied().unwrap_or_default();
            let any = run.iter().any(|visit| visit.large != visit.filled);
            if !any && old == Marked::None {
                continue;
            }
            for visit in run {
                let tags = set
                    .group(index)
                    .and_then(|group| group.tags.get(visit.block as usize));
                for (lane, &slot) in tags.iter().flat_map(|tags| tags.slot.iter().enumerate()) {
                    let lane = first_lanes(lane.saturating_add(1)) & !first_lanes(lane);
                    if visit.filled & lane != 0 {
                        self.mark(slot, visit.large & lane == 0);
                    }
                }
            }
            if let Some(marked) = self.marked.get_mut(index as usize) {
                *marked = if any { Marked::Some } else { Marked::None };
            }
        }
        self.visits = visits;
        Ok(())
    }

    /// The level of detail of every drawn object that has some. Returns whether one is drawn in
    /// another way than in the list.
    fn choose_levels(
        &mut self,
        set: &CullSet,
        lods: &LodTable,
        query: &Query,
        clock: &Clock,
    ) -> Result<bool, RenderError> {
        self.lod_counts = LodCounts::default();
        self.wants.clear();
        if set.leveled == 0 {
            // Those that faded are gone.
            return Ok(!self.fading.is_empty());
        }
        grow(&mut self.looks, set.places.len(), Look::default())?;
        self.pass = clock.pass;
        let mut changed = false;
        let wanting = lods.wanting();
        if wanting {
            grow(&mut self.wants, lods.batches().div_ceil(64), 0)?;
        }
        for visit in self.visits.iter().filter(|visit| visit.drawn != 0) {
            let Some((survivor, group)) = self
                .survivors
                .get(visit.survivor as usize)
                .and_then(|survivor| Some((survivor, set.group(survivor.group)?)))
                .filter(|(_, group)| group.extent.leveled)
            else {
                continue;
            };
            let block = visit.block as usize;
            let (Some(block), Some(tags), Some(spheres)) = (
                group.blocks.get(block),
                group.tags.get(block),
                group.spheres.get(block),
            ) else {
                continue;
            };
            let drawn = visit.drawn & tags.leveled;
            if drawn == 0 {
                continue;
            }
            let sizes = block.sizes(spheres, &survivor.volume, query.lod.bias);
            for lane in lanes(drawn) {
                let (Some(&slot), Some(&batch), Some(&size)) =
                    (tags.slot.get(lane), tags.batch.get(lane), sizes.get(lane))
                else {
                    continue;
                };
                let Some(look) = self.looks.get_mut(slot as usize) else {
                    continue;
                };
                changed |= look.choose(lods, batch, size, clock);
                if wanting
                    && lods.wants(batch, size, clock)
                    && let Some(word) = self.wants.get_mut(batch as usize / 64)
                {
                    *word |= 1u64.wrapping_shl(batch);
                }
                let counts = &mut self.lod_counts;
                if let Some(count) = counts.levels.get_mut(usize::from(look.level())) {
                    *count = count.saturating_add(1);
                }
                let fades = u32::from(look.leaves().is_some());
                counts.fading = counts.fading.saturating_add(fades);
            }
        }
        Ok(changed)
    }

    /// Brings the objects that fade up to date in the list, which has all of them.
    fn step_fades(&mut self, clock: &Clock) {
        for &(at, slot) in &self.fading {
            if let (Some([word, _]), Some(look)) = (
                self.list.get_mut(at as usize),
                self.looks.get(slot as usize),
            ) {
                *word = if is_old(*word) {
                    look.old_words(slot, 0, clock)[0]
                } else {
                    look.words(slot, 0, clock)[0]
                };
            }
        }
    }

    fn count(&mut self) {
        let counts = &mut self.counts;
        for visit in &self.visits {
            let of = |mask: u16| mask.count_ones();
            let layers = visit.in_layers;
            let reach = layers & visit.in_reach;
            let large = reach & visit.large;
            for (count, left_out) in [
                (&mut counts.layers, visit.filled & !layers),
                (&mut counts.distance, layers & !reach),
                (&mut counts.small, reach & !large),
                (&mut counts.frustum, large & !visit.drawn),
                (&mut counts.drawn, visit.drawn),
            ] {
                *count = count.saturating_add(of(left_out));
            }
        }
    }

    /// The list in the order of the batches in `order`, and in each in the order of the groups: a
    /// counting sort. The levels of a batch follow each other, and what fades comes after all else.
    fn write(
        &mut self,
        set: &CullSet,
        lods: &LodTable,
        order: &[u32],
        clock: &Clock,
    ) -> Result<(), RenderError> {
        if set.leveled > 0 {
            self.write_as::<true>(set, lods, order, clock)
        } else {
            self.write_as::<false>(set, lods, order, clock)
        }
    }

    /// Compiled twice, so that scenes without levels do not ask for them at every object: then a
    /// batch is its own bucket.
    fn write_as<const LEVELED: bool>(
        &mut self,
        set: &CullSet,
        lods: &LodTable,
        order: &[u32],
        clock: &Clock,
    ) -> Result<(), RenderError> {
        self.fading.clear();
        self.written = self.written.wrapping_add(1);
        let bucket = |batch: u32| if LEVELED { lods.bucket(batch) } else { batch };
        let leveled = |tags: &Tags| if LEVELED { tags.leveled } else { 0 };
        let buckets = if LEVELED {
            lods.buckets()
        } else {
            order.iter().max().map_or(0, |max| max.saturating_add(1))
        };
        self.places.clear();
        grow(&mut self.places, buckets as usize, 0)?;
        let tags = |visit: &Visit| {
            let survivor = self.survivors.get(visit.survivor as usize)?;
            set.group(survivor.group)?.tags.get(visit.block as usize)
        };
        for (visit, tags) in self
            .visits
            .iter()
            .filter_map(|visit| Some((visit, tags(visit)?)))
        {
            let mut add = |bucket: u32| {
                if let Some(count) = self.places.get_mut(bucket as usize) {
                    *count = count.saturating_add(1);
                }
            };
            for lane in lanes(visit.drawn & !leveled(tags)) {
                if let Some(&batch) = tags.batch.get(lane) {
                    add(bucket(batch));
                }
            }
            for lane in lanes(visit.drawn & leveled(tags)) {
                if let (Some(&slot), Some(&batch)) = (tags.slot.get(lane), tags.batch.get(lane))
                    && let Some(look) = self.looks.get(slot as usize)
                {
                    let (new, old) = look.buckets(lods, batch);
                    add(new);
                    old.into_iter().for_each(&mut add);
                }
            }
        }
        self.runs.clear();
        let mut first = 0u32;
        for fading in [false, true] {
            if fading && self.lod_counts.fading == 0 {
                break;
            }
            for &batch in order {
                let mut runs = |bucket: Bucket| {
                    let Some(place) = self.places.get_mut(bucket.index as usize) else {
                        return;
                    };
                    let count = std::mem::replace(place, first);
                    if count > 0 {
                        self.runs.push(Run {
                            batch,
                            level: bucket.level,
                            fading,
                            first,
                            count,
                        });
                        first = first.saturating_add(count);
                    }
                };
                if LEVELED {
                    lods.of_batch(batch, fading).for_each(&mut runs);
                } else {
                    runs(Bucket {
                        index: batch,
                        level: 0,
                    });
                }
            }
        }
        let len = first as usize;
        self.list.truncate(len);
        self.list
            .try_reserve(len.saturating_sub(self.list.len()))
            .map_err(|_| RenderError::out_of_memory(len.saturating_mul(8)))?;
        self.list.resize(len, [0; 2]);
        // An object that fades is in the list twice.
        let fading = (self.lod_counts.fading as usize).saturating_mul(2);
        self.fading
            .try_reserve(fading)
            .map_err(|_| RenderError::out_of_memory(fading.saturating_mul(8)))?;
        self.cells.clear();
        let mut last = NOWHERE;
        for visit in &self.visits {
            if visit.drawn == 0 {
                continue;
            }
            if visit.survivor != last {
                last = visit.survivor;
                if let Some(survivor) = self.survivors.get(last as usize) {
                    let group = set.group(survivor.group);
                    self.cells.push(group.map_or(0, |group| group.cell));
                }
            }
            let row = u32::try_from(self.cells.len())
                .unwrap_or(u32::MAX)
                .saturating_sub(1);
            let Some(tags) = tags(visit) else {
                continue;
            };
            let mut put = |bucket: u32, words: [u32; 2]| {
                let place = self.places.get_mut(bucket as usize)?;
                *self.list.get_mut(*place as usize)? = words;
                Some(std::mem::replace(place, place.saturating_add(1)))
            };
            for lane in lanes(visit.drawn & !leveled(tags)) {
                if let (Some(&slot), Some(&batch)) = (tags.slot.get(lane), tags.batch.get(lane)) {
                    let _ = put(bucket(batch), [slot, row]);
                }
            }
            for lane in lanes(visit.drawn & leveled(tags)) {
                if let (Some(&slot), Some(&batch)) = (tags.slot.get(lane), tags.batch.get(lane))
                    && let Some(look) = self.looks.get(slot as usize)
                {
                    let (new, old) = look.buckets(lods, batch);
                    let at = put(new, look.words(slot, row, clock));
                    if let Some(old) = old {
                        let old = put(old, look.old_words(slot, row, clock));
                        self.fading
                            .extend(at.into_iter().chain(old).map(|at| (at, slot)));
                    }
                }
            }
        }
        Ok(())
    }

    fn draws(&self, place: Place) -> bool {
        let at = place.at as usize;
        self.visit_of
            .get(place.group as usize)
            .map(|first| (*first as usize).saturating_add(at.div_euclid(LANES)))
            .and_then(|index| self.visits.get(index))
            .is_some_and(|visit| {
                visit.block as usize == at.div_euclid(LANES)
                    && self
                        .survivors
                        .get(visit.survivor as usize)
                        .is_some_and(|survivor| survivor.group == place.group)
                    && lanes(visit.drawn).any(|lane| lane == at.rem_euclid(LANES))
            })
    }
}

const fn bit(slot: u32) -> u64 {
    1u64.wrapping_shl(slot)
}

pub(crate) fn in_chunks<T: Send>(
    pool: &ThreadPool,
    items: &mut [T],
    size: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) -> Result<(), RenderError> {
    pool.parallel_for_chunks(items, Grain::Fixed(size), f)
        .map_err(|_| RenderError::invalid("visibility", "a task of the pool failed"))
}

impl Candidate {
    /// What the group alone can say for its objects.
    fn test(&mut self, group: &Group, query: &Query) {
        let extent = &group.extent;
        let mut needs = Needs::default();
        if extent.any & query.layers.0 == 0 {
            self.verdict = Err(Reason::Layers);
            return;
        }
        needs.layers = extent.all & query.layers.0 == 0;
        let volume = &self.volume;
        let camera = volume.camera();
        // From the camera to the nearest and to the farthest point of the bounds.
        let near = (extent.lo - camera)
            .max(camera - extent.hi)
            .max(Vec3::ZERO)
            .length();
        let far = (camera - extent.lo)
            .abs()
            .max((extent.hi - camera).abs())
            .length();
        // Coarse steps, a factor of about 1.4, so that a slow camera rarely changes the order.
        self.depth = near.to_bits().wrapping_shr(22);
        if !query.enabled {
            self.verdict = Ok(needs);
            return;
        }
        let limits = (
            extent.limits.0.min(query.limit),
            extent.limits.1.min(query.limit),
        );
        if near > (limits.1 + extent.radius) * (1.0 + ROUND) {
            self.verdict = Err(Reason::Distance);
            return;
        }
        // Not for a NaN either.
        let within = far <= limits.0 * (1.0 - ROUND);
        needs.distance = !within;
        if query.min_size > 0.0 {
            let scale = scale(volume);
            let (near, far) = if volume.perspective() {
                (near, far)
            } else {
                (1.0, 1.0)
            };
            if extent.sizes.1 * scale < query.min_size * near * (1.0 - ROUND) {
                self.verdict = Err(Reason::Small);
                return;
            }
            let large = extent.sizes.0 * scale >= query.min_size * RETURN * far * (1.0 + ROUND);
            needs.small = !large;
        }
        let centre = (extent.lo + extent.hi) * 0.5;
        // The middle is rounded, so its distance to either side may be a little more than half.
        let half = (extent.hi - centre).max(centre - extent.lo);
        for (i, &[x, y, z, d]) in (0u32..).zip(volume.planes()) {
            let normal = Vec3::new(x, y, z);
            let distance = normal.dot(centre) + d;
            let reach = normal.abs().dot(LocalVolume::pad(centre, half));
            if distance + reach < 0.0 {
                self.verdict = Err(Reason::Frustum);
                return;
            }
            let inside = distance - reach >= 0.0;
            if !inside {
                needs.planes |= 1u8.wrapping_shl(i);
            }
        }
        self.verdict = Ok(needs);
    }
}

impl Visit {
    fn test(
        &mut self,
        block: &Block,
        survivor: &Survivor,
        query: &Query,
        marks: Option<(&[u64], &Tags)>,
    ) {
        let needs = survivor.needs;
        if needs.layers {
            self.in_layers = self.filled & block.in_layers(query.layers);
        }
        if needs.distance || needs.small {
            let distances = block.distances(survivor.volume.camera());
            if needs.distance {
                self.in_reach = self.filled & block.in_reach(&distances, query.limit);
            }
            if needs.small {
                let volume = &survivor.volume;
                let mut small = block.smaller(&distances, volume, query.min_size);
                if let Some((marks, tags)) = marks {
                    // Between the two thresholds an object stays what it was.
                    let between =
                        block.smaller(&distances, volume, query.min_size * RETURN) & !small;
                    for lane in lanes(between & self.filled) {
                        let slot = tags.slot.get(lane).copied().unwrap_or(0);
                        let was = marks
                            .get(slot as usize / 64)
                            .is_some_and(|word| word & bit(slot) != 0);
                        if was {
                            small |= 1u16.wrapping_shl(lane as u32);
                        }
                    }
                }
                self.large = self.filled & !small;
            }
        }
        self.drawn = self.in_layers & self.in_reach & self.large;
        if needs.planes != 0 && self.drawn != 0 {
            let planes = survivor.cut.get(..survivor.planes).unwrap_or_default();
            self.drawn &= block.within(planes);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Shared {
    pub set: CullSet,
    /// The levels of detail of the batches.
    pub lods: LodTable,
    views: Vec<ViewState>,
    /// The view that culls for all of them, and whose it was.
    frozen: Option<(CameraId, Query)>,
}

impl Shared {
    /// Puts the object of `owner` into the set or changes it there.
    pub(crate) fn put(
        &mut self,
        cx: &PrepareContext<'_>,
        owner: Owner,
        cell: u32,
        tile: Option<Tile>,
        item: &Item,
    ) -> Result<(), RenderError> {
        let old = self.set.set(cx, owner, cell, tile, item)?;
        let Some(new) = self.set.place(item.slot) else {
            return Ok(());
        };
        if old.is_none_or(|old| old.owner != owner) {
            for view in &mut self.views {
                view.mark(item.slot, false);
                view.renew(item.slot);
            }
        }
        if old.is_none_or(|old| old.group != new.group) {
            for view in &mut self.views {
                view.joined(item.slot, new.group);
            }
        }
        Ok(())
    }

    /// Takes the object in `slot` out.
    pub(crate) fn remove(&mut self, slot: u32) {
        let Some(place) = self.set.take(slot) else {
            return;
        };
        let empty = self.set.group(place.group).is_none_or(|g| g.len == 0);
        for view in &mut self.views {
            view.mark(slot, false);
            view.renew(slot);
            if empty && let Some(marked) = view.marked.get_mut(place.group as usize) {
                *marked = Marked::None;
            }
        }
    }

    /// The object in `slot` has another mesh: no view fades from the old one.
    pub(crate) fn renew(&mut self, slot: u32) {
        for view in &mut self.views {
            view.renew(slot);
        }
    }

    pub(crate) fn begin_views(&mut self) {
        self.set.measure();
        self.set.frame = self.set.frame.wrapping_add(1);
        for view in &mut self.views {
            view.away |= !view.asked;
            view.asked = false;
            view.index = None;
            view.query = None;
        }
    }

    pub(crate) fn forget(&mut self, camera: CameraId) {
        self.views
            .retain(|view| view.viewer != Viewer::Camera(camera));
    }

    /// The view that culls for everybody while `camera` is frozen.
    pub(crate) fn freeze(&mut self, camera: Option<CameraId>, queries: &[(CameraId, Query)]) {
        let Some(camera) = camera else {
            self.frozen = None;
            return;
        };
        if self.frozen.is_none_or(|(of, _)| of != camera) {
            self.frozen = queries.iter().find(|(of, _)| *of == camera).copied();
        }
    }

    /// Asks what `camera` sees in the view `index`. Returns where [`view`](Self::view) has it after
    /// [`update`](Self::update).
    pub(crate) fn ask(
        &mut self,
        camera: CameraId,
        index: ViewIndex,
        query: &Query,
    ) -> Result<usize, RenderError> {
        let query = self.frozen.as_ref().map_or(*query, |(_, frozen)| *frozen);
        self.ask_for(Viewer::Camera(camera), usize::MAX, Some(index), query)
    }

    /// Asks what the tile `number` of a shadow map sees, frozen or not. `hint` is where it was.
    pub(crate) fn ask_shadow(
        &mut self,
        number: u32,
        hint: usize,
        query: Query,
    ) -> Result<usize, RenderError> {
        self.ask_for(Viewer::Shadow(number), hint, None, query)
    }

    fn ask_for(
        &mut self,
        viewer: Viewer,
        hint: usize,
        index: Option<ViewIndex>,
        query: Query,
    ) -> Result<usize, RenderError> {
        let hinted = self.views.get(hint).filter(|view| view.viewer == viewer);
        let found = hinted.map(|_| hint);
        let search = || self.views.iter().position(|view| view.viewer == viewer);
        let at = match found.or_else(search) {
            Some(at) => at,
            None => {
                self.views
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(size_of::<ViewState>()))?;
                self.views.push(ViewState::new(viewer));
                self.views.len().saturating_sub(1)
            }
        };
        if let Some(view) = self.views.get_mut(at) {
            view.asked = true;
            view.index = index;
            view.query = Some(query);
        }
        Ok(at)
    }

    /// Finds what the views see; `order` has the batches in their order. A view takes nothing from
    /// another one, so they are found side by side when that is worth it.
    pub(crate) fn update(
        &mut self,
        cx: &PrepareContext<'_>,
        order: &[u32],
    ) -> Result<(), RenderError> {
        let (set, lods) = (&self.set, &self.lods);
        let (poses, revision) = (cx.poses_revision(), lods.revision());
        let changed = |view: &&ViewState| {
            view.query
                .is_some_and(|query| view.of != Some((query, set.revision, poses, revision)))
        };
        let asked = self.views.iter().filter(changed).count();
        let together = asked > 1 && asked.saturating_mul(set.places.len()) >= VIEWS_TOGETHER;
        let pool = (!together).then(|| cx.pool());
        let update = |_: usize, views: &mut [ViewState]| {
            for view in views {
                if let Some(query) = view.query.take() {
                    view.error = view.update(cx, set, lods, order, &query, pool).err();
                }
            }
        };
        if together {
            in_chunks(cx.pool(), &mut self.views, 1, update)?;
        } else {
            update(0, &mut self.views);
        }
        let error = self.views.iter_mut().find_map(|view| view.error.take());
        error.map_or(Ok(()), Err)
    }

    /// Finds the order of the transparent objects in the view at `at`: `over_list` and `over_runs`.
    pub(crate) fn sort_over(
        &mut self,
        at: usize,
        blends: impl Fn(u32) -> bool,
    ) -> Result<(), RenderError> {
        match self.views.get_mut(at) {
            Some(view) => view.sort_over(&self.set, blends),
            None => Ok(()),
        }
    }

    /// Calls `note` with each batch that a view of this frame draws as a picture, and with those that it wants to: then
    /// with true.
    pub(crate) fn pictures(&self, mut note: impl FnMut(u32, bool)) {
        for view in self.views.iter().filter(|view| view.asked) {
            for run in &view.runs {
                if self.lods.is_picture(run.batch, run.level) {
                    note(run.batch, false);
                }
            }
            for (first, &word) in (0u32..).step_by(64).zip(&view.wants) {
                let mut left = word;
                while left != 0 {
                    note(first.saturating_add(left.trailing_zeros()), true);
                    left &= left.wrapping_sub(1);
                }
            }
        }
    }

    /// Notes in `out`, by batch, a bit for each level that a view or a shadow of this frame draws of it.
    pub(crate) fn levels(&self, batches: usize, out: &mut Vec<u8>) -> Result<(), RenderError> {
        out.clear();
        out.try_reserve(batches)
            .map_err(|_| RenderError::out_of_memory(batches))?;
        out.resize(batches, 0);
        for view in self.views.iter().filter(|view| view.asked) {
            for run in &view.runs {
                if let Some(levels) = out.get_mut(run.batch as usize) {
                    *levels |= 1u8.wrapping_shl(run.level.into());
                }
            }
        }
        Ok(())
    }

    /// What the list of the view at `at` depends on. The same value again: nothing in it has changed.
    pub(crate) fn state_of(&self, at: usize) -> (u64, u64) {
        let written = self.views.get(at).map_or(0, |view| view.written);
        (written, self.set.revision)
    }

    /// Whether shadow maps draw the object in `slot` where they see it, and the slot of its material if
    /// that has holes.
    pub(crate) fn set_casts(&mut self, slot: u32, casts: bool, holed: Option<u32>) {
        if let Some(caster) = self.set.casters.get_mut(slot as usize) {
            *caster = casts;
        }
        if let Some(material) = self.set.holed.get_mut(slot as usize) {
            *material = holed.map_or(0, |slot| slot.saturating_add(1));
        }
    }

    /// The object in `slot`.
    pub(crate) fn owner_of(&self, slot: u32) -> Option<Owner> {
        Some(self.set.place(slot)?.owner)
    }

    /// The slot of the material of the object in `slot`, if that has holes.
    pub(crate) fn holed(&self, slot: u32) -> Option<u32> {
        self.set.holed.get(slot as usize)?.checked_sub(1)
    }

    /// The frame of the object in `slot`, and the box and the sphere there by which it is left out of views. None if
    /// it is in all of them.
    pub(crate) fn bounds(&self, slot: u32) -> Option<(Option<SpatialFrameId>, DVec3, Vec3, f32)> {
        let place = self.set.place(slot)?;
        let group = self.set.group(place.group)?;
        let item = group.get(place.at as usize)?;
        let home = self.set.homes.get(group.home as usize)?;
        let centre = group.centre + item.centre.as_dvec3();
        (!item.always).then_some((home.frame, centre, item.half, item.radius))
    }

    /// The frame of the object in `slot`.
    pub(crate) fn home(&self, slot: u32) -> Option<SpatialFrameId> {
        let group = self.set.group(self.set.place(slot)?.group)?;
        self.set.homes.get(group.home as usize)?.frame
    }

    /// The number of this frame, for [`Self::rests`].
    pub(crate) const fn frame(&self) -> u64 {
        self.set.frame
    }

    /// Whether the object in `slot` had not changed for long in `frame`, or a later one if nothing changed since.
    pub(crate) fn rests(&self, slot: u32, frame: u64) -> bool {
        self.set
            .rests
            .get(slot as usize)
            .is_some_and(|rest| rest.at(frame))
    }

    /// The revision that changed the object in `slot` last.
    pub(crate) fn changed(&self, slot: u32) -> u64 {
        self.set.changed.get(slot as usize).copied().unwrap_or(0)
    }

    pub(crate) fn view(&self, at: usize) -> Option<&ViewState> {
        self.views.get(at)
    }

    /// Whether a view of this frame draws the object in `slot`.
    pub(crate) fn drawn(&self, slot: u32) -> bool {
        self.set.place(slot).is_some_and(|place| {
            self.views
                .iter()
                .any(|view| view.asked && view.draws(place))
        })
    }
}

/// Which mesh instances the last frame drew, in every view (DECISIONS.md #81). `Scene3d` leaves it
/// in the frame table: the engine reads it after a frame with
/// [`Renderer::frame_data`](pragma_renderer_core::Renderer::frame_data), a feature that comes
/// after `Scene3d` with [`PrepareContext::table`] and its passes with
/// [`PassContext::data`](pragma_renderer_core::PassContext::data).
///
/// To animate only what is seen, remember that a skinned object is looked for where its last
/// palette puts it: give one that is hidden a new palette now and then.
///
/// ```
/// use pragma_renderer_3d::{MeshInstanceId, VisibleObjects};
/// use pragma_renderer_core::Renderer;
///
/// fn animate(renderer: &Renderer, actors: &[MeshInstanceId]) {
///     let Some(visible) = renderer.frame_data::<VisibleObjects>() else {
///         return; // Before the first frame.
///     };
///     for actor in actors.iter().filter(|actor| visible.contains(**actor)) {
///         // Its next pose.
///         let _ = actor;
///     }
/// }
/// ```
#[derive(Debug, Clone, Default)]
pub struct VisibleObjects(pub(crate) Arc<Shared>);

impl VisibleObjects {
    /// Whether any view of the frame drew `instance`.
    #[must_use]
    pub fn contains(&self, instance: MeshInstanceId) -> bool {
        self.place(instance)
            .is_some_and(|place| self.views().any(|view| view.state.draws(place)))
    }

    /// Whether a shadow map of the frame has `instance`: its shadow may be seen while it is not. An actor
    /// that is animated only while it is seen should move then too.
    #[must_use]
    pub fn casts(&self, instance: MeshInstanceId) -> bool {
        let set = &self.0.set;
        let slot = set.slots.get(instance.raw().index() as usize).copied();
        let caster = slot.flatten().is_some_and(|(id, slot)| {
            id == instance && set.casters.get(slot as usize).is_some_and(|caster| *caster)
        });
        caster
            && self.place(instance).is_some_and(|place| {
                let mut views = self.0.views.iter();
                views.any(|view| {
                    view.asked && matches!(view.viewer, Viewer::Shadow(_)) && view.draws(place)
                })
            })
    }

    /// The views of the cameras of the frame.
    pub fn views(&self) -> impl Iterator<Item = VisibleInView<'_>> {
        self.0.views.iter().filter_map(|state| {
            Some(VisibleInView {
                set: &self.0.set,
                state,
                index: state.index?,
                camera: match state.viewer {
                    Viewer::Camera(camera) => camera,
                    Viewer::Shadow(_) => return None,
                },
            })
        })
    }

    /// The view with this index.
    #[must_use]
    pub fn view(&self, index: ViewIndex) -> Option<VisibleInView<'_>> {
        self.views().find(|view| view.index == index)
    }

    /// The view of `camera`.
    #[must_use]
    pub fn camera(&self, camera: CameraId) -> Option<VisibleInView<'_>> {
        self.views().find(|view| view.camera == camera)
    }

    /// Every mesh instance that a view might draw, whether one did or not, and what
    /// [`PrepareContext::list_objects`] takes for it: for lists of one's own, such as those that a
    /// shader culls, or for the instances of an acceleration structure. In no particular order, which
    /// stays the same while no instance comes or goes. Hidden instances (`visible` off) and those
    /// whose mesh is not uploaded are not in it.
    ///
    /// ```
    /// use pragma_renderer_3d::VisibleObjects;
    /// use pragma_renderer_core::{Listed, PrepareContext, RenderError, ViewIndex};
    ///
    /// /// In `prepare` of a feature after `Scene3d`: the instances of everything, in one view.
    /// fn everything(
    ///     cx: &mut PrepareContext<'_>,
    ///     view: ViewIndex,
    ///     all: &mut Vec<Listed>,
    /// ) -> Result<std::ops::Range<u32>, RenderError> {
    ///     all.clear();
    ///     if let Some(objects) = cx.table().get::<VisibleObjects>() {
    ///         all.extend(objects.resident().map(|(_, listed)| listed));
    ///     }
    ///     cx.list_objects(view, all)
    /// }
    /// ```
    pub fn resident(&self) -> impl Iterator<Item = (MeshInstanceId, Listed)> + '_ {
        let set = &self.0.set;
        set.slots.iter().flatten().filter_map(|&(id, slot)| {
            let cell = set.group(set.place(slot)?.group)?.cell;
            Some((id, Listed { slot, cell }))
        })
    }

    /// As [`resident`](Self::resident), the instances of the groups, each with its number in its group.
    pub fn resident_in_groups(
        &self,
    ) -> impl Iterator<Item = ((InstanceGroupId, u32), Listed)> + '_ {
        let set = &self.0.set;
        (0u32..)
            .zip(&set.places)
            .filter_map(|(slot, place)| match (*place)? {
                Place {
                    group,
                    owner: Owner::Group(id, at),
                    ..
                } => {
                    let cell = set.group(group)?.cell;
                    Some(((id, at), Listed { slot, cell }))
                }
                _ => None,
            })
    }

    fn place(&self, instance: MeshInstanceId) -> Option<Place> {
        place(&self.0.set, instance)
    }
}

fn place(set: &CullSet, instance: MeshInstanceId) -> Option<Place> {
    let (id, slot) = (*set.slots.get(instance.raw().index() as usize)?)?;
    (id == instance).then(|| set.place(slot)).flatten()
}

/// What one view drew, from [`VisibleObjects`].
#[derive(Debug, Clone, Copy)]
pub struct VisibleInView<'a> {
    set: &'a CullSet,
    state: &'a ViewState,
    index: ViewIndex,
    camera: CameraId,
}

impl<'a> VisibleInView<'a> {
    /// The view.
    #[must_use]
    pub const fn index(&self) -> ViewIndex {
        self.index
    }

    /// Its camera.
    #[must_use]
    pub const fn camera(&self) -> CameraId {
        self.camera
    }

    /// How the objects were sorted out.
    #[must_use]
    pub const fn counts(&self) -> CullCounts {
        self.state.counts
    }

    /// The levels of detail of the drawn objects.
    #[must_use]
    pub const fn lods(&self) -> LodCounts {
        self.state.lod_counts
    }

    /// The level of detail with which the view drew `instance`, 0 for the finest or for a mesh
    /// without levels; the new one while it changes. `None` when the view did not draw it.
    #[must_use]
    pub fn level(&self, instance: MeshInstanceId) -> Option<usize> {
        let place = place(self.set, instance).filter(|place| self.state.draws(*place))?;
        let item = self.set.group(place.group)?.get(place.at as usize)?;
        let look = self.state.looks.get(item.slot as usize);
        Some(
            look.filter(|_| item.sphere.is_some())
                .map_or(0, |look| look.level().into()),
        )
    }

    /// The mesh instances, in the order in which they are drawn.
    pub fn instances(&self) -> impl Iterator<Item = MeshInstanceId> + use<'a> {
        let set = self.set;
        self.state
            .list
            .iter()
            .filter(|[word, _]| !is_old(*word))
            .filter_map(move |[word, _]| match set.place(slot_of(*word))?.owner {
                Owner::Mesh(id) => Some(id),
                Owner::Group(..) => None,
            })
    }

    /// The instances of groups, each with its number in its group and its level of detail as
    /// [`level`](Self::level) has it, in the order in which they are drawn.
    pub fn group_instances(&self) -> impl Iterator<Item = (InstanceGroupId, u32, usize)> + use<'a> {
        let (set, state) = (self.set, self.state);
        state.runs.iter().flat_map(move |run| {
            let entries = run.first as usize..run.first.saturating_add(run.count) as usize;
            let entries = state.list.get(entries).unwrap_or_default().iter();
            entries
                .filter(|[word, _]| !is_old(*word))
                .filter_map(move |[word, _]| match set.place(slot_of(*word))?.owner {
                    Owner::Mesh(_) => None,
                    Owner::Group(id, at) => Some((id, at, run.level.into())),
                })
        })
    }

    /// Whether the view drew `instance`.
    #[must_use]
    pub fn contains(&self, instance: MeshInstanceId) -> bool {
        place(self.set, instance).is_some_and(|place| self.state.draws(place))
    }
}
