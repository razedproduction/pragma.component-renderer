//! Many of one kind (DECISIONS.md #33, #203): one mesh and one material at any number of places.
//!
//! An instance is an object like all others: a slot among the resident objects, and an entry in what the views
//! look through. So shadows, levels of detail, motion, picking and every material work as they do for a mesh
//! instance. What a group saves is all that a [`MeshInstance`] has of its own: its commands, its state and
//! its look-ups; and its instances are sorted into the tiles of a grid that fits their number, so that a view
//! leaves out most of them at once.

use std::collections::HashMap;

use pragma_math::{DVec3, LargeTransform, Transform, Vec3, scalar};
use pragma_renderer_core::{
    AssetError, CELL_SIZE, Cell, IdTable, LinearRgba, MaterialId, MeshId, OBJECT_SIZE,
    PrepareContext, RenderError, RenderLayers, SpatialFrameId, cell_centre, define_id,
};

use crate::MeshInstance;
use crate::batch::{BatchTable, Casting, Key};
use crate::material::Materials;
use crate::motion::{Motion, Now};
use crate::object::{Shape, distance_limit, frame_box, sphere, write_object};
use crate::visibility::{Item, Owner, Shared, Tile, in_chunks};

define_id!(
    /// An instance group made with [`Scene3dCommands::spawn_group`](crate::Scene3dCommands::spawn_group).
    InstanceGroupId,
    "instance group"
);

/// As many instances as a tile has at the most where they are spread evenly. With fewer, tests of tiles cost more
/// than the tests of instances that they save.
const PER_TILE: usize = 1024;
/// The finest grid: a cell halved this many times, tiles of 1.6 cm.
const MAX_STEP: u8 = 16;
/// Instances that are found out about at once, and in a task of the pool.
const AT_ONCE: usize = 4096;
const CHUNK: usize = 256;
/// With fewer the calling thread is done before workers would help.
const ALONE: usize = 1024;

/// A mesh drawn with one material at many places: grass, stones, a crowd of machines, the parts of a level.
/// Its [`GroupInstance`]s are given with
/// [`set_group_instances`](crate::Scene3dCommands::set_group_instances), all or a range of them.
///
/// Views cull each instance, choose its level of detail, and give it shadows and motion as they do with
/// a [`MeshInstance`]. What instances have in common is here. To move a whole group, put it into
/// a [spatial frame](Self::frame) and move that, which costs nothing for each instance; another
/// [`transform`](Self::transform) writes every one of them again.
///
/// A skinned mesh cannot be in a group: the renderer leaves it out with a warning.
///
/// ```
/// use pragma_renderer_3d::{GroupInstance, InstanceGroup, Scene3dCommands};
/// use pragma_renderer_core::pragma_math::{Transform, Vec3};
/// use pragma_renderer_core::{IdSpace, LargeTransform, LinearRgba, MaterialId, MeshId, SceneCommands};
///
/// let ids = IdSpace::new();
/// let mut commands = SceneCommands::new(&ids);
/// let (mesh, material): (MeshId, MaterialId) = (ids.reserve(), ids.reserve());
/// let stones = commands.spawn_group(InstanceGroup::new(mesh, material, LargeTransform::IDENTITY));
/// let places: Vec<_> = (0..1000)
///     .map(|i| GroupInstance::at(Vec3::new(i as f32, 0.0, 0.0)))
///     .collect();
/// commands.set_group_instances(stones, 0, &places)?;
/// // Later: another one instead of the eighth.
/// let mossy = GroupInstance {
///     color: LinearRgba::new(0.4, 0.8, 0.3, 1.0),
///     ..GroupInstance::new(Transform::from_translation(Vec3::Y))
/// };
/// commands.set_group_instances(stones, 7, &[mossy])?;
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InstanceGroup {
    /// The mesh; nothing is drawn until it is ready.
    pub mesh: MeshId,
    /// The material; nothing is drawn while it does not exist.
    pub material: MaterialId,
    /// Where the group is in its [`frame`](Self::frame): the transforms of the instances are relative to it. Its
    /// scale is the same in all directions.
    pub transform: LargeTransform,
    /// The spatial frame that it moves with; the world when `None`.
    pub frame: Option<SpatialFrameId>,
    /// Whether it is drawn.
    pub visible: bool,
    /// The [object id](MeshInstance::object) of the instances that have none of their own.
    pub object: u64,
    /// As [`MeshInstance::layers`].
    pub layers: RenderLayers,
    /// As [`MeshInstance::draw_distance`], for each instance.
    pub draw_distance: Option<f32>,
    /// As [`MeshInstance::always_draw`].
    pub always_draw: bool,
    /// As [`MeshInstance::cast_shadows`].
    pub cast_shadows: bool,
    /// As [`MeshInstance::receive_shadows`].
    pub receive_shadows: bool,
    /// As [`MeshInstance::is_static`].
    pub is_static: bool,
}

