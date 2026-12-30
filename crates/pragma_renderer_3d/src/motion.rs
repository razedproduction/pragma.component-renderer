//! Where everything was in the frame before (DECISIONS.md #184), and the object ids of views that are smoothed
//! over time (#186): the passes that only those views have.

use std::num::NonZeroU64;

use pragma_math::{Affine3, DIsometry3, DMat4, DVec3, LargeTransform, Quat, Vec3};
use pragma_renderer_core::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, BlendComponent,
    BlendFactor, BlendOperation, BlendState, Buffer, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, ColorTargetState, ColorWrites, Device, PipelineLayout,
    PipelineLayoutDescriptor, RenderPipeline, ShaderStages, TextureSampleType,
    TextureViewDimension,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, DepthLoad, DrawState, GraphBinding, LinearRgba, PipelineKey,
    PrepareContext, RenderError, RenderGraphBuilder, RingUse, SCENE_MOTION_FORMAT, SceneDepth,
    SceneMotion, SceneObjectIds, SpatialFrameId, TextureDesc, ViewDesc, ViewIndex,
};

use crate::data::SceneData;
use crate::lod::slot_of;
use crate::material::Cut;
use crate::pipelines::{LAYOUTS, Pipelines};
use crate::visibility::{Owner, Run, ViewState};
use crate::{GroupInstance, InstanceGroup, InstanceGroupId, MeshInstanceId};

/// `MotionParams` in `motion.slang`.
const PARAMS_BYTES: usize = 144;
const PARAMS_STRIDE: u64 = 256;
/// The rows of a moving object: a matrix, and its first joint.
const RECORD_BYTES: usize = 80;
/// The free bits over the row in the second word of a list.
const ROW: u32 = 0xfff_ffff;

/// A pipeline of these passes: the first draws the whole picture, the others by [`LAYOUTS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Late {
    Screen,
    Moving,
    Cover,
    /// Those that got another shape.
    Shaped,
    /// And whether both sides are drawn.
    Ids(IdCut, bool),
    /// What is drawn as a picture (DECISIONS.md #205): its motion, and its ids.
    Pictures,
    PictureIds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdCut {
    None,
    Mask,
    Blend,
}

const PIPELINES: usize = 1 + 9 * LAYOUTS.len() + 2;

fn place(of: Late, layout: (bool, bool)) -> usize {
    // A row of all layouts for each, one side and both sides.
    let (row, sides) = match of {
        Late::Screen => return 0,
        Late::Pictures => return PIPELINES - 2,
        Late::PictureIds => return PIPELINES - 1,
        Late::Moving => (0usize, false),
        Late::Cover => (1, false),
        Late::Ids(IdCut::None, sides) => (2, sides),
        Late::Ids(IdCut::Mask, sides) => (4, sides),
        Late::Ids(IdCut::Blend, sides) => (6, sides),
        Late::Shaped => (8, false),
    };
    let at = LAYOUTS.iter().position(|of| *of == layout).unwrap_or(0);
    let row = row.saturating_add(usize::from(sides));
    row.saturating_mul(LAYOUTS.len())
        .saturating_add(at)
        .saturating_add(1)
}

/// What the passes of a frame draw.
#[derive(Debug)]
pub(crate) struct LateDraws {
    /// The moving objects of all views.
    runs: Vec<Run>,
    pipelines: [Option<RenderPipeline>; PIPELINES],
    /// By the number of a material type, less one: whether both of its sides are drawn.
    sides: Vec<bool>,
}

impl Default for LateDraws {
    fn default() -> Self {
        Self {
            runs: Vec::new(),
            pipelines: [None; PIPELINES],
            sides: Vec::new(),
        }
    }
}

impl LateDraws {
    fn pipeline(&self, of: Late, layout: (bool, bool)) -> Option<RenderPipeline> {
        self.pipelines.get(place(of, layout)).copied().flatten()
    }

    fn id_of(&self, draw: &crate::data::Draw<'_>) -> Late {
        if draw.is_impostor() {
            return Late::PictureIds;
        }
        let cut = match draw.batch.key.cut {
            Cut::None => IdCut::None,
            Cut::Mask => IdCut::Mask,
            Cut::Blend { .. } => IdCut::Blend,
        };
        let kind = (draw.batch.key.kind as usize).checked_sub(1);
        let sides = kind.and_then(|at| self.sides.get(at));
        Late::Ids(cut, sides.copied().unwrap_or_default())
    }
}

