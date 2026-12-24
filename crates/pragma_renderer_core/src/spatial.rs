//! Spatial frames and their cells (DECISIONS.md #73).
//!
//! An object is uploaded with an `f32` transform inside a cell. A table per view says where each
//! cell is relative to that view; it is the only thing that a moving camera changes.

use std::collections::HashMap;

use pragma_math::{DIsometry3, DQuat, DVec3, Mat3};
use pragma_rhi::Limits;

use crate::{IdTable, RenderError, SceneCommands, ViewDesc, define_id};

define_id!(
    /// A spatial frame made with [`SceneCommands::add_spatial_frame`].
    SpatialFrameId,
    "spatial frame"
);

/// The edge of a cell in metres. An `f32` offset within half of it is off by at most 15 µm.
pub const CELL_SIZE: f64 = 1024.0;
/// The most frames from an object up to the world, its own included.
pub const MAX_FRAME_DEPTH: usize = 16;
/// The most cells in use at once, at usual device limits.
const MAX_CELLS: u64 = 65_536;
/// What a cell takes of a binding: views have a table each, so four tables must fit.
const CELL_SHARE: u64 = 4 * CELL_BYTES as u64;
/// Bytes of a cell in a view's table: three rows of a rotation and a translation.
pub(crate) const CELL_BYTES: usize = 48;

/// A coordinate system that moves with everything in it: a ship with its interior, a planet that
/// turns. Objects and cameras name one and give their position in it, as `f64`.
///
/// Moving a frame costs the same whatever is in it. A program that needs none ignores them: its
/// positions are in the world, and just as precise far from the origin (DECISIONS.md #73).
///
/// ```
/// use pragma_renderer_core::pragma_math::{DQuat, DVec3};
/// use pragma_renderer_core::{IdSpace, SceneCommands, SpatialFrame};
///
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// let planet = commands.add_spatial_frame(SpatialFrame::new(
///     DVec3::new(1.5e11, 0.0, 0.0),
///     DQuat::from_rotation_y(0.3),
/// ));
/// // A ship standing on the planet turns with it.
/// let ship = SpatialFrame::new(DVec3::new(0.0, 6.371e6, 0.0), DQuat::IDENTITY).in_frame(planet);
/// let ship_id = commands.add_spatial_frame(ship);
/// commands.update_spatial_frame(ship_id, SpatialFrame { parent: None, ..ship }); // It takes off.
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialFrame {
    /// The frame this one is placed in; the world when `None`. At most [`MAX_FRAME_DEPTH`] deep.
    pub parent: Option<SpatialFrameId>,
    /// The origin in the parent.
    pub translation: DVec3,
    /// The orientation in the parent; normalized when used.
    pub rotation: DQuat,
}

impl SpatialFrame {
    /// A frame placed in the world.
    #[must_use]
    pub const fn new(translation: DVec3, rotation: DQuat) -> Self {
        Self {
            parent: None,
            translation,
            rotation,
        }
    }

    /// The frame placed in `parent`.
    #[must_use]
    pub const fn in_frame(mut self, parent: SpatialFrameId) -> Self {
        self.parent = Some(parent);
        self
    }
}

pub(crate) enum SpatialCommand {
    Set(SpatialFrameId, SpatialFrame),
    Remove(SpatialFrameId),
}

impl SceneCommands {
    /// Adds a spatial frame (DECISIONS.md #73).
    #[must_use = "the id is the only way to use the frame"]
    pub fn add_spatial_frame(&mut self, frame: SpatialFrame) -> SpatialFrameId {
        let id = self.reserve();
        self.push(SpatialCommand::Set(id, frame));
        id
    }

    /// Moves `id` and everything in it, or gives it another parent.
    pub fn update_spatial_frame(&mut self, id: SpatialFrameId, frame: SpatialFrame) {
        self.push(SpatialCommand::Set(id, frame));
    }