impl InstanceGroup {
    /// A visible group.
    #[must_use]
    pub const fn new(mesh: MeshId, material: MaterialId, transform: LargeTransform) -> Self {
        let MeshInstance {
            frame,
            visible,
            object,
            layers,
            draw_distance,
            always_draw,
            cast_shadows,
            receive_shadows,
            is_static,
            ..
        } = MeshInstance::new(mesh, material, transform);
        Self {
            mesh,
            material,
            transform,
            frame,
            visible,
            object,
            layers,
            draw_distance,
            always_draw,
            cast_shadows,
            receive_shadows,
            is_static,
        }
    }

    /// The group placed in the spatial frame `frame`.
    #[must_use]
    pub const fn in_frame(mut self, frame: SpatialFrameId) -> Self {
        self.frame = Some(frame);
        self
    }

    /// The group with the stable object id `object`.
    #[must_use]
    pub const fn with_object(mut self, object: u64) -> Self {
        self.object = object;
        self
    }

    /// An instance of it as a mesh instance: what it looks like if it leaves the group. Its color is not in it.
    #[must_use]
    pub fn instance(&self, instance: &GroupInstance) -> MeshInstance {
        MeshInstance {
            mesh: self.mesh,
            material: self.material,
            transform: self.transform.mul_transform(instance.transform),
            frame: self.frame,
            visible: self.visible,
            object: match instance.object {
                0 => self.object,
                own => own,
            },
            layers: self.layers,
            draw_distance: self.draw_distance,
            always_draw: self.always_draw,
            cast_shadows: self.cast_shadows,
            receive_shadows: self.receive_shadows,
            is_static: self.is_static,
        }
    }

    fn validate(&self) -> Result<(), RenderError> {
        let error = |what| Err(RenderError::invalid("instance group", what));
        let scale = self.transform.scale;
        if !self.transform.is_finite() {
            return error("a transform that is not finite");
        }
        if scale.x != scale.y || scale.x != scale.z {
            return error("a scale that is not the same in all directions");
        }
        Ok(())
    }
}

/// One of an [`InstanceGroup`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroupInstance {
    /// Relative to the group's [`transform`](InstanceGroup::transform).
    pub transform: Transform,
    /// Multiplies the base color of the material. Each part counts from 0 to 1 and is kept in 256 steps; the
    /// alpha is not used.
    pub color: LinearRgba,
    /// A number from 0 to 1 for a [material type](crate::MaterialType) or another shader, which reads it with
    /// `object_variation` of `pragma.draw3d`: how withered, how far along its swing. Kept in 256 steps. The
    /// built-in material does not use it.
    pub variation: f32,
    /// An object id of its own, or 0 for that of the group: see [`MeshInstance::object`].
    pub object: u64,
}

impl GroupInstance {
    /// An instance in the color of its material.
    #[must_use]
    pub const fn new(transform: Transform) -> Self {
        Self {
            transform,
            color: LinearRgba::WHITE,
            variation: 0.0,
            object: 0,
        }
    }

    /// An instance that is only put somewhere.
    #[must_use]
    pub const fn at(place: Vec3) -> Self {
        Self::new(Transform::from_translation(place))
    }

    /// The last word of `ObjectData`: nothing at all for white without a variation, so that what has no color
    /// is as it was before there were some. `instance_tint` in `draw3d.slang` reads it.
    fn look(&self) -> u32 {
        // The square root spreads the steps as the eye does. A NaN counts as 1.
        let part = |v: f32| {
            let v = if v.is_nan() { 1.0 } else { v.clamp(0.0, 1.0) };
            scalar::round((1.0 - scalar::sqrt(v)) * 255.0) as u32
        };
        let variation = if self.variation.is_nan() {
            0.0
        } else {
            self.variation.clamp(0.0, 1.0)
        };
        let LinearRgba { r, g, b, .. } = self.color;
        part(r)
            | part(g).wrapping_shl(8)
            | part(b).wrapping_shl(16)
            | (scalar::round(variation * 255.0) as u32).wrapping_shl(24)
    }
}

/// A command that changes a group, in the order of their recording.
#[derive(Debug, Clone, Copy)]
pub(crate) enum GroupCommand {
    Set(InstanceGroupId, InstanceGroup),
    /// The next `count` commands are its instances from `first` on.
    Range {
        id: InstanceGroupId,
        first: u32,
        count: usize,
    },
    Instance(GroupInstance),
    Truncate(InstanceGroupId, u32),
    Despawn(InstanceGroupId),
}

pub(crate) fn check_instances(first: u32, instances: &[GroupInstance]) -> Result<(), AssetError> {
    let end = u32::try_from(instances.len())
        .ok()
        .and_then(|count| first.checked_add(count));
    if end.is_none() {
        return Err(AssetError::TooManyInstances(instances.len()));
    }
    if !instances.iter().all(|one| one.transform.is_finite()) {
        return Err(AssetError::NotFinite("instances"));
    }
    Ok(())
}