/// How a view gets its motion.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ViewMotion {
    /// Where its parameters are.
    offset: u64,
    /// Its moving objects: their runs, and the first of their list.
    runs: (usize, usize),
    list: u32,
    /// Whether it shows something transparent.
    covers: bool,
}

/// Where an instance was before this frame's commands.
#[derive(Debug, Clone, Copy)]
struct Before {
    owner: Owner,
    transform: LargeTransform,
    frame: Option<SpatialFrameId>,
    /// Its palette in [`Motion::joints`], if it got another one, and where that is in the ring now.
    palette: Option<(usize, usize)>,
    /// It had another shape.
    shaped: bool,
    first: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
struct OnDevice {
    screen_group: BindGroupLayout,
    screen: PipelineLayout,
    group: BindGroupLayout,
    moving: PipelineLayout,
    pictures: PipelineLayout,
}

/// What an instance is now.
pub(crate) struct Now {
    pub transform: LargeTransform,
    pub frame: Option<SpatialFrameId>,
    pub bounds: (Vec3, Vec3),
    pub compact: bool,
    pub skinned: bool,
    pub first_joint: u32,
}

/// The state of these passes from frame to frame.
#[derive(Debug, Default)]
pub(crate) struct Motion {
    on_device: Option<OnDevice>,
    /// None at all before the first view that needs one.
    keys: Vec<Option<PipelineKey>>,
    params: Option<(Buffer, u64)>,
    old: Vec<Buffer>,
    /// Whether this frame's commands are watched, and whether the next frame's will be.
    watches: bool,
    watch: bool,
    /// Counts the frames, from 1 on.
    frame: u32,
    /// How the stars were turned in the last frame that had a night, and the way back to there from this one.
    stars: Option<Quat>,
    turned: Option<DMat4>,
    /// What they changed. By the instances, and by their slots: the place here plus one.
    before: Vec<Before>,
    joints: Vec<Affine3>,
    by_id: std::collections::HashMap<MeshInstanceId, u32>,
    by_slot: Vec<u32>,
    /// Kept for their memory.
    bytes: Vec<u8>,
    list: Vec<[u32; 2]>,
    records: Vec<u8>,
    moved_cells: Vec<bool>,
}

impl Motion {
    /// Forgets what a lost device had.
    pub(crate) fn reset(&mut self) {
        self.on_device = None;
        self.keys.clear();
        self.params = None;
        self.old.clear();
    }

    /// Before the commands of a frame.
    pub(crate) fn begin_frame(&mut self) {
        self.watches = std::mem::take(&mut self.watch);
        self.frame = self.frame.wrapping_add(1).max(1);
        self.before.clear();
        self.joints.clear();
        self.by_id.clear();
    }

    /// How the stars of this frame are turned, if it has a night: what is behind the scene goes with them.
    pub(crate) fn turns(&mut self, stars: Option<Quat>) {
        let stars = stars.map(|turn| turn.normalize_or(Quat::IDENTITY));
        let before = std::mem::replace(&mut self.stars, stars);
        self.turned = match (before, stars) {
            (Some(before), Some(now)) if before != now => Some(DMat4::from_quat(
                before.as_dquat() * now.as_dquat().conjugate(),
            )),
            _ => None,
        };
    }

    pub(crate) const fn watches(&self) -> bool {
        self.watches
    }

    fn entry(
        &mut self,
        id: MeshInstanceId,
        transform: &LargeTransform,
        frame: Option<SpatialFrameId>,
    ) -> Option<&mut Before> {
        // Without memory it counts as unmoved.
        self.by_id.try_reserve(1).ok()?;
        self.before.try_reserve(1).ok()?;
        let next = u32::try_from(self.before.len()).ok()?;
        let at = *self.by_id.entry(id).or_insert(next);
        if at == next {
            self.before.push(Before {
                owner: Owner::Mesh(id),
                transform: *transform,
                frame,
                palette: None,
                shaped: false,
                first: None,
            });
        }
        self.before.get_mut(at as usize)
    }

    /// A drawn instance is about to be another one. The first time in a frame counts.
    pub(crate) fn moves(
        &mut self,
        id: MeshInstanceId,
        transform: &LargeTransform,
        frame: Option<SpatialFrameId>,
    ) {
        if self.watches {
            self.entry(id, transform, frame);
        }
    }

