//! Spatial frames and their cells (DECISIONS.md #73).
//!
//! An object is uploaded with an `f32` transform inside a cell. A table per view says where each
//! cell is relative to that view; it is the only thing that a moving camera changes.

use std::collections::HashMap;

use pragma_math::{DIsometry3, DQuat, DVec3, Mat3};
use pragma_rhi::Limits;

use crate::{IdTable, RenderError, SceneCommands, ViewDesc, ViewIndex, define_id};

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

/// An object of a draw for [`PrepareContext::list_objects`](crate::PrepareContext::list_objects).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listed {
    /// Its slot in [`PrepareContext::objects`](crate::PrepareContext::objects).
    pub slot: u32,
    /// The [index](Cell::index) of its cell.
    pub cell: u32,
}

/// A cell of a spatial frame's grid, held by an object with
/// [`PrepareContext::enter_cell`](crate::PrepareContext::enter_cell).
#[derive(Debug, PartialEq, Eq)]
pub struct Cell {
    index: u32,
}

impl Cell {
    /// Its index: among the cells in use it belongs to this one alone.
    #[must_use]
    pub const fn index(&self) -> u32 {
        self.index
    }
}

/// The cells and the frames, to read from many tasks: from
/// [`PrepareContext::places`](crate::PrepareContext::places).
#[derive(Debug, Clone, Copy)]
pub struct Places<'a>(pub(crate) &'a Spatial);

impl Places<'_> {
    /// What [`enter_cell`](crate::PrepareContext::enter_cell) would return if the object stays in `cell`;
    /// `None` when that has to be called: it goes into another cell, or cannot be placed.
    #[must_use]
    pub fn stays(
        &self,
        cell: &Cell,
        frame: Option<SpatialFrameId>,
        position: DVec3,
    ) -> Option<DVec3> {
        self.0.stays(cell, frame, position)
    }

    /// As [`frame_pose`](crate::PrepareContext::frame_pose).
    #[must_use]
    pub fn frame_pose(&self, frame: Option<SpatialFrameId>) -> Option<DIsometry3> {
        self.0.world_pose(frame)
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

/// The frames that a camera is in, from its own up to the world: where the camera is in each, and
/// the orientation of each in the world. Empty for a camera without a place.
pub(crate) type Around = smallvec::SmallVec<[(Option<SpatialFrameId>, DVec3, DQuat); 2]>;

/// A frame seen from a view.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seen {
    /// Its orientation in the world.
    pub(crate) rotation: DQuat,
    /// Where the camera is in it.
    pub(crate) camera: DVec3,
}

/// Frames in the log of changes before it is cut.
const LOG: usize = 4096;

/// The frames and the cells in use.
#[derive(Debug, Default)]
pub(crate) struct Spatial {
    nodes: IdTable<SpatialFrameId, Node>,
    cells: Vec<CellEntry>,
    free: Vec<u32>,
    lookup: HashMap<CellKey, u32>,
    /// How many frames are placed in each frame, whether it exists or not.
    inside: HashMap<SpatialFrameId, u32>,
    /// Frames to place again, or all of them.
    unsettled: Vec<SpatialFrameId>,
    all_unsettled: bool,
    /// Frames that gained or lost their place, the last ones of `revision` in all.
    log: Vec<SpatialFrameId>,
    revision: u64,
    /// Changes with every pose.
    moves: u64,
    /// Whether what frames were before this frame's commands is kept, and whether it will be in the next one.
    keeps: bool,
    keep: bool,
    /// The frames that this frame's commands changed, as they were.
    before: HashMap<SpatialFrameId, Option<Node>>,
    removals: u64,
    seen: HashMap<Option<SpatialFrameId>, Option<(Mat3, DVec3)>>,
}