    /// Removes a frame. What is still in it is not drawn.
    pub fn remove_spatial_frame(&mut self, id: SpatialFrameId) {
        self.push(SpatialCommand::Remove(id));
    }
}

/// A place in the cell tables, held by an object with
/// [`PrepareContext::enter_cell`](crate::PrepareContext::enter_cell).
#[derive(Debug, PartialEq, Eq)]
pub struct Cell {
    index: u32,
}

impl Cell {
    /// The index in every view's table.
    #[must_use]
    pub const fn index(&self) -> u32 {
        self.index
    }
}

type CellKey = (Option<SpatialFrameId>, [u64; 3]);

#[derive(Debug, Clone, Copy)]
struct CellEntry {
    frame: Option<SpatialFrameId>,
    centre: DVec3,
    users: u32,
}

#[derive(Debug, Clone, Copy)]
struct Node {
    parent: Option<SpatialFrameId>,
    pose: DIsometry3,
    /// The world is reached from here within the allowed depth.
    placed: bool,
}

/// A frame seen from a view.
#[derive(Debug, Clone, Copy)]
struct Seen {
    /// Its orientation in the world.
    rotation: Mat3,
    /// Where the camera is in it.
    camera: DVec3,
}

/// The frames and the cells in use.
#[derive(Debug, Default)]
pub(crate) struct Spatial {
    nodes: IdTable<SpatialFrameId, Node>,
    cells: Vec<CellEntry>,
    free: Vec<u32>,
    lookup: HashMap<CellKey, u32>,
    /// Changes when a frame comes, goes or can no longer be placed.
    revision: u64,
    removals: u64,
    seen: HashMap<Option<SpatialFrameId>, Option<Seen>>,
}

fn cell_of(position: DVec3) -> DVec3 {
    let round = |v: f64| {
        // `+ 0.0` turns a negative zero into the positive one, which has another key.
        pragma_math::scalar::round(v / CELL_SIZE) * CELL_SIZE + 0.0
    };
    DVec3::new(round(position.x), round(position.y), round(position.z))
}

fn key(frame: Option<SpatialFrameId>, centre: DVec3) -> CellKey {
    (frame, centre.to_array().map(f64::to_bits))
}

impl Spatial {
    /// Applies a command; the error of a pose that is not finite.
    pub(crate) fn set(
        &mut self,
        id: SpatialFrameId,
        frame: SpatialFrame,
    ) -> Result<(), RenderError> {
        let finite = frame.translation.is_finite() && frame.rotation.is_finite();
        let rotation = frame.rotation.normalize_or(DQuat::IDENTITY);
        let pose = if finite {
            DIsometry3 {
                rotation,
                translation: frame.translation,
            }
        } else {
            // Kept in place, so that a later correct pose brings its contents back.
            DIsometry3 {
                rotation: DQuat::IDENTITY,
                translation: DVec3::NAN,
            }
        };
        let placed = self.nodes.get(id).is_some_and(|node| node.placed);
        self.nodes.insert(
            id,
            Node {
                parent: frame.parent,
                pose,
                placed,
            },
        )?;
        if finite {
            Ok(())
        } else {
            Err(RenderError::invalid("spatial frame", "a pose not finite"))
        }
    }

    pub(crate) fn remove(&mut self, id: SpatialFrameId) -> bool {
        let known = self.nodes.remove(id).is_some();
        if known {
            self.revision = self.revision.wrapping_add(1);
        }
        known
    }

    /// Finds again which frames have a place in the world. Call after the commands of a frame.
    pub(crate) fn settle(&mut self) {
        let mut changed = Vec::new();
        for (id, node) in self.nodes.iter() {
            let mut at = Some(id);
            let mut depth = 0usize;
            let placed = loop {
                let Some(frame) = at else {
                    break true;
                };
                depth = depth.saturating_add(1);
                match self.nodes.get(frame) {
                    Some(node) if depth <= MAX_FRAME_DEPTH && node.pose.translation.is_finite() => {
                        at = node.parent;
                    }
                    _ => break false,
                }
            };
            if placed != node.placed {
                changed.push((id, placed));
            }
        }
        if !changed.is_empty() {
            self.revision = self.revision.wrapping_add(1);
        }
        for (id, placed) in changed {
            if let Some(node) = self.nodes.get_mut(id) {
                node.placed = placed;
            }
        }
    }