    /// Drawn instances of a group are about to be other ones, from the number `first` on. `noted` has the last frame
    /// in which that was said of each: there the first time counts as well.
    pub(crate) fn moves_group(
        &mut self,
        id: InstanceGroupId,
        group: &InstanceGroup,
        instances: &[GroupInstance],
        first: usize,
        noted: &mut Vec<u32>,
    ) {
        let end = first.saturating_add(instances.len());
        let room = end.saturating_sub(noted.len());
        // Without memory they count as unmoved.
        if !self.watches
            || self.before.try_reserve(instances.len()).is_err()
            || noted.try_reserve(room).is_err()
        {
            return;
        }
        if room > 0 {
            noted.resize(end, 0);
        }
        let noted = noted.get_mut(first..end).unwrap_or_default();
        for ((at, one), noted) in (first..).zip(instances).zip(noted) {
            if std::mem::replace(noted, self.frame) != self.frame {
                self.before.push(Before {
                    owner: Owner::Group(id, u32::try_from(at).unwrap_or(u32::MAX)),
                    transform: group.transform.mul_transform(one.transform),
                    frame: group.frame,
                    palette: None,
                    shaped: false,
                    first: None,
                });
            }
        }
    }

    /// A drawn instance got another palette than `old`.
    pub(crate) fn poses(
        &mut self,
        id: MeshInstanceId,
        transform: &LargeTransform,
        frame: Option<SpatialFrameId>,
        old: &[Affine3],
    ) {
        if !self.watches || self.joints.try_reserve(old.len()).is_err() {
            return;
        }
        let from = self.joints.len();
        if let Some(entry) = self.entry(id, transform, frame)
            && entry.palette.is_none()
        {
            entry.palette = Some((from, from.saturating_add(old.len())));
            self.joints.extend_from_slice(old);
        }
    }

    /// A drawn instance has other vertices than in the frame before, which are still there.
    pub(crate) fn shapes(
        &mut self,
        id: MeshInstanceId,
        transform: &LargeTransform,
        frame: Option<SpatialFrameId>,
    ) {
        if self.watches
            && let Some(entry) = self.entry(id, transform, frame)
        {
            entry.shaped = true;
        }
    }

    /// Before the views of a frame: finds the slots of what moved. `slot_of` is where an instance is.
    pub(crate) fn begin_views(
        &mut self,
        frame: &mut LateDraws,
        slot_of: impl Fn(Owner) -> Option<u32>,
    ) -> Result<(), RenderError> {
        frame.runs.clear();
        frame.pipelines = [None; PIPELINES];
        self.bytes.clear();
        self.by_slot.clear();
        for (at, before) in (1u32..).zip(&self.before) {
            let Some(slot) = slot_of(before.owner) else {
                continue;
            };
            let slot = slot as usize;
            if self.by_slot.len() <= slot {
                let more = slot.saturating_add(1).saturating_sub(self.by_slot.len());
                self.by_slot
                    .try_reserve(more)
                    .map_err(|_| RenderError::out_of_memory(more))?;
                self.by_slot.resize(slot.saturating_add(1), 0);
            }
            if let Some(place) = self.by_slot.get_mut(slot) {
                *place = at;
            }
        }
        Ok(())
    }