/// What an instance has on the device.
#[derive(Debug, Clone, Copy)]
struct Held {
    slot: u32,
    /// Its place in [`Entry::cells`].
    cell: u32,
    /// Its own object index; 0 without one.
    index: u32,
}

/// A cell with instances of the group.
#[derive(Debug)]
struct InCell {
    cell: Cell,
    centre: DVec3,
    users: u32,
}

#[derive(Debug, Default)]
enum State {
    /// Not visible, or without instances.
    #[default]
    Hidden,
    Drawn,
    /// Its mesh or material does not exist yet, or no more.
    Waiting,
    Refused(RenderError),
}

#[derive(Debug)]
struct Entry {
    group: InstanceGroup,
    instances: Vec<GroupInstance>,
    state: State,
    /// Whether it waits in [`Groups::dirty`].
    dirty: bool,
    /// All instances must be written, or these ranges of them.
    all: bool,
    ranges: Vec<(u32, u32)>,
    /// What is on the device, while it is drawn: of the first instances.
    held: Vec<Held>,
    cells: Vec<Option<InCell>>,
    free_cells: Vec<u32>,
    lookup: HashMap<[u64; 3], u32>,
    /// The frame that the cells are in.
    placed: Option<SpatialFrameId>,
    material: Option<(MaterialId, u32)>,
    batch: Option<(Key, u32)>,
    mesh: u64,
    /// The object id that `index` is held for.
    object: (u64, u32),
    /// How often a cell is halved, and the box around the places of all instances that it was chosen for.
    step: u8,
    reach: (Vec3, Vec3),
    /// By instance, the last frame in which its motion was noted.
    noted: Vec<u32>,
}

impl Entry {
    fn new(group: InstanceGroup) -> Self {
        Self {
            group,
            instances: Vec::new(),
            state: State::Hidden,
            dirty: false,
            all: true,
            ranges: Vec::new(),
            held: Vec::new(),
            cells: Vec::new(),
            free_cells: Vec::new(),
            lookup: HashMap::new(),
            placed: None,
            material: None,
            batch: None,
            mesh: 0,
            object: (0, 0),
            step: 0,
            reach: NOWHERE,
            noted: Vec::new(),
        }
    }

    /// Before a command changes the instances from `first` to `end`.
    fn note(&mut self, id: InstanceGroupId, motion: &mut Motion, first: usize, end: usize) {
        let end = end.min(self.held.len());
        if let Some(instances) = self.instances.get(first..end) {
            motion.moves_group(id, &self.group, instances, first, &mut self.noted);
        }
    }