/// The centre of the cell that a position is in: what [`enter_cell`](crate::PrepareContext::enter_cell) returns, for
/// tasks that prepare many objects.
///
/// ```
/// use pragma_renderer_core::{cell_centre, pragma_math::DVec3};
///
/// assert_eq!(cell_centre(DVec3::new(500.0, -600.0, 2048.0)), DVec3::new(0.0, -1024.0, 2048.0));
/// ```
#[must_use]
pub fn cell_centre(position: DVec3) -> DVec3 {
    cell_of(position)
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
    /// Whether `id` is one that was not removed.
    pub(crate) fn admits(&self, id: SpatialFrameId) -> bool {
        self.nodes.admits(id)
    }

    pub(crate) fn set(
        &mut self,
        id: SpatialFrameId,
        frame: SpatialFrame,
    ) -> Result<(), RenderError> {
        debug_assert!(self.nodes.admits(id));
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
        self.moves = self.moves.wrapping_add(1);
        let old = self.nodes.get(id).copied();
        self.note(id, old);
        let placed = old.is_some_and(|node| node.placed);
        let same = old.is_some_and(|node| {
            node.parent == frame.parent && node.pose.translation.is_finite() == finite
        });
        if !same {
            let oom = |_| RenderError::out_of_memory(CELL_BYTES);
            self.inside.try_reserve(1).map_err(oom)?;
            self.unsettled.try_reserve(1).map_err(oom)?;
        }
        self.nodes.insert(
            id,
            Node {
                parent: frame.parent,
                pose,
                placed,
            },
        )?;
        if !same {
            self.unhook(old.and_then(|node| node.parent));
            if let Some(parent) = frame.parent {
                let count = self.inside.entry(parent).or_insert(0);
                *count = count.saturating_add(1);
            }
            self.unsettle(id);
        }
        if finite {
            Ok(())
        } else {
            Err(RenderError::invalid("spatial frame", "a pose not finite"))
        }
    }

    /// Keeps what a frame was. The first change of a frame knows it.
    fn note(&mut self, id: SpatialFrameId, old: Option<Node>) {
        // Without memory it counts as unmoved.
        if self.keeps && self.before.try_reserve(1).is_ok() {
            self.before.entry(id).or_insert(old);
        }
    }

    /// Keeps the poses of this frame for the next one.
    pub(crate) const fn keep_poses(&mut self) {
        self.keep = true;
    }

    /// Whether the poses of the frame before are known, and whether any of them was another one.
    pub(crate) fn moved(&self) -> (bool, bool) {
        (self.keeps, !self.before.is_empty())
    }

    /// The pose of `frame` in the world of the frame before; `None` if it had no place there.
    pub(crate) fn last_world_pose(&self, frame: Option<SpatialFrameId>) -> Option<DIsometry3> {
        let mut pose = DIsometry3::IDENTITY;
        let mut at = frame;
        for _ in 0..=MAX_FRAME_DEPTH {
            let Some(id) = at else {
                return Some(pose);
            };
            let node = match self.before.get(&id) {
                Some(before) => *before,
                None => self.nodes.get(id).copied(),
            };
            let node = node.filter(|node| node.pose.translation.is_finite())?;
            pose = node.pose * pose;
            at = node.parent;
        }
        None
    }

    /// Counts a frame less in `parent`.
    fn unhook(&mut self, parent: Option<SpatialFrameId>) {
        if let Some(parent) = parent
            && let Some(count) = self.inside.get_mut(&parent)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.inside.remove(&parent);
            }
        }
    }

    /// `id` may have won or lost its place, and what is in it with it.
    fn unsettle(&mut self, id: SpatialFrameId) {
        if self.inside.contains_key(&id) {
            self.all_unsettled = true;
        } else {
            self.unsettled.push(id);
        }
    }

    pub(crate) fn remove(&mut self, id: SpatialFrameId) -> bool {
        let Some(node) = self.nodes.remove(id) else {
            return false;
        };
        self.moves = self.moves.wrapping_add(1);
        self.note(id, Some(node));
        self.unhook(node.parent);
        self.unsettle(id);
        if node.placed {
            self.changed(id);
        }
        true
    }

    fn changed(&mut self, id: SpatialFrameId) {
        self.revision = self.revision.wrapping_add(1);
        if self.log.try_reserve(1).is_ok() {
            self.log.push(id);
        } else {
            // Nobody finds what is missing: everyone looks at everything.
            self.log.clear();
        }
    }

    /// Whether `id` reaches the world within the allowed depth.
    fn reaches_world(&self, id: SpatialFrameId) -> bool {
        let mut at = Some(id);
        for _ in 0..MAX_FRAME_DEPTH {
            let Some(frame) = at else {
                return true;
            };
            match self.nodes.get(frame) {
                Some(node) if node.pose.translation.is_finite() => at = node.parent,
                _ => return false,
            }
        }
        at.is_none()
    }

    /// Finds again which frames have a place in the world. Call after the commands of a frame.
    /// Costs nothing when only poses changed, and looks at the frames that came or went alone
    /// when no other is inside them.
    pub(crate) fn settle(&mut self) {
        let mut ids = std::mem::take(&mut self.unsettled);
        if std::mem::take(&mut self.all_unsettled) {
            ids.clear();
            ids.extend(self.nodes.iter().map(|(id, _)| id));
        }
        for id in ids.drain(..) {
            let placed = self.reaches_world(id);
            if let Some(node) = self.nodes.get_mut(id)
                && node.placed != placed
            {
                node.placed = placed;
                self.changed(id);
            }
        }
        self.unsettled = ids;
    }

    pub(crate) const fn revision(&self) -> u64 {
        self.revision
    }

    /// Changes when any pose does.
    pub(crate) const fn moves(&self) -> u64 {
        self.moves
    }

    /// The frames that gained or lost their place since `revision`; `None` when that is too long
    /// ago.
    pub(crate) fn changes_since(&self, revision: u64) -> Option<&[SpatialFrameId]> {
        let count = usize::try_from(self.revision.checked_sub(revision)?).ok()?;
        self.log.get(self.log.len().checked_sub(count)?..)
    }

    /// Forgets old changes. Call before the commands of a frame.
    pub(crate) fn trim_log(&mut self) {
        self.before.clear();
        self.keeps = std::mem::take(&mut self.keep);
        if self.log.len() > LOG {
            self.log.clear();
        }
    }

    /// The frame and the centre of a cell in use.
    pub(crate) fn cell(&self, index: u32) -> Option<(Option<SpatialFrameId>, DVec3)> {
        self.cells
            .get(index as usize)
            .filter(|entry| entry.users > 0)
            .map(|entry| (entry.frame, entry.centre))
    }

    pub(crate) const fn removals(&self) -> u64 {
        self.removals
    }

    pub(crate) fn placed(&self, frame: Option<SpatialFrameId>) -> bool {
        frame.is_none_or(|id| self.nodes.get(id).is_some_and(|node| node.placed))
    }

    /// The centre of `cell` if an object at `position` in `frame` stays in it.
    pub(crate) fn stays(
        &self,
        cell: &Cell,
        frame: Option<SpatialFrameId>,
        position: DVec3,
    ) -> Option<DVec3> {
        let entry = self.cells.get(cell.index as usize)?;
        // Never equal for a NaN.
        (entry.frame == frame && entry.centre == cell_of(position) && self.placed(frame))
            .then_some(entry.centre)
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

    /// The camera of `view` in its own frame and in every one around it, up to the world.
    pub(crate) fn around(&self, view: &ViewDesc) -> Around {
        let mut around = Around::new();
        if !self.placed(view.place().0) {
            return around;
        }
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
        around
    }

    /// `frame` from a camera that is in the frames `around`, through the closest one of them.
    pub(crate) fn see(&self, frame: Option<SpatialFrameId>, around: &Around) -> Option<Seen> {
        see(&self.nodes, frame, around)
    }

    /// Writes the rows of `cells` into the table of `view`: each relative to its camera, and its
    /// rotation into the world.
    pub(crate) fn write_table(&mut self, view: &ViewDesc, cells: &[u32], out: &mut [u8]) {
        let around = self.around(view);
        self.seen.clear();
        // Cells of one frame are often together.
        let mut last = None;
        for (index, out) in cells.iter().zip(out.as_chunks_mut::<CELL_BYTES>().0) {
            // Zeros put every vertex on the camera: nothing is drawn.
            let Some((frame, centre)) = self.cell(*index) else {
                continue;
            };
            let seen = match last {
                Some((of, seen)) if of == frame => seen,
                _ => {
                    let nodes = &self.nodes;
                    *self.seen.entry(frame).or_insert_with(|| {
                        let seen = see(nodes, frame, &around)?;
                        let rows = Mat3::from_quat(seen.rotation.as_quat()).transpose();
                        Some((rows, seen.camera))
                    })
                }
            };
            last = Some((frame, seen));
            let Some((rows, camera)) = seen else {
                continue;
            };
            let place = (centre - camera).as_vec3();
            let mut w = crate::ByteWriter::new(out);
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
    around: &Around,
) -> Option<Seen> {
    if around.is_empty() {
        return None;
    }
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
                rotation: to_world * pose.rotation,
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

/// The cells that this frame's lists name, for each view (DECISIONS.md #79). A row of a view's
/// table is the place of its cell in the list.
#[derive(Debug, Default)]
pub(crate) struct ViewCells {
    views: Vec<Vec<u32>>,
    /// By cell: the row in the list that `turn` was given to.
    rows: Vec<(u32, u32)>,
    turn: u32,
    of: usize,
}

impl ViewCells {
    pub(crate) fn begin_frame(&mut self) {
        for cells in &mut self.views {
            cells.clear();
        }
        self.of = usize::MAX;
    }

    /// The cells of a view.
    pub(crate) fn of(&self, view: ViewIndex) -> &[u32] {
        self.views.get(view.0 as usize).map_or(&[], Vec::as_slice)
    }

    fn list(&mut self, view: ViewIndex) -> Result<&mut Vec<u32>, RenderError> {
        let index = view.0 as usize;
        if self.views.len() <= index {
            let missing = index.saturating_add(1).saturating_sub(self.views.len());
            self.views
                .try_reserve(missing)
                .map_err(|_| RenderError::out_of_memory(missing))?;
            self.views.resize_with(index.saturating_add(1), Vec::new);
        }
        self.views
            .get_mut(index)
            .ok_or_else(|| RenderError::out_of_memory(index))
    }

    /// Adds rows for `cells` in their order, and returns the first.
    pub(crate) fn add(&mut self, view: ViewIndex, cells: &[u32]) -> Result<u32, RenderError> {
        let list = self.list(view)?;
        list.try_reserve(cells.len())
            .map_err(|_| RenderError::out_of_memory(cells.len()))?;
        let first = u32::try_from(list.len()).unwrap_or(u32::MAX);
        list.extend_from_slice(cells);
        Ok(first)
    }

    /// The row of `cell`, added when no list of this view that came just before has it.
    pub(crate) fn row(&mut self, view: ViewIndex, cell: u32) -> Result<u32, RenderError> {
        if self.of != view.0 as usize {
            self.of = view.0 as usize;
            self.turn = self.turn.wrapping_add(1);
            if self.turn == 0 {
                self.rows.fill((0, 0));
                self.turn = 1;
            }
        }
        let index = cell as usize;
        if self.rows.len() <= index {
            let missing = index.saturating_add(1).saturating_sub(self.rows.len());
            self.rows
                .try_reserve(missing)
                .map_err(|_| RenderError::out_of_memory(missing))?;
            self.rows.resize(index.saturating_add(1), (0, 0));
        }
        let turn = self.turn;
        if let Some(&(of, row)) = self.rows.get(index)
            && of == turn
        {
            return Ok(row);
        }
        let row = self.add(view, &[cell])?;
        if let Some(entry) = self.rows.get_mut(index) {
            *entry = (turn, row);
        }
        Ok(row)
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
            let mut bytes = vec![0; 2 * CELL_BYTES];
            let index = cell.as_ref().unwrap().index();
            // One that nobody holds first: zeros.
            self.spatial
                .write_table(view, &[u32::MAX, index], &mut bytes);
            assert_eq!(bytes[..CELL_BYTES], [0; CELL_BYTES]);
            let at = CELL_BYTES;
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

    /// Rows of a view: one for each cell in a list, whoever lists it, none for the other views.
    #[test]
    fn a_view_has_rows_for_what_it_lists() {
        let (a, b) = (ViewIndex(0), ViewIndex(2));
        let mut cells = ViewCells::default();
        for _ in 0..3 {
            cells.begin_frame();
            assert!(cells.of(a).is_empty() && cells.of(b).is_empty());
            assert_eq!(cells.row(a, 7).unwrap(), 0);
            assert_eq!(cells.row(a, 3).unwrap(), 1);
            assert_eq!(cells.row(a, 7).unwrap(), 0);
            assert_eq!(cells.add(a, &[5, 7]).unwrap(), 2);
            // Another view starts at its own first row.
            assert_eq!(cells.row(b, 7).unwrap(), 0);
            assert_eq!(cells.of(a), [7, 3, 5, 7]);
            assert_eq!(cells.of(b), [7]);
            assert!(cells.of(ViewIndex(1)).is_empty() && cells.of(ViewIndex(9)).is_empty());
        }
        cells.turn = u32::MAX;
        cells.begin_frame();
        assert_eq!(cells.row(a, 3).unwrap(), 0);
        assert_eq!(cells.row(a, 7).unwrap(), 1);
    }

    /// The log names the frames whose place came or went, and says when it has forgotten.
    #[test]
    fn frames_that_came_or_went_are_named() {
        let mut world = World::new();
        let start = world.spatial.revision();
        assert_eq!(world.spatial.changes_since(start), Some(&[][..]));
        let pose = SpatialFrame::new(DVec3::X, DQuat::IDENTITY);
        let planet = world.frame(pose);
        let ship = world.frame(pose.in_frame(planet));
        assert_eq!(
            world.spatial.changes_since(start),
            Some(&[planet, ship][..])
        );
        // A pose is not a change of the place.
        let (before, moves) = (world.spatial.revision(), world.spatial.moves());
        world.spatial.set(planet, pose).unwrap();
        world.spatial.settle();
        assert_eq!(world.spatial.changes_since(before), Some(&[][..]));
        assert_ne!(world.spatial.moves(), moves);
        // What is inside goes with it.
        assert!(world.spatial.remove(planet));
        world.spatial.settle();
        let mut gone = world.spatial.changes_since(before).unwrap().to_vec();
        gone.sort_unstable();
        gone.dedup();
        let mut both = vec![planet, ship];
        both.sort_unstable();
        assert_eq!(gone, both);
        for _ in 0..=LOG {
            world.frame(pose);
        }
        let last = world.spatial.revision();
        world.spatial.trim_log();
        assert_eq!(world.spatial.changes_since(before), None);
        assert_eq!(world.spatial.changes_since(last), Some(&[][..]));
        // Not a revision of this world.
        assert_eq!(world.spatial.changes_since(last + 1), None);
    }
}