    /// The motion of `view`, which was `last` in the frame before. `state` is what it sees, and its cells are in
    /// its table from `first_row` on; `now` is what is in a slot, with the first joint of its palette.
    #[expect(clippy::too_many_arguments, reason = "one caller")]
    pub(crate) fn view(
        &mut self,
        cx: &mut PrepareContext<'_>,
        view: &ViewDesc,
        last: &ViewDesc,
        state: &ViewState,
        first_row: u32,
        covers: bool,
        out: &mut LateDraws,
        opaque: impl Fn(u32) -> bool,
        now: impl Fn(&PrepareContext<'_>, u32) -> Option<Now>,
    ) -> Result<ViewMotion, RenderError> {
        self.moved_cells.clear();
        let (_, any) = cx.frame_poses_moved();
        self.moved_cells.extend(state.cells.iter().map(|&cell| {
            any && cx
                .cell_place(cell)
                .is_some_and(|(frame, _)| cx.frame_pose(frame) != cx.last_frame_pose(frame))
        }));
        self.list.clear();
        self.records.clear();
        let from = out.runs.len();
        let to_clip = last.clip_from_relative();
        for run in &state.runs {
            if !opaque(run.batch) {
                continue;
            }
            let first = self.list.len();
            let entries = run.first as usize..run.first.saturating_add(run.count) as usize;
            for &words in state.list.get(entries).unwrap_or_default() {
                let slot = slot_of(words[0]);
                let known = self.by_slot.get(slot as usize).copied().unwrap_or(0);
                let known = (known as usize).checked_sub(1);
                let carried = self.moved_cells.get((words[1] & ROW) as usize);
                if known.is_none() && carried != Some(&true) {
                    continue;
                }
                let Some(now) = now(cx, slot) else {
                    continue;
                };
                let before = known.and_then(|at| self.before.get_mut(at));
                let (transform, frame) = before
                    .as_ref()
                    .map_or((now.transform, now.frame), |b| (b.transform, b.frame));
                let palette = before.as_ref().and_then(|before| before.palette);
                let shaped = before.as_ref().is_some_and(|before| before.shaped);
                let same = transform == now.transform && frame == now.frame && !shaped;
                if same && palette.is_none() && carried != Some(&true) {
                    continue;
                }
                let Some(pose) = cx.last_frame_pose(frame) else {
                    continue;
                };
                let mut joint = 0;
                if now.skinned {
                    joint = now.first_joint;
                    if let (Some(before), Some((start, end))) = (before, palette) {
                        joint = match before.first {
                            Some(first) => first,
                            None => {
                                let old = self.joints.get(start..end).unwrap_or_default();
                                let first = match write_joints(cx, old) {
                                    // No room for it: its limbs have no motion of their own, and the picture stays.
                                    Err(
                                        RenderError::LimitExceeded { .. }
                                        | RenderError::OutOfMemory { .. },
                                    ) => joint,
                                    first => first?,
                                };
                                *before.first.insert(first)
                            }
                        };
                    }
                }
                let placed = placed(&transform, pose, last.origin(), &now);
                let matrix = (to_clip * placed).as_mat4();
                self.list
                    .try_reserve(1)
                    .and_then(|()| self.records.try_reserve(RECORD_BYTES))
                    .map_err(|_| RenderError::out_of_memory(RECORD_BYTES))?;
                self.list.push(words);
                let at = self.records.len();
                self.records.resize(at.saturating_add(RECORD_BYTES), 0);
                let mut w = ByteWriter::new(self.records.get_mut(at..).unwrap_or_default());
                w.mat4(matrix);
                w.u32(joint);
            }
            let count = self.list.len().saturating_sub(first);
            if count > 0 {
                out.runs
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(size_of::<Run>()))?;
                out.runs.push(Run {
                    first: u32::try_from(first).unwrap_or(u32::MAX),
                    count: u32::try_from(count).unwrap_or(u32::MAX),
                    ..*run
                });
            }
        }
        let mut found = ViewMotion {
            offset: self.bytes.len() as u64,
            runs: (from, out.runs.len()),
            list: 0,
            covers,
        };
        let mut records = 0;
        if !self.list.is_empty() {
            let written = cx.ring().write_list(&self.list, first_row);
            let written = written.and_then(|list| {
                let records = cx.ring().write(&self.records, RingUse::Table)?;
                Ok((list.start, records.offset / 16))
            });
            match written {
                Ok((list, row)) => (found.list, records) = (list, row),
                Err(error @ RenderError::LimitExceeded { .. }) => {
                    // They are smoothed as if they stood still.
                    let lost = u32::try_from(self.list.len()).unwrap_or(u32::MAX);
                    cx.skipped("motion of a mesh instance", lost, error);
                    out.runs.truncate(from);
                    found.runs = (from, from);
                }
                Err(error) => return Err(error),
            }
        }
        let still = view.clip_from_relative().try_inverse();
        let still = still.unwrap_or(DMat4::IDENTITY);
        let step = DMat4::from_translation(view.origin() - last.origin());
        let start = self.bytes.len();
        self.bytes
            .resize(start.saturating_add(PARAMS_STRIDE as usize), 0);
        let mut w = ByteWriter::new(self.bytes.get_mut(start..).unwrap_or_default());
        w.mat4((to_clip * step * still).as_mat4());
        w.mat4((to_clip * self.turned.unwrap_or(DMat4::IDENTITY) * still).as_mat4());
        w.f32s(&[view.jitter().x, view.jitter().y]);
        w.u32(found.list);
        w.u32(records);
        Ok(found)
    }