    /// Notes that instances are other ones.
    fn changed(&mut self, first: u32, end: u32) -> Result<(), RenderError> {
        if self.all || first >= end {
            return Ok(());
        }
        match self.ranges.last_mut() {
            Some((_, last)) if *last == first => *last = end,
            _ => {
                self.ranges
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(size_of::<(u32, u32)>()))?;
                self.ranges.push((first, end));
            }
        }
        Ok(())
    }

    /// The place of the cell around `centre` in `cells`, with one user more.
    fn enter(&mut self, cx: &mut PrepareContext<'_>, centre: DVec3) -> Result<u32, RenderError> {
        let key = centre.to_array().map(f64::to_bits);
        if let Some(&at) = self.lookup.get(&key) {
            if let Some(Some(entry)) = self.cells.get_mut(at as usize) {
                entry.users = entry.users.saturating_add(1);
            }
            return Ok(at);
        }
        let full = |_| RenderError::out_of_memory(size_of::<InCell>());
        self.lookup.try_reserve(1).map_err(full)?;
        self.cells.try_reserve(1).map_err(full)?;
        // Room to give all of them back.
        let room = self.cells.len().saturating_add(1);
        self.free_cells
            .try_reserve(room.saturating_sub(self.free_cells.len()))
            .map_err(full)?;
        let mut cell = None;
        let centre = cx.enter_cell(&mut cell, self.placed, centre)?;
        let entry = cell.map(|cell| InCell {
            cell,
            centre,
            users: 1,
        });
        let at = match self.free_cells.pop() {
            Some(at) => {
                if let Some(place) = self.cells.get_mut(at as usize) {
                    *place = entry;
                }
                at
            }
            None => {
                let at = self.cells.len() as u32; // As many as cells in all, at the most.
                self.cells.push(entry);
                at
            }
        };
        self.lookup.insert(key, at);
        Ok(at)
    }

    fn leave(&mut self, cx: &mut PrepareContext<'_>, at: u32) {
        let Some(place) = self.cells.get_mut(at as usize) else {
            return;
        };
        if let Some(entry) = place {
            entry.users = entry.users.saturating_sub(1);
            if entry.users > 0 {
                return;
            }
        }
        if let Some(entry) = place.take() {
            let key = entry.centre.to_array().map(f64::to_bits);
            self.lookup.remove(&key);
            self.free_cells.push(at);
            cx.leave_cell(entry.cell);
        }
    }

    /// Takes the last instances off the device, down to `len`.
    fn cut(&mut self, cx: &mut PrepareContext<'_>, visible: &mut Shared, len: usize) {
        while self.held.len() > len {
            let Some(held) = self.held.pop() else {
                break;
            };
            visible.remove(held.slot);
            cx.objects().remove(held.slot);
            cx.release_object_index(held.index);
            self.leave(cx, held.cell);
        }
    }

    /// Takes the group off the device. Returns whether there was something.
    fn lift(&mut self, cx: &mut PrepareContext<'_>, parts: &mut Parts<'_>) -> bool {
        let had = self.batch.is_some();
        self.cut(cx, parts.visible, 0);
        if let Some((_, batch)) = self.batch.take() {
            parts.batches.release(batch);
        }
        if let Some((material, _)) = self.material.take() {
            parts.materials.release(cx, material);
        }
        cx.release_object_index(self.object.1);
        self.object = (0, 0);
        self.all = true;
        self.ranges.clear();
        had
    }

    /// Brings the group on the device up to date.
    fn write(
        &mut self,
        cx: &mut PrepareContext<'_>,
        parts: &mut Parts<'_>,
        id: InstanceGroupId,
        work: &mut Vec<Work>,
    ) -> Result<(), RenderError> {
        let group = self.group;
        group.validate()?;
        let Some(mesh) = cx.assets().mesh(group.mesh).copied() else {
            return Ok(());
        };
        if mesh.required_joints != 0 {
            return Err(RenderError::invalid("instance group", "a skinned mesh"));
        }
        if cx.frame_pose(group.frame).is_none() {
            return Err(RenderError::invalid(
                "spatial frame",
                "removed, in a circle or nested too deep",
            ));
        }
        if self.placed != group.frame {
            self.lift(cx, parts);
            self.placed = group.frame;
        }
        self.cut(cx, parts.visible, self.instances.len());
        let limits = *cx.device().limits();
        let more = self.instances.len().saturating_sub(self.held.len());
        let room = cx.objects().room(&limits);
        if more as u64 > room {
            return Err(RenderError::limit_exceeded(
                "objects on the device",
                more as u64,
                room,
            ));
        }
        self.held
            .try_reserve(more)
            .map_err(|_| RenderError::out_of_memory(more.saturating_mul(size_of::<Held>())))?;

        let slot = parts.materials.hold(cx, group.material)?;
        if let Some((old, before)) = self.material.replace((group.material, slot)) {
            parts.materials.release(cx, old);
            self.all |= before != slot;
        }
        if self.object.0 != group.object {
            let index = cx.hold_object_index(group.object);
            cx.release_object_index(self.object.1);
            self.object = (group.object, index);
            self.all = true;
        }
        let Some((kind, textures, cut)) = parts.materials.set(group.material) else {
            return Ok(());
        };
        let key = Key {
            cut,
            kind,
            pipeline: (false, !mesh.compact),
            textures,
            mesh: group.mesh,
            morph: None,
            impostor: Key::pictured(&mesh, group.material, kind, cut),
            shadows: Casting {
                casts: group.cast_shadows,
                receives: group.receive_shadows,
                still: group.is_static,
            },
        };
        if self.batch.is_none_or(|(old, _)| old != key) {
            let held = parts.batches.hold(key);
            if let Some((_, old)) = self.batch.take() {
                parts.batches.release(old);
            }
            *parts.stale = true;
            self.batch = Some((key, held?));
            self.all = true;
        }
        let renewed = std::mem::replace(&mut self.mesh, mesh.revision) != mesh.revision;
        self.all |= renewed;
        self.choose_step(&group);

        let count = self.instances.len() as u32; // `check_instances`
        if std::mem::take(&mut self.all) {
            self.ranges.clear();
            self.ranges
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(size_of::<(u32, u32)>()))?;
            self.ranges.push((0, count));
        }
        // In their order, and none of them twice.
        self.ranges.sort_unstable();
        let holed = key.cut.holed().then_some(slot);
        let casts = key.casts().is_some();
        let shape = Shape {
            bounds: mesh.bounds,
            compact: mesh.compact,
            skinned: false,
        };
        let batch = self.batch.map_or(0, |(_, batch)| batch);
        let leveled = key.impostor.is_some() || !mesh.lods().is_empty();
        let mut done = 0;
        let ranges = std::mem::take(&mut self.ranges);
        let mut result = Ok(());
        'all: for &(first, end) in &ranges {
            let mut at = first.max(done) as usize;
            let end = end.min(count);
            done = done.max(end);
            while at < end as usize {
                let next = at.saturating_add(AT_ONCE).min(end as usize);
                let (step, index) = (self.step, self.object.1);
                let instances = self.instances.get(at..next).unwrap_or_default();
                result = find_out(cx, work, instances, |one, out| {
                    out.find(&group, one, &shape, [index, slot], leveled, step);
                });
                for (at, found) in (at..).zip(work.iter()) {
                    result = result.and_then(|()| {
                        self.put(cx, parts, id, at, found, batch, renewed)?;
                        let slot = self.held.get(at).map_or(0, |held| held.slot);
                        parts.visible.set_casts(slot, casts, holed);
                        Ok(())
                    });
                    if result.is_err() {
                        break 'all;
                    }
                }
                at = next;
            }
        }
        self.ranges = ranges;
        self.ranges.clear();
        result
    }

    /// Writes the instance at `at`, which is on the device or the first that is not.
    #[expect(clippy::too_many_arguments, reason = "one caller")]
    fn put(
        &mut self,
        cx: &mut PrepareContext<'_>,
        parts: &mut Parts<'_>,
        id: InstanceGroupId,
        at: usize,
        found: &Work,
        batch: u32,
        renewed: bool,
    ) -> Result<(), RenderError> {
        if !found.centre.is_finite() {
            return Err(RenderError::invalid("position", "not finite"));
        }
        let old = self.held.get(at).copied();
        // An own object id is rare.
        let mut bytes = found.bytes;
        let mut index = 0;
        if found.object != 0 {
            index = cx.hold_object_index(found.object);
            if let Some(word) = bytes.get_mut(OBJECT_INDEX) {
                word.copy_from_slice(&index.to_le_bytes());
            }
        }
        if let Some(old) = old {
            cx.release_object_index(old.index);
        }
        let stays = old.map(|old| old.cell).filter(|&at| {
            let cell = self.cells.get(at as usize).and_then(Option::as_ref);
            cell.is_some_and(|cell| cell.centre == found.centre)
        });
        let slot = match old {
            Some(old) => {
                cx.objects().write(old.slot, 0, &bytes);
                old.slot
            }
            None => {
                let limits = *cx.device().limits();
                match cx.objects().insert(&bytes, &limits) {
                    Ok(slot) => slot,
                    Err(error) => {
                        cx.release_object_index(index);
                        return Err(error);
                    }
                }
            }
        };
        let cell = match stays {
            Some(cell) => Ok(cell),
            None => self.enter(cx, found.centre),
        };
        let cell = match (cell, old) {
            (Ok(cell), Some(old)) => {
                if stays.is_none() {
                    self.leave(cx, old.cell);
                }
                cell
            }
            (Ok(cell), None) => cell,
            (Err(error), Some(_)) => {
                // It keeps what it had, less its index.
                if let Some(held) = self.held.get_mut(at) {
                    held.index = index;
                }
                return Err(error);
            }
            (Err(error), None) => {
                cx.objects().remove(slot);
                cx.release_object_index(index);
                return Err(error);
            }
        };
        let held = Held { slot, cell, index };
        match self.held.get_mut(at) {
            Some(place) => *place = held,
            None => self.held.push(held), // Reserved.
        }
        let Some(Some(place)) = self.cells.get(cell as usize) else {
            return Ok(());
        };
        let cell = place.cell.index();
        let tile = Tile {
            group: id,
            cell,
            step: self.step,
            at: found.tile,
        };
        if renewed {
            parts.visible.renew(slot);
        }
        let item = Item {
            slot,
            batch,
            ..found.item
        };
        let owner = Owner::Group(id, at as u32); // Fewer than `u32`.
        parts.visible.put(cx, owner, cell, Some(tile), &item)
    }

    /// Finds a grid that fits the number of the instances and how far they are apart. Another one makes all of
    /// them move, so that one stays until it is off by a factor of four.
    fn choose_step(&mut self, group: &InstanceGroup) {
        if self.all {
            self.reach = around(&self.instances);
        }
        let extent = (self.reach.1 - self.reach.0) * group.transform.scale.x.abs();
        let step = step_for(self.instances.len(), extent);
        if self.all || step.abs_diff(self.step) >= 2 {
            self.step = step;
            self.all = true;
        }
    }
}