    pub(crate) const fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) const fn removals(&self) -> u64 {
        self.removals
    }

    pub(crate) fn placed(&self, frame: Option<SpatialFrameId>) -> bool {
        frame.is_none_or(|id| self.nodes.get(id).is_some_and(|node| node.placed))
    }

    /// The pose of `frame` in the world.
    pub(crate) fn world_pose(&self, frame: Option<SpatialFrameId>) -> Option<DIsometry3> {
        if !self.placed(frame) {
            return None;
        }
        let mut pose = DIsometry3::IDENTITY;
        let mut at = frame;
        while let Some(node) = at.and_then(|id| self.nodes.get(id)) {
            pose = node.pose * pose;
            at = node.parent;
        }
        Some(pose)
    }

    /// Moves `cell` to where `position` in `frame` is, and returns the cell's centre.
    pub(crate) fn enter(
        &mut self,
        cell: &mut Option<Cell>,
        frame: Option<SpatialFrameId>,
        position: DVec3,
        limits: &Limits,
    ) -> Result<DVec3, RenderError> {
        if !position.is_finite() {
            return Err(RenderError::invalid("position", "not finite"));
        }
        if !self.placed(frame) {
            return Err(RenderError::invalid(
                "spatial frame",
                "removed, in a circle or nested too deep",
            ));
        }
        let centre = cell_of(position);
        if let Some(entry) = cell
            .as_ref()
            .and_then(|cell| self.cells.get(cell.index as usize))
            && entry.frame == frame
            && entry.centre == centre
        {
            return Ok(centre);
        }
        let key = key(frame, centre);
        let index = match self.lookup.get(&key) {
            Some(&index) => {
                if let Some(entry) = self.cells.get_mut(index as usize) {
                    entry.users = entry.users.saturating_add(1);
                }
                index
            }
            None => {
                let index = self.vacant(limits)?;
                self.lookup
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(CELL_BYTES))?;
                if let Some(entry) = self.cells.get_mut(index as usize) {
                    *entry = CellEntry {
                        frame,
                        centre,
                        users: 1,
                    };
                }
                self.free.pop();
                self.lookup.insert(key, index);
                index
            }
        };
        self.leave(cell.replace(Cell { index }));
        Ok(centre)
    }

    /// The index of an unused entry, at the end of `free`.
    fn vacant(&mut self, limits: &Limits) -> Result<u32, RenderError> {
        if let Some(&index) = self.free.last() {
            return Ok(index);
        }
        let most = (limits.max_storage_buffer_binding_size / CELL_SHARE).min(MAX_CELLS);
        let index = self.cells.len() as u64;
        if index >= most {
            return Err(RenderError::LimitExceeded {
                limit: "spatial cells",
                required: index.saturating_add(1),
                available: most,
            });
        }
        let oom = |_| RenderError::out_of_memory(CELL_BYTES);
        self.cells.try_reserve(1).map_err(oom)?;
        let entries = self.cells.len().saturating_add(1);
        self.free
            .try_reserve(entries.saturating_sub(self.free.len()))
            .map_err(oom)?;
        self.cells.push(CellEntry {
            frame: None,
            centre: DVec3::ZERO,
            users: 0,
        });
        let index = index as u32; // Below MAX_CELLS.
        self.free.push(index);
        Ok(index)
    }

    /// Gives up a cell.
    pub(crate) fn leave(&mut self, cell: Option<Cell>) {
        let Some(Cell { index }) = cell else {
            return;
        };
        let Some(entry) = self.cells.get_mut(index as usize) else {
            return;
        };
        entry.users = entry.users.saturating_sub(1);
        if entry.users == 0 {
            self.lookup.remove(&key(entry.frame, entry.centre));
            self.free.push(index);
            self.removals = self.removals.saturating_add(1);
        }
    }

    /// The bytes of a view's table.
    pub(crate) const fn table_size(&self) -> usize {
        self.cells.len().saturating_mul(CELL_BYTES)
    }

    /// Writes the table of `view`: every cell relative to its camera, and its rotation into the
    /// world.
    pub(crate) fn write_table(&mut self, view: &ViewDesc, out: &mut [u8]) {
        if !self.placed(view.place().0) {
            return; // Zeros: nothing is drawn.
        }
        // The camera in its own frame and in every one around it, up to the world.
        let mut around = smallvec::SmallVec::<[(Option<SpatialFrameId>, DVec3, DQuat); 4]>::new();
        let (mut at, mut camera) = view.place();
        loop {
            around.push((at, camera, DQuat::IDENTITY));
            let Some(node) = at.and_then(|id| self.nodes.get(id)) else {
                break;
            };
            camera = node.pose.transform_point3(camera);
            at = node.parent;
        }
        let mut to_world = DQuat::IDENTITY;
        for (frame, _, orientation) in around.iter_mut().rev() {
            if let Some(node) = frame.and_then(|id| self.nodes.get(id)) {
                to_world *= node.pose.rotation;
            }
            *orientation = to_world;
        }
        self.seen.clear();
        for (entry, out) in self.cells.iter().zip(out.as_chunks_mut::<CELL_BYTES>().0) {
            if entry.users == 0 {
                continue;
            }
            let nodes = &self.nodes;
            let seen = *self
                .seen
                .entry(entry.frame)
                .or_insert_with(|| see(nodes, entry.frame, &around));
            // Zeros put every vertex on the camera: nothing is drawn.
            let Some(seen) = seen else {
                continue;
            };
            let place = (entry.centre - seen.camera).as_vec3();
            let mut w = crate::ByteWriter::new(out);
            let rows = seen.rotation.transpose();
            for (row, t) in [rows.x_axis, rows.y_axis, rows.z_axis]
                .into_iter()
                .zip(place.to_array())
            {
                w.f32s(&[row.x, row.y, row.z, t]);
            }
        }
    }
}