    /// After the views: the pipelines for what they draw, and their parameters. `motion` and `ids` are the views
    /// that have each.
    pub(crate) fn end_views(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        frame: &mut SceneData,
        sides: impl Iterator<Item = bool>,
        views: impl Iterator<Item = (Option<ViewMotion>, bool)>,
    ) -> Result<(), RenderError> {
        self.old
            .retain(|buffer| cx.device().destroy_buffer(*buffer).is_err());
        let mut late = std::mem::take(&mut frame.late);
        late.sides.clear();
        late.sides.extend(sides);
        let mut wanted = [None; PIPELINES];
        let mut want = |of: Late, layout: (bool, bool)| {
            if let Some(place) = wanted.get_mut(place(of, layout)) {
                *place = Some((of, layout));
            }
        };
        for (draws, (motion, ids)) in frame.views.iter().zip(views) {
            if let Some(motion) = motion {
                want(Late::Screen, (true, false));
                let runs = late.runs.get(motion.runs.0..motion.runs.1);
                for draw in frame.draws_of(runs.unwrap_or_default(), motion.list) {
                    want(moving(&draw), draw.layout());
                }
                if motion.covers {
                    for draw in frame.blended(draws) {
                        want(Late::Cover, draw.layout());
                    }
                }
            }
            if ids {
                for draw in frame.draws(draws).chain(frame.blended(draws)) {
                    want(late.id_of(&draw), draw.layout());
                }
            }
        }
        if wanted.iter().any(Option::is_some) {
            self.register(cx, pipelines, &wanted)?;
            let keys = self.keys.iter().zip(wanted);
            let keys = keys.filter_map(|(key, wanted)| key.filter(|_| wanted.is_some()));
            cx.compile_now(keys)?;
            for ((out, key), wanted) in late.pipelines.iter_mut().zip(&self.keys).zip(wanted) {
                *out = key
                    .filter(|_| wanted.is_some())
                    .and_then(|key| cx.pipeline(key, None));
            }
        }
        frame.late = late;
        if !self.bytes.is_empty() {
            let size = self.bytes.len() as u64;
            let buffer = match self.params {
                Some((buffer, room)) if room >= size => buffer,
                _ => {
                    let room = size.next_power_of_two();
                    let buffer = cx.device().create_buffer(&BufferDescriptor {
                        label: Some("motion"),
                        size: room,
                        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    })?;
                    self.old
                        .extend(self.params.replace((buffer, room)).map(|(old, _)| old));
                    buffer
                }
            };
            cx.device().write_buffer(buffer, 0, &self.bytes)?;
            cx.capture(&self.bytes);
        }
        Ok(())
    }

    /// Registers those in `wanted` that are not.
    fn register(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        wanted: &[Option<(Late, (bool, bool))>; PIPELINES],
    ) -> Result<(), RenderError> {
        let on_device = match self.on_device {
            Some(on_device) => on_device,
            None => *self
                .on_device
                .insert(OnDevice::new(cx.device(), pipelines)?),
        };
        self.keys.resize(PIPELINES, None);
        for (key, wanted) in self.keys.iter_mut().zip(*wanted) {
            if let (None, Some((of, layout))) = (&key, wanted) {
                let group = match of {
                    Late::Screen => on_device.screen,
                    Late::Pictures => on_device.pictures,
                    _ => on_device.moving,
                };
                let made = pipelines.late(of, layout, group, &mut |root, defs, desc| {
                    cx.register_pipeline(root, defs, desc)
                });
                *key = Some(made?);
            }
        }
        Ok(())
    }

    /// Starts what views take that are smoothed over time, for settings that want that: everything that is drawn
    /// may move, and has ids if the views have some.
    pub(crate) fn prepare<'a>(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        sides: impl Iterator<Item = bool>,
        draws: impl Iterator<Item = crate::data::Draw<'a>>,
        ids: bool,
    ) -> Result<(), RenderError> {
        let late = LateDraws {
            sides: sides.collect(),
            ..LateDraws::default()
        };
        let mut wanted = [None; PIPELINES];
        let mut want = |of: Late, layout: (bool, bool)| {
            if let Some(place) = wanted.get_mut(place(of, layout)) {
                *place = Some((of, layout));
            }
        };
        want(Late::Screen, (true, false));
        for draw in draws {
            let blends = matches!(draw.batch.key.cut, Cut::Blend { .. });
            let of = if blends { Late::Cover } else { moving(&draw) };
            want(of, draw.layout());
            if draw.batch.key.morph.is_some() && !blends {
                want(Late::Shaped, draw.layout());
            }
            if ids {
                want(late.id_of(&draw), draw.layout());
            }
        }
        self.register(cx, pipelines, &wanted)?;
        let keys = self.keys.iter().zip(wanted);
        cx.prepare_settings(keys.filter_map(|(key, wanted)| key.filter(|_| wanted.is_some())))
    }