/// Where the object index is in a slot.
const OBJECT_INDEX: std::ops::Range<usize> = 112..116;

const NOWHERE: (Vec3, Vec3) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));

fn around(instances: &[GroupInstance]) -> (Vec3, Vec3) {
    instances.iter().fold(NOWHERE, |(lo, hi), one| {
        let at = one.transform.translation;
        (lo.min(at), hi.max(at))
    })
}

/// How often to halve a cell for `count` instances in a box of `extent`, so that a tile has [`PER_TILE`].
fn step_for(count: usize, extent: Vec3) -> u8 {
    let wanted = count.div_ceil(PER_TILE) as f64;
    let mut edge = CELL_SIZE;
    let mut step = 0u8;
    let extent = extent.as_dvec3();
    while step < MAX_STEP {
        let along = (extent / edge).max(DVec3::ONE);
        let tiles = along.x * along.y * along.z;
        if tiles >= wanted || tiles.is_nan() {
            break;
        }
        edge *= 0.5;
        step = step.saturating_add(1);
    }
    step
}

/// What is found out of an instance apart from all others.
#[derive(Debug, Clone, Copy)]
struct Work {
    bytes: [u8; OBJECT_SIZE as usize],
    item: Item,
    /// Of its cell.
    centre: DVec3,
    tile: [u16; 3],
    /// Its own object id.
    object: u64,
    /// Its number among those that are found out about at once.
    at: u32,
}