/// `frame` from a camera that is in the frames `around`, through the closest one of them.
fn see(
    nodes: &IdTable<SpatialFrameId, Node>,
    frame: Option<SpatialFrameId>,
    around: &[(Option<SpatialFrameId>, DVec3, DQuat)],
) -> Option<Seen> {
    if let Some(id) = frame
        && !nodes.get(id)?.placed
    {
        return None;
    }
    let mut pose = DIsometry3::IDENTITY;
    let mut at = frame;
    loop {
        if let Some(&(_, camera, to_world)) = around.iter().find(|(frame, _, _)| *frame == at) {
            return Some(Seen {
                rotation: Mat3::from_quat((to_world * pose.rotation).as_quat()),
                // In its own frame the camera is where it says, exactly.
                camera: if at == frame {
                    camera
                } else {
                    pose.rotation
                        .conjugate()
                        .mul_vec3(camera - pose.translation)
                },
            });
        }
        let node = nodes.get(at?)?;
        pose = node.pose * pose;
        at = node.parent;
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use crate::{IdSpace, RenderTarget};
    use pragma_math::{Mat4, Quat, Vec3};

    struct World {
        ids: IdSpace,
        spatial: Spatial,
        limits: Limits,
    }

    impl World {
        fn new() -> Self {
            Self {
                ids: IdSpace::new(),
                spatial: Spatial::default(),
                limits: Limits::default(),
            }
        }

        fn frame(&mut self, frame: SpatialFrame) -> SpatialFrameId {
            let id = self.ids.reserve();
            self.spatial.set(id, frame).unwrap();
            self.spatial.settle();
            id
        }

        fn view(&self, frame: Option<SpatialFrameId>, position: DVec3) -> ViewDesc {
            let target = RenderTarget::Surface(IdSpace::new().reserve());
            let origin = self.spatial.world_pose(frame).unwrap();
            let view = ViewDesc::new(
                target,
                origin.transform_point3(position),
                Quat::IDENTITY,
                Mat4::IDENTITY,
            );
            match frame {
                Some(frame) => view.with_place(frame, position),
                None => view,
            }
        }

        /// What the shader finds for a point at `position` in `frame`.
        fn seen(
            &mut self,
            view: &ViewDesc,
            frame: Option<SpatialFrameId>,
            position: DVec3,
        ) -> Vec3 {
            let mut cell = None;
            let centre = self
                .spatial
                .enter(&mut cell, frame, position, &self.limits)
                .unwrap();
            let mut bytes = vec![0; self.spatial.table_size()];
            self.spatial.write_table(view, &mut bytes);
            let at = cell.as_ref().unwrap().index() as usize * CELL_BYTES;
            self.spatial.leave(cell);
            let lane = |i: usize| {
                let word = &bytes[at + 4 * i..at + 4 * i + 4];
                f32::from_le_bytes(word.try_into().unwrap())
            };
            let place = Vec3::new(lane(3), lane(7), lane(11));
            let inside = place + (position - centre).as_vec3();
            let row = |i| Vec3::new(lane(i), lane(i + 1), lane(i + 2)).dot(inside);
            Vec3::new(row(0), row(4), row(8))
        }
    }

    fn near(a: Vec3, b: Vec3, error: f32) {
        assert!((a - b).length() <= error, "{a:?} {b:?}");
    }

    #[test]
    fn far_from_the_origin_is_as_precise_as_at_it() {
        let mut world = World::new();
        let offset = DVec3::new(0.25, -1.5, -3.0);
        for origin in [0.0, 1.0e3, 1.0e7, 6.371e6, 1.5e11] {
            let origin = DVec3::new(origin, -origin, origin * 0.5);
            // A moving camera: the object next to it does not shake.
            for step in 0..200 {
                let camera = origin + DVec3::new(0.013 * f64::from(step), 0.0, 0.0);
                let object = origin + offset;
                let view = world.view(None, camera);
                let seen = world.seen(&view, None, object);
                // `f64` itself has steps of 30 µm at 1.5e11 m.
                near(seen, (object - camera).as_vec3(), 6.0e-5);
            }
        }
        assert!(world.spatial.lookup.is_empty());
    }

    #[test]
    fn a_frame_far_away_is_exact_from_inside() {
        let mut world = World::new();
        let turn = DQuat::from_rotation_y(1.0);
        let planet = world.frame(SpatialFrame::new(DVec3::new(1.5e11, 3.0e10, -7.0e10), turn));
        let deck = DVec3::new(0.0, 6.371e6, 0.0);
        let ship =
            world.frame(SpatialFrame::new(deck, DQuat::from_rotation_z(0.3)).in_frame(planet));
        // Both in the ship: no planet and no sun in the arithmetic.
        let view = world.view(Some(ship), DVec3::new(1.0, 2.0, 3.0));
        let seen = world.seen(&view, Some(ship), DVec3::new(1.5, 2.0, 1.0));
        let orientation = world.spatial.world_pose(Some(ship)).unwrap().rotation;
        near(
            seen,
            orientation.mul_vec3(DVec3::new(0.5, 0.0, -2.0)).as_vec3(),
            1.0e-6,
        );
        // Something on the planet, seen from the ship: through the planet, not the world.
        let seen = world.seen(&view, Some(planet), deck);
        let camera = DQuat::from_rotation_z(0.3).mul_vec3(DVec3::new(1.0, 2.0, 3.0));
        near(seen, turn.mul_vec3(-camera).as_vec3(), 5.0e-5);
        // From the world, `f64` steps of the distance remain.
        let on_planet = world.view(
            None,
            world
                .spatial
                .world_pose(Some(planet))
                .unwrap()
                .transform_point3(deck),
        );
        near(
            world.seen(&on_planet, Some(planet), deck),
            Vec3::ZERO,
            1.0e-4,
        );
    }

    #[test]
    fn frames_need_a_way_to_the_world() {
        let mut world = World::new();
        let at = |x| SpatialFrame::new(DVec3::new(x, 0.0, 0.0), DQuat::IDENTITY);
        let mut chain = vec![world.frame(at(1.0))];
        for _ in 1..=MAX_FRAME_DEPTH {
            let parent = *chain.last().unwrap();
            chain.push(world.frame(at(1.0).in_frame(parent)));
        }
        let pose = |world: &World, id| world.spatial.world_pose(Some(id)).map(|p| p.translation.x);
        assert_eq!(pose(&world, chain[MAX_FRAME_DEPTH - 1]), Some(16.0));
        assert_eq!(pose(&world, chain[MAX_FRAME_DEPTH]), None, "too deep");
        // A circle.
        let revision = world.spatial.revision();
        world
            .spatial
            .set(chain[0], at(1.0).in_frame(chain[1]))
            .unwrap();
        world.spatial.settle();
        assert_eq!(pose(&world, chain[0]), None);
        assert_ne!(world.spatial.revision(), revision);
        let mut cell = None;
        let entered = world
            .spatial
            .enter(&mut cell, Some(chain[0]), DVec3::ZERO, &world.limits);
        assert!(matches!(entered, Err(RenderError::Invalid { .. })));
        // Back, and one pose that is not finite, then a frame that goes.
        world.spatial.set(chain[0], at(1.0)).unwrap();
        world.spatial.settle();
        assert_eq!(pose(&world, chain[1]), Some(2.0));
        assert!(world.spatial.set(chain[1], at(f64::NAN)).is_err());
        world.spatial.settle();
        assert_eq!(
            (pose(&world, chain[0]), pose(&world, chain[2])),
            (Some(1.0), None)
        );
        world.spatial.set(chain[1], at(5.0)).unwrap();
        assert!(world.spatial.remove(chain[0]));
        assert!(!world.spatial.remove(chain[0]));
        world.spatial.settle();
        assert_eq!(pose(&world, chain[2]), Some(6.0));
    }

    #[test]
    fn cells_are_shared_reused_and_limited() {
        let mut world = World::new();
        world.limits.max_storage_buffer_binding_size = 3 * CELL_SHARE;
        let (spatial, limits) = (&mut world.spatial, &world.limits);
        let at = |x: f64| DVec3::new(x, 0.0, 0.0);
        let mut cells = [const { None::<Cell> }; 5];
        let mut enter = |i: usize, x: f64| {
            let centre = spatial.enter(&mut cells[i], None, at(x), limits);
            (centre.map(|c| c.x), cells[i].as_ref().map(Cell::index))
        };
        assert_eq!(enter(0, -511.0), (Ok(0.0), Some(0)));
        assert_eq!(enter(1, 511.0), (Ok(0.0), Some(0)));
        assert_eq!(enter(2, 513.0), (Ok(1024.0), Some(1)));
        assert_eq!(enter(3, 2048.0), (Ok(2048.0), Some(2)));
        let full = RenderError::limit_exceeded("spatial cells", 4, 3);
        assert_eq!(enter(4, 9000.0), (Err(full.clone()), None));
        // An object that cannot move on keeps its cell; an emptied one is taken again.
        assert_eq!(enter(2, 9000.0), (Err(full), Some(1)));
        assert_eq!(enter(3, 0.0), (Ok(0.0), Some(0)));
        assert_eq!(enter(2, 9000.0), (Ok(9216.0), Some(2)));
        assert!(enter(2, f64::INFINITY).0.is_err());
        for cell in cells {
            world.spatial.leave(cell);
        }
        assert_eq!(
            (world.spatial.lookup.len(), world.spatial.free.len()),
            (0, 3)
        );
    }
}