    /// Watches the commands of the next frame.
    pub(crate) fn watch_next(&mut self, cx: &mut PrepareContext<'_>) {
        self.watch = true;
        cx.keep_frame_poses();
    }

    /// Adds the passes that make [`SceneMotion`] of a view.
    pub(crate) fn build(
        &self,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
        motion: ViewMotion,
    ) -> Result<(), RenderError> {
        let (Some(on_device), Some((buffer, _)), Some(depth)) = (
            self.on_device,
            self.params,
            graph.written_slot::<SceneDepth>(),
        ) else {
            return Ok(());
        };
        let params = GraphBinding::ExternalBuffer(BufferBinding {
            buffer,
            offset: motion.offset,
            size: NonZeroU64::new(PARAMS_BYTES as u64),
        });
        let (width, height) = view.extent();
        let desc = TextureDesc::new(width, height, SCENE_MOTION_FORMAT);
        let target = graph.create_texture("scene motion", desc);
        let mut pass = graph.raster_pass("motion");
        let group = pass.bind_group(
            on_device.screen_group,
            &[(0, params), (1, GraphBinding::Texture(depth))],
        );
        let mut target = pass.write_color(target, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        pass.record(move |cx, rp| {
            let late = &cx.data::<SceneData>()?.late;
            if let Some(pipeline) = late.pipeline(Late::Screen, (true, false)) {
                let (view, offset) = cx.view_bind_group();
                rp.set_pipeline(pipeline);
                rp.set_bind_group(0, view, &[offset]);
                rp.set_bind_group(1, cx.bind_group(group)?, &[]);
                rp.draw(0..3, 0..1);
            }
            Ok(())
        });
        if motion.runs.0 != motion.runs.1 || motion.covers {
            let index = view.index();
            let mut pass = graph.raster_pass("motion of objects");
            let group = pass.bind_group(on_device.group, &[(0, params)]);
            target = pass.write_color(target, ColorLoad::Load);
            pass.read_depth(depth);
            pass.record(move |cx, rp| {
                let scene = cx.data::<SceneData>()?;
                let view = scene.require(index)?;
                let mut state = DrawState::new(cx);
                let (own, offset) = cx.view_bind_group();
                state.bind_group(rp, 0, own, &[offset]);
                state.bind_group(rp, 1, cx.bind_group(group)?, &[]);
                state.bind_group(rp, 3, cx.instance_bind_group(), &[0]);
                let runs = scene.late.runs.get(motion.runs.0..motion.runs.1);
                let moving = scene.draws_of(runs.unwrap_or_default(), motion.list);
                let moving = moving.map(|draw| (self::moving(&draw), draw));
                let covers = scene.blended(&view.draws).filter(|_| motion.covers);
                for (of, draw) in moving.chain(covers.map(|draw| (Late::Cover, draw))) {
                    if let Some(pipeline) = scene.late.pipeline(of, draw.layout()) {
                        state.pipeline(rp, pipeline);
                        state.bind_group(rp, 2, draw.group(), &[]);
                        match draw.batch.before.filter(|_| of == Late::Shaped) {
                            Some(before) => {
                                let instances = draw.instances;
                                draw.batch
                                    .draw_moved(rp, &mut state, &before, draw.level, instances);
                            }
                            None => draw.draw(rp, &mut state),
                        }
                    }
                }
                Ok(())
            });
        }
        graph.set_slot::<SceneMotion>(target);
        Ok(())
    }

    /// Draws the ids of a view, with a depth of their own.
    pub(crate) fn build_ids(
        graph: &mut RenderGraphBuilder,
        index: ViewIndex,
    ) -> Result<(), RenderError> {
        let ids = graph.slot::<SceneObjectIds>()?;
        let depth = graph.slot::<SceneDepth>()?;
        let mut pass = graph.raster_pass("object ids");
        let ids = pass.write_color(ids, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        let depth = pass.write_depth(depth, DepthLoad::Clear(0.0));
        pass.record(move |cx, rp| {
            let scene = cx.data::<SceneData>()?;
            let view = scene.require(index)?;
            let mut state = DrawState::new(cx);
            let (own, offset) = cx.view_bind_group();
            state.bind_group(rp, 0, own, &[offset]);
            let (group, offset) = view.bind_group();
            state.bind_group(rp, 1, group, &[offset]);
            state.bind_group(rp, 3, cx.instance_bind_group(), &[0]);
            for draw in scene.draws(&view.draws).chain(scene.blended(&view.draws)) {
                let of = scene.late.id_of(&draw);
                if let Some(pipeline) = scene.late.pipeline(of, draw.layout()) {
                    state.pipeline(rp, pipeline);
                    state.bind_group(rp, 2, draw.group(), &[]);
                    draw.draw(rp, &mut state);
                }
            }
            Ok(())
        });
        graph.set_slot::<SceneObjectIds>(ids);
        graph.set_slot::<SceneDepth>(depth);
        Ok(())
    }
}

/// How a moving object is drawn.
fn moving(draw: &crate::data::Draw<'_>) -> Late {
    match draw.batch.before {
        _ if draw.is_impostor() => Late::Pictures,
        Some(_) => Late::Shaped,
        None => Late::Moving,
    }
}

/// Puts a palette into the ring. Returns its first joint, in matrices.
fn write_joints(cx: &mut PrepareContext<'_>, joints: &[Affine3]) -> Result<u32, RenderError> {
    let size = u32::try_from(joints.len().saturating_mul(64)).unwrap_or(u32::MAX);
    let (alloc, bytes) = cx.ring().alloc(size, RingUse::Table)?;
    let mut writer = ByteWriter::new(bytes);
    for matrix in joints {
        writer.mat4(matrix.to_mat4());
    }
    Ok(alloc.offset / 64)
}

/// From the vertices of a mesh to where they were around the camera at `origin`.
fn placed(transform: &LargeTransform, frame: DIsometry3, origin: DVec3, now: &Now) -> DMat4 {
    let mut placed = *transform;
    // As in `write_object`: compact vertices are fractions of the bounds.
    if now.compact && !now.skinned {
        let (lo, hi) = now.bounds;
        placed.translation = placed.transform_point3(lo.as_dvec3());
        placed.scale *= hi - lo;
    }
    DMat4::from_scale_rotation_translation(
        placed.scale.as_dvec3(),
        frame.rotation * placed.rotation.as_dquat(),
        frame.transform_point3(placed.translation) - origin,
    )
}

impl OnDevice {
    fn new(device: &mut Device, pipelines: &Pipelines) -> Result<Self, RenderError> {
        let params = BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(PARAMS_BYTES as u64),
            },
        };
        let depth = BindGroupLayoutEntry {
            binding: 1,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: false },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
        };
        let screen_group = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("motion (group 1)"),
            entries: &[params, depth],
        })?;
        let group = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("motion of objects (group 1)"),
            entries: &[params],
        })?;
        let screen = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("motion"),
            bind_group_layouts: &[pipelines.scene.view, screen_group],
        })?;
        let mut layout = |materials| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("motion of objects"),
                bind_group_layouts: &[
                    pipelines.scene.view,
                    group,
                    materials,
                    pipelines.scene.objects,
                ],
            })
        };
        let moving = layout(pipelines.materials.plain)?;
        let pictures = layout(pipelines.materials.maps)?;
        Ok(Self {
            screen_group,
            screen,
            group,
            moving,
            pictures,
        })
    }
}

/// Only blue, and the most of it.
pub(crate) const COVER: ColorTargetState = {
    let most = BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Max,
    };
    ColorTargetState {
        format: SCENE_MOTION_FORMAT,
        blend: Some(BlendState {
            color: most,
            alpha: most,
        }),
        write_mask: ColorWrites::BLUE,
    }
};

/// `MotionParams` of `motion.slang` is what [`Motion::view`] writes.
#[test]
fn the_parameters_match_the_upload() {
    use crate::spirv::members;
    let motion = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::motion").then_some(spirv))
        .unwrap();
    let layout = members(motion, "MotionParams");
    let found: Vec<_> = layout.iter().map(|m| (&*m.name, m.offset)).collect();
    let wanted = [
        ("surfaces", 0),
        ("behind", 64),
        ("jitter", 128),
        ("list", 136),
        ("records", 140),
    ];
    assert_eq!(found, wanted);
}