impl Work {
    const EMPTY: Self = Self {
        bytes: [0; OBJECT_SIZE as usize],
        item: Item {
            centre: Vec3::ZERO,
            half: Vec3::ZERO,
            radius: 0.0,
            limit: 0.0,
            always: false,
            layers: RenderLayers::ALL,
            slot: 0,
            batch: 0,
            sphere: None,
        },
        centre: DVec3::ZERO,
        tile: [0; 3],
        object: 0,
        at: 0,
    };

    fn find(
        &mut self,
        group: &InstanceGroup,
        instance: &GroupInstance,
        shape: &Shape,
        [index, material]: [u32; 2],
        leveled: bool,
        step: u8,
    ) {
        let transform = group.transform.mul_transform(instance.transform);
        self.object = instance.object;
        self.centre = if transform.is_finite() {
            cell_centre(transform.translation)
        } else {
            DVec3::NAN
        };
        if !self.centre.is_finite() {
            return;
        }
        let refs = [index, 0, material, instance.look()];
        write_object(&mut self.bytes, &transform, self.centre, shape, refs);
        let (centre, half, radius) = frame_box(&transform, self.centre, shape.bounds);
        self.item = Item {
            centre,
            half,
            radius,
            limit: distance_limit(group.draw_distance),
            always: group.always_draw,
            layers: group.layers,
            slot: 0,
            batch: 0,
            sphere: leveled.then(|| sphere(&transform, shape.bounds)),
        };
        let tiles = 1u32.wrapping_shl(step.into());
        let last = f64::from(tiles.saturating_sub(1));
        let from = transform.translation - self.centre + DVec3::splat(CELL_SIZE * 0.5);
        let along = from * (f64::from(tiles) / CELL_SIZE);
        self.tile = along.to_array().map(|v| v.clamp(0.0, last) as u16);
    }
}

/// Lets `find` find out about all `instances`, on the pool when they are many: `work` has as many entries then.
fn find_out(
    cx: &PrepareContext<'_>,
    work: &mut Vec<Work>,
    instances: &[GroupInstance],
    find: impl Fn(&GroupInstance, &mut Work) + Sync,
) -> Result<(), RenderError> {
    let count = instances.len();
    work.truncate(count);
    work.try_reserve(count.saturating_sub(work.len()))
        .map_err(|_| RenderError::out_of_memory(count.saturating_mul(size_of::<Work>())))?;
    work.resize(count, Work::EMPTY);
    for (at, out) in (0u32..).zip(work.iter_mut()) {
        out.at = at;
    }
    let find = |_: usize, chunk: &mut [Work]| {
        for out in chunk {
            if let Some(one) = instances.get(out.at as usize) {
                find(one, out);
            }
        }
    };
    if count < ALONE {
        find(0, work);
        return Ok(());
    }
    in_chunks(cx.pool(), work, CHUNK, find)
}

/// What groups share with all other objects.
pub(crate) struct Parts<'a> {
    pub materials: &'a mut Materials,
    pub batches: &'a mut BatchTable,
    pub visible: &'a mut Shared,
    /// The batches do not fit the assets.
    pub stale: &'a mut bool,
}

/// What the commands of a frame named in vain.
#[derive(Debug, Default)]
pub(crate) struct Lost {
    pub stale: u32,
    /// Ranges beyond the end of their group.
    pub beyond: u32,
}

/// All groups.
#[derive(Debug, Default)]
pub(crate) struct Groups {
    entries: IdTable<InstanceGroupId, Entry>,
    dirty: Vec<InstanceGroupId>,
    gone: Vec<Entry>,
    /// Groups that are not drawn for want of something.
    aside: u32,
    /// [`PrepareContext::vacancies`] and those of the materials when they were looked at last.
    vacancies: u64,
    /// The range that the commands are giving: its group, the next one and how many come.
    filling: Option<(InstanceGroupId, usize, usize)>,
    /// Kept for its memory.
    work: Vec<Work>,
}

impl Groups {
    pub(crate) const fn len(&self) -> usize {
        self.entries.len()
    }

    /// The instances of all groups.
    pub(crate) fn instances(&self) -> usize {
        self.entries.iter().fold(0, |sum, (_, entry)| {
            sum.saturating_add(entry.instances.len())
        })
    }

    fn touch(dirty: &mut Vec<InstanceGroupId>, id: InstanceGroupId, entry: &mut Entry) {
        if !std::mem::replace(&mut entry.dirty, true) {
            dirty.push(id);
        }
    }

    /// Applies a command. Returns the id of a group that is gone, for it to be used again.
    pub(crate) fn command(
        &mut self,
        command: GroupCommand,
        motion: &mut Motion,
        lost: &mut Lost,
    ) -> Result<Option<InstanceGroupId>, RenderError> {
        if let GroupCommand::Instance(instance) = command {
            let Some((id, at, left)) = self.filling.take() else {
                return Ok(None);
            };
            if let Some(entry) = self.entries.get_mut(id) {
                match entry.instances.get_mut(at) {
                    Some(place) => *place = instance,
                    None => entry.instances.push(instance), // Reserved.
                }
                let place = instance.transform.translation;
                entry.reach = (entry.reach.0.min(place), entry.reach.1.max(place));
            }
            let left = left.saturating_sub(1);
            self.filling = (left > 0).then_some((id, at.saturating_add(1), left));
            return Ok(None);
        }
        self.filling = None;
        match command {
            GroupCommand::Set(id, group) => {
                if let Some(entry) = self.entries.get_mut(id) {
                    if entry.group == group {
                        return Ok(None);
                    }
                    if (entry.group.transform, entry.group.frame) != (group.transform, group.frame)
                    {
                        entry.note(id, motion, 0, usize::MAX);
                    }
                    entry.group = group;
                    entry.all = true;
                    Self::touch(&mut self.dirty, id, entry);
                } else if !self.entries.admits(id) {
                    lost.stale = lost.stale.saturating_add(1);
                } else {
                    self.entries.insert(id, Entry::new(group))?;
                    if let Some(entry) = self.entries.get_mut(id) {
                        Self::touch(&mut self.dirty, id, entry);
                    }
                }
            }
            GroupCommand::Range { id, first, count } => {
                let Some(entry) = self.entries.get_mut(id) else {
                    lost.stale = lost.stale.saturating_add(1);
                    return Ok(None);
                };
                let from = first as usize;
                if from > entry.instances.len() {
                    lost.beyond = lost.beyond.saturating_add(1);
                    return Ok(None);
                }
                let end = from.saturating_add(count);
                let more = end.saturating_sub(entry.instances.len());
                entry.instances.try_reserve(more).map_err(|_| {
                    RenderError::out_of_memory(more.saturating_mul(size_of::<GroupInstance>()))
                })?;
                entry.note(id, motion, from, end);
                entry.changed(first, u32::try_from(end).unwrap_or(u32::MAX))?;
                Self::touch(&mut self.dirty, id, entry);
                self.filling = (count > 0).then_some((id, from, count));
            }
            GroupCommand::Instance(_) => {}
            GroupCommand::Truncate(id, len) => {
                let Some(entry) = self.entries.get_mut(id) else {
                    lost.stale = lost.stale.saturating_add(1);
                    return Ok(None);
                };
                if (len as usize) < entry.instances.len() {
                    entry.instances.truncate(len as usize);
                    Self::touch(&mut self.dirty, id, entry);
                }
            }
            GroupCommand::Despawn(id) => {
                let Some(entry) = self.entries.remove(id) else {
                    lost.stale = lost.stale.saturating_add(1);
                    return Ok(None);
                };
                self.gone
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(size_of::<Entry>()))?;
                self.gone.push(entry);
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// While nothing is prepared: forgets the groups that came and went without ever being on the device.
    pub(crate) fn tidy(&mut self) {
        let entries = &self.entries;
        self.dirty.retain(|id| entries.contains(*id));
        self.gone.retain(|entry| {
            entry.batch.is_some()
                || entry.material.is_some()
                || entry.object.1 != 0
                || !entry.held.is_empty()
        });
    }

    /// Gives back what despawned groups held.
    pub(crate) fn bury(&mut self, cx: &mut PrepareContext<'_>, parts: &mut Parts<'_>) {
        for mut entry in self.gone.drain(..) {
            entry.lift(cx, parts);
        }
    }

    /// Looks again at the groups for which `other` holds, with all of their instances: their mesh, their material
    /// or the place of their frame is another one.
    pub(crate) fn renew(&mut self, other: impl Fn(&InstanceGroup) -> bool) {
        for (id, entry) in self.entries.iter_mut() {
            if other(&entry.group) {
                entry.all = true;
                Self::touch(&mut self.dirty, id, entry);
            }
        }
    }

    /// Looks again at the groups that wait for something.
    pub(crate) fn wake(&mut self) {
        if self.aside == 0 {
            return;
        }
        for (id, entry) in self.entries.iter_mut() {
            if matches!(entry.state, State::Waiting | State::Refused(_)) {
                Self::touch(&mut self.dirty, id, entry);
            }
        }
    }

    /// Brings what changed on the device, after all other objects.
    pub(crate) fn sync(&mut self, cx: &mut PrepareContext<'_>, parts: &mut Parts<'_>) {
        let vacancies = |cx: &PrepareContext<'_>, materials: &Materials| {
            cx.vacancies().wrapping_add(materials.removals())
        };
        if self.aside > 0 && vacancies(cx, parts.materials) != self.vacancies {
            self.wake();
        }
        if !self.dirty.is_empty() {
            // Not in the order of the commands: what gets the last places does not depend on it.
            let mut dirty = std::mem::take(&mut self.dirty);
            dirty.sort_unstable();
            for id in dirty.drain(..) {
                self.look_at(cx, parts, id);
            }
            self.dirty = dirty;
            self.vacancies = vacancies(cx, parts.materials);
            self.aside = 0;
            for (_, entry) in self.entries.iter() {
                let waits = matches!(entry.state, State::Waiting | State::Refused(_));
                self.aside = self.aside.saturating_add(u32::from(waits));
            }
        }
        if self.aside > 0 {
            let refused = self.entries.iter().filter_map(|(_, entry)| {
                let State::Refused(error) = &entry.state else {
                    return None;
                };
                Some((entry.instances.len(), error))
            });
            let mut first = None;
            let mut count = 0u32;
            for (instances, error) in refused {
                count = count.saturating_add(u32::try_from(instances).unwrap_or(u32::MAX));
                first.get_or_insert(error);
            }
            if let Some(error) = first.cloned() {
                cx.skipped("instances of a group", count, error);
            }
        }
    }

    fn look_at(&mut self, cx: &mut PrepareContext<'_>, parts: &mut Parts<'_>, id: InstanceGroupId) {
        let Some(entry) = self.entries.get_mut(id) else {
            return;
        };
        entry.dirty = false;
        let assets = cx.assets();
        let there = assets.mesh(entry.group.mesh).is_some()
            && assets.material(entry.group.material).is_some();
        entry.state = if !entry.group.visible || entry.instances.is_empty() {
            State::Hidden
        } else if there {
            match entry.write(cx, parts, id, &mut self.work) {
                Ok(()) => State::Drawn,
                Err(error) => State::Refused(error),
            }
        } else {
            State::Waiting
        };
        if !matches!(entry.state, State::Drawn) {
            entry.lift(cx, parts);
        }
    }

    /// Whether a visible group waits for its mesh or material.
    pub(crate) fn waits(&self) -> bool {
        self.aside > 0
            && self
                .entries
                .iter()
                .any(|(_, entry)| matches!(entry.state, State::Waiting))
    }

    /// The slot of an instance that is drawn.
    pub(crate) fn slot(&self, id: InstanceGroupId, at: u32) -> Option<u32> {
        Some(self.entries.get(id)?.held.get(at as usize)?.slot)
    }

    /// What an instance is now, for its motion.
    pub(crate) fn now(&self, cx: &PrepareContext<'_>, id: InstanceGroupId, at: u32) -> Option<Now> {
        let entry = self.entries.get(id)?;
        let mesh = cx.assets().mesh(entry.group.mesh)?;
        let instance = entry.instances.get(at as usize)?;
        Some(Now {
            transform: entry.group.transform.mul_transform(instance.transform),
            frame: entry.group.frame,
            bounds: mesh.bounds,
            compact: mesh.compact,
            skinned: false,
            first_joint: 0,
        })
    }
}

#[test]
fn a_grid_fits_the_instances() {
    // A field, a line, a block, one place, and more than there can be tiles for.
    let step = |count, x, y, z| step_for(count, Vec3::new(x, y, z));
    assert_eq!(step(100, 10.0, 0.0, 10.0), 0);
    // 100,000 on 316 m: 98 tiles wanted, and 20 by 20 are the first that are as many.
    assert_eq!(step(100_000, 316.0, 1.0, 316.0), 6);
    assert_eq!(step(12_800, 1000.0, 0.0, 0.0), 4);
    assert_eq!(step(100_000, 40.0, 40.0, 40.0), 7);
    assert_eq!(step(100_000, 0.0, 0.0, 0.0), MAX_STEP);
    assert_eq!(step(100_000, f32::INFINITY, 0.0, 0.0), 0);
}

#[test]
fn the_look_of_an_instance_fits_a_word() {
    let mut one = GroupInstance::at(Vec3::ZERO);
    assert_eq!(one.look(), 0);
    one.color = LinearRgba::new(0.0, 0.25, 7.0, 0.0);
    one.variation = 1.0;
    // What the shader makes of it.
    let word = one.look();
    let part = |shift: u32| 1.0 - (word >> shift & 255) as f32 / 255.0;
    let color = [0, 8, 16].map(|shift| part(shift) * part(shift));
    assert_eq!((color[0], color[2], word >> 24), (0.0, 1.0, 255));
    assert!((color[1] - 0.25).abs() < 0.005, "{color:?}");
    one.color = LinearRgba::new(f32::NAN, f32::NEG_INFINITY, f32::INFINITY, 1.0);
    one.variation = f32::NAN;
    assert_eq!(one.look(), 255 << 8);
}
