//! Instances whose meshes take other shapes by weights (DECISIONS.md #41, #204): a compute pass writes their vertices
//! before anything draws them, into pages that all passes then read as they read a mesh.

use std::num::NonZeroU64;

use pragma_math::Vec3;
use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, ComputePipeline, Device, PipelineLayoutDescriptor,
    ShaderStages,
};
use pragma_renderer_core::{
    GpuMesh, IdTable, InitContext, PipelineKey, PrepareContext, RenderError, RenderGraphBuilder,
    VertexPool, VertexRegion,
};

use crate::MeshInstanceId;
use crate::batch::Batch;
use crate::data::SceneData;
use crate::registry::{Registry, optional};
use crate::visibility::Shared;

/// The words of a job before its weights, `HEADER` in `morph.slang`.
const HEADER: usize = 8;
/// The vertices of a workgroup.
const GROUP: u32 = 64;
/// `Step` in `morph.slang`: at the offsets that a uniform can have everywhere.
const STEP_STRIDE: usize = 256;
/// Frames in which nothing draws an instance, or nothing uses a bind group, before they give back what they have.
const IDLE: u32 = 60;

pub(crate) enum MorphCommand {
    Begin(MeshInstanceId, usize),
    Weight(f32),
}

/// What an instance has.
#[derive(Debug, Default)]
struct Morph {
    weights: Vec<f32>,
    /// What `now` was made with, if it was: the mesh and the weights.
    made: Option<u64>,
    shown: Vec<f32>,
    /// The levels that `now` has of them, a bit for each: those that something drew since.
    levels: u8,
    /// What `before` was made with.
    last: Vec<f32>,
    now: Option<VertexRegion>,
    /// The vertices of the frame before, while the motion of a view is wanted.
    before: Option<VertexRegion>,
    /// The frames since something drew it.
    idle: u32,
    /// There was no room for it: until it gets other weights it is drawn without.
    refused: bool,
}

#[derive(Debug, Clone, Copy)]
struct Kit {
    buffers: BindGroupLayout,
    work: BindGroupLayout,
    key: PipelineKey,
}

/// The buffers that a dispatch goes from and to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pages {
    source: Buffer,
    morphs: Buffer,
    target: Buffer,
}

#[derive(Debug, Clone, Copy)]
struct Group {
    pages: Pages,
    group: BindGroup,
    idle: u32,
}

/// An instance to write in this frame.
#[derive(Debug, Clone, Copy)]
struct Job {
    /// The place of its bind group.
    group: usize,
    batch: u32,
    id: MeshInstanceId,
    mesh: GpuMesh,
    target: VertexRegion,
    /// The levels to write, a bit for each.
    levels: u8,
    /// With the weights of the frame before.
    last: bool,
}

/// The vertices of a job that follow each other.
#[derive(Debug, Clone, Copy, Default)]
struct Span {
    first: u32,
    end: u32,
}

impl Job {
    /// The vertices of its levels.
    fn levels(&self) -> impl Iterator<Item = Span> {
        let lods = self.mesh.lods().iter().map(|lod| lod.first_vertex);
        let starts = std::iter::once(0).chain(lods.clone());
        let ends = lods.chain(std::iter::once(self.target.vertices));
        let all = (0u32..).zip(starts.zip(ends));
        all.filter(|(level, _)| u32::from(self.levels).wrapping_shr(*level) & 1 != 0)
            .map(|(_, (first, end))| Span { first, end })
    }

    /// The workgroups for them, by number. A group that two levels share is there once.
    fn groups(&self) -> impl Iterator<Item = Span> {
        let mut done = 0;
        self.levels().map(move |span| {
            let first = span.first.checked_div(GROUP).unwrap_or(0).max(done);
            done = span.end.div_ceil(GROUP).max(first);
            Span { first, end: done }
        })
    }

    fn count(&self) -> u32 {
        self.groups().fold(0, |sum, span| {
            sum.saturating_add(span.end.saturating_sub(span.first))
        })
    }
}

/// What drawing an instance needs to know.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Drawn {
    /// The place of its batch, which it has for itself.
    pub batch: u32,
    pub mesh: GpuMesh,
    /// Whether a view or a shadow has it in this frame.
    pub shown: bool,
}

/// The dispatches of a frame.
#[derive(Debug, Default)]
pub(crate) struct Morphing {
    pipeline: Option<ComputePipeline>,
    work: Option<BindGroup>,
    /// The pages, the offset of the step, and the workgroups.
    steps: Vec<(BindGroup, u32, u32)>,
}

#[derive(Debug, Default)]
pub(crate) struct Morphs {
    kit: Option<Kit>,
    states: IdTable<MeshInstanceId, Morph>,
    /// Those that the last plan had no room for.
    refused: Vec<MeshInstanceId>,
    pool: VertexPool,
    groups: Vec<Group>,
    /// The buffer of the jobs, how large it is, and what binds it.
    work: Option<(Buffer, u64, BindGroup)>,
    old: Vec<(Buffer, BindGroup)>,
    pending: Option<(MeshInstanceId, usize)>,
    incoming: Vec<f32>,
    /// The frames that were submitted before the one that writes `jobs`.
    pending_since: Option<u64>,
    /// The levels of each batch that this frame draws, a bit for each.
    drawn: Vec<u8>,
    /// Kept for their memory.
    jobs: Vec<Job>,
    words: Vec<u32>,
    bytes: Vec<u8>,
}

impl Morphs {
    /// Forgets what a lost device had.
    pub(crate) fn reset(&mut self) {
        self.kit = None;
        self.pool = VertexPool::default();
        self.groups.clear();
        self.work = None;
        self.old.clear();
        for (_, morph) in self.states.iter_mut() {
            (morph.made, morph.now, morph.before) = (None, None, None);
            morph.refused = false;
        }
    }

    /// At the start: registers the pipeline.
    pub(crate) fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.reset();
        self.kit = optional(Kit::new(cx))?;
        Ok(())
    }

    /// Takes a command; `known` says whether there is such an instance. Returns that of a complete update that
    /// changes something, and counts a stale id.
    pub(crate) fn command(
        &mut self,
        command: MorphCommand,
        known: impl FnOnce(MeshInstanceId) -> bool,
        stale: &mut u32,
    ) -> Result<Option<MeshInstanceId>, RenderError> {
        let (id, count) = match command {
            MorphCommand::Begin(id, count) => {
                self.incoming.clear();
                self.pending = known(id).then_some((id, count));
                if self.pending.is_none() {
                    *stale = stale.saturating_add(1);
                    return Ok(None);
                }
                self.incoming
                    .try_reserve(count)
                    .map_err(|_| RenderError::out_of_memory(count))?;
                (id, count)
            }
            MorphCommand::Weight(weight) => {
                let Some(pending) = self.pending else {
                    return Ok(None);
                };
                self.incoming.push(weight);
                pending
            }
        };
        if self.incoming.len() < count {
            return Ok(None);
        }
        self.pending = None;
        if count == 0 {
            return Ok(self.remove(id).then_some(id));
        }
        if !self.states.contains(id) {
            self.states.insert(id, Morph::default())?;
        }
        let Some(morph) = self.states.get_mut(id) else {
            return Ok(None);
        };
        if morph.weights == self.incoming {
            return Ok(None);
        }
        std::mem::swap(&mut morph.weights, &mut self.incoming);
        morph.refused = false;
        Ok(Some(id))
    }

    /// Forgets the weights of an instance. Returns whether it had some.
    pub(crate) fn remove(&mut self, id: MeshInstanceId) -> bool {
        let Some(morph) = self.states.remove(id) else {
            return false;
        };
        for region in morph.now.into_iter().chain(morph.before) {
            self.pool.release(region);
        }
        true
    }

    /// The mesh as `id` is drawn with it: with the bounds of its shape, where it has weights
    /// and `mesh` has targets, which add `reach`. And what the shape adds to the bounds.
    pub(crate) fn shape(
        &self,
        id: MeshInstanceId,
        mesh: &GpuMesh,
        reach: &[(Vec3, Vec3)],
    ) -> Option<(GpuMesh, (Vec3, Vec3))> {
        mesh.morphs?;
        let morph = self.states.get(id)?;
        if morph.refused {
            return None;
        }
        let grown = grown(&morph.weights, reach);
        let mut mesh = *mesh;
        mesh.bounds.0 += grown.0;
        mesh.bounds.1 += grown.1;
        Some((mesh, grown))
    }

    /// After the views are found: gives the instances that are drawn their vertices, and says what has to be
    /// written: only the levels that something draws. `find` is how one is drawn, `None` for one without a shape.
    /// With `watch` the vertices of the frame before are kept, and `moved` hears of those that have some. One without
    /// room is left out of this frame and is one of those that this returns: they are to be written again, without a
    /// shape.
    pub(crate) fn plan(
        &mut self,
        cx: &mut PrepareContext<'_>,
        batches: &mut [Option<Batch>],
        (visible, watch): (&Shared, bool),
        find: impl Fn(&PrepareContext<'_>, MeshInstanceId) -> Option<Drawn>,
        mut moved: impl FnMut(MeshInstanceId),
        out: &mut Morphing,
    ) -> Result<&[MeshInstanceId], RenderError> {
        out.steps.clear();
        self.refused.clear();
        if self.pending_since.take() == Some(cx.submitted_frames()) {
            // The frame that should have written them was not drawn.
            for job in &self.jobs {
                if let Some(morph) = self.states.get_mut(job.id) {
                    morph.made = None;
                }
            }
        }
        self.jobs.clear();
        if !self.states.is_empty() {
            visible.levels(batches.len(), &mut self.drawn)?;
        }
        let mut without = (0u32, None);
        for (id, morph) in self.states.iter_mut() {
            let drawn = find(cx, id);
            let Some(drawn) = drawn.filter(|drawn| drawn.shown) else {
                // The memory of what nobody sees is for others.
                morph.idle = morph.idle.saturating_add(1);
                if morph.idle > IDLE {
                    for region in morph.now.take().into_iter().chain(morph.before.take()) {
                        self.pool.release(region);
                    }
                    morph.made = None;
                }
                continue;
            };
            let Some(batch) = batches
                .get_mut(drawn.batch as usize)
                .filter(|batch| batch.is_some())
            else {
                continue;
            };
            // Drawn in the frame before, too: then what is there was seen.
            let seen = std::mem::take(&mut morph.idle) == 0;
            let mesh = &drawn.mesh;
            let Some(targets) = mesh.morphs else {
                continue;
            };
            let stride = mesh.stride;
            let fits = |region: &VertexRegion| {
                (region.stride, region.vertices) == (stride, targets.vertices)
            };
            let levels = self.drawn.get(drawn.batch as usize);
            let levels = levels.copied().unwrap_or(0);
            let mut before = None;
            let fresh = morph.made != Some(mesh.revision) || morph.shown != morph.weights;
            if fresh || levels & !morph.levels != 0 {
                // What the frame before had of them.
                let mut had = morph.levels;
                if fresh {
                    let same = morph.made == Some(mesh.revision);
                    if !(watch && same && seen) {
                        if let Some(region) = morph.before.take() {
                            self.pool.release(region);
                        }
                    } else if morph.before.is_none() {
                        // Without memory it counts as unmoved.
                        morph.before = self.pool.claim(cx.device(), stride, targets.vertices).ok();
                    }
                    if morph.before.is_some() {
                        std::mem::swap(&mut morph.now, &mut morph.before);
                        std::mem::swap(&mut morph.shown, &mut morph.last);
                        before = morph.before;
                    }
                    if let Some(region) = morph.now.filter(|region| !fits(region)) {
                        self.pool.release(region);
                        morph.now = None;
                    }
                    morph.levels = 0;
                } else {
                    had = levels;
                }
                let target = match morph.now {
                    Some(region) => Ok(region),
                    None => self.pool.claim(cx.device(), stride, targets.vertices),
                };
                let made = target.and_then(|target| {
                    morph.now = Some(target);
                    let kit = match self.kit {
                        Some(kit) => kit,
                        None => *self.kit.insert(Kit::new(cx)?),
                    };
                    let out_of_memory = |_| RenderError::out_of_memory(size_of::<Job>());
                    self.jobs.try_reserve(2).map_err(out_of_memory)?;
                    if fresh {
                        morph.shown.clear();
                        let room = morph.weights.len();
                        morph.shown.try_reserve(room).map_err(out_of_memory)?;
                        morph.shown.extend_from_slice(&morph.weights);
                    }
                    let mut job = |target: VertexRegion, levels: u8, last: bool| {
                        let pages = Pages {
                            source: mesh.vertices,
                            morphs: targets.buffer,
                            target: target.buffer,
                        };
                        let group = group_of(&mut self.groups, cx.device(), kit, pages)?;
                        Ok::<_, RenderError>(Job {
                            group,
                            batch: drawn.batch,
                            id,
                            mesh: *mesh,
                            target,
                            levels,
                            last,
                        })
                    };
                    let now = job(target, levels & !morph.levels, false)?;
                    // A level that nothing drew in the frame before has moved since then as well.
                    let missing = levels & !had;
                    let old = before.filter(|_| missing != 0);
                    let old = old.map(|target| job(target, missing, true)).transpose()?;
                    self.jobs.push(now);
                    self.jobs.extend(old);
                    morph.levels |= levels;
                    Ok(())
                });
                match made {
                    Ok(()) => {}
                    Err(error) if lost(&error) => return Err(error),
                    Err(error) => {
                        for region in morph.now.take().into_iter().chain(morph.before.take()) {
                            self.pool.release(region);
                        }
                        morph.made = None;
                        morph.refused = true;
                        *batch = None;
                        without = (without.0.saturating_add(1), Some(error));
                        self.refused.push(id);
                        continue;
                    }
                }
                morph.made = Some(mesh.revision);
                if before.is_some() {
                    moved(id);
                }
            } else if !watch && let Some(region) = morph.before.take() {
                self.pool.release(region);
            }
            if let (Some(batch), Some(now)) = (batch, morph.now) {
                batch.gpu.vertices = now.buffer;
                batch.gpu.base_vertex = i32::try_from(now.first_vertex).unwrap_or(i32::MAX);
                batch.gpu.vertex_offset = now.offset();
                batch.before = before;
            }
        }
        match self.write(cx, out) {
            Ok(()) => {
                self.pending_since = (!self.jobs.is_empty()).then(|| cx.submitted_frames());
            }
            Err(error) if lost(&error) => return Err(error),
            Err(error) => {
                out.steps.clear();
                let lost = || self.jobs.iter().filter(|job| !job.last);
                without = (without.0.saturating_add(lost().count() as u32), Some(error));
                for job in lost() {
                    if let Some(morph) = self.states.get_mut(job.id) {
                        (morph.made, morph.refused) = (None, true);
                    }
                    if let Some(batch) = batches.get_mut(job.batch as usize) {
                        *batch = None;
                    }
                    self.refused.push(job.id);
                }
            }
        }
        if let (count, Some(error)) = without {
            cx.skipped("morph targets of a mesh instance", count, error);
        }
        self.tidy(cx.device())?;
        Ok(&self.refused)
    }

    /// Writes the jobs for the device.
    fn write(
        &mut self,
        cx: &mut PrepareContext<'_>,
        out: &mut Morphing,
    ) -> Result<(), RenderError> {
        if self.jobs.is_empty() {
            return Ok(());
        }
        let Some(kit) = self.kit else {
            return Err(RenderError::invalid("morph targets", "no pipeline"));
        };
        // Jobs with the same pages are one dispatch. In the order of the instances otherwise.
        self.jobs
            .sort_unstable_by_key(|job| (job.group, job.batch, job.last));
        let most = cx
            .device()
            .limits()
            .max_compute_workgroups_per_dimension
            .max(1);
        let (mut groups, mut weights) = (0usize, 0usize);
        for job in &self.jobs {
            groups = groups.saturating_add(job.count() as usize);
            weights = weights.saturating_add(targets_of(&self.states, job).len());
        }
        let entries = groups.saturating_mul(2);
        // The steps, then two words for each workgroup, then the jobs.
        let steps = {
            let mut steps = 0usize;
            for of in self.jobs.chunk_by(|a, b| a.group == b.group) {
                let groups = of
                    .iter()
                    .fold(0u32, |sum, job| sum.saturating_add(job.count()));
                steps = steps.saturating_add(groups.div_ceil(most) as usize);
            }
            steps
        };
        let start = steps.saturating_mul(STEP_STRIDE / 4);
        let total = start
            .saturating_add(entries)
            .saturating_add(self.jobs.len().saturating_mul(HEADER))
            .saturating_add(weights);
        let limits = cx.device().limits();
        let room = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        let size = (total as u64).saturating_mul(4);
        if size > room {
            return Err(RenderError::limit_exceeded("morph targets", size, room));
        }
        let word = |at: usize| u32::try_from(at).unwrap_or(u32::MAX);
        self.words.clear();
        self.words
            .try_reserve(total)
            .map_err(|_| RenderError::out_of_memory(total))?;
        self.words.resize(start.saturating_add(entries), 0);
        let mut entry = start;
        for job in &self.jobs {
            let at = word(self.words.len());
            for group in job.groups().flat_map(|span| span.first..span.end) {
                if let Some([to, vertex]) = self
                    .words
                    .get_mut(entry..entry.saturating_add(2))
                    .and_then(|words| words.first_chunk_mut::<2>())
                {
                    (*to, *vertex) = (at, group.saturating_mul(GROUP));
                }
                entry = entry.saturating_add(2);
            }
            let weights = targets_of(&self.states, job);
            let mesh = &job.mesh;
            let words = |stride: u64| u32::try_from(stride / 4).unwrap_or(u32::MAX);
            let first = mesh.base_vertex.unsigned_abs();
            self.words.extend_from_slice(&[
                words(mesh.stride),
                job.target.vertices,
                first.saturating_mul(words(mesh.stride)),
                job.target.first_vertex.saturating_mul(words(mesh.stride)),
                mesh.morphs.map_or(0, |morphs| morphs.first_word),
                word(weights.len()),
                mesh.morphs.map_or(0, |morphs| morphs.entry_words),
                0,
            ]);
            self.words
                .extend(weights.iter().map(|weight| weight.to_bits()));
        }
        let (mut first, mut step) = (word(start), 0usize);
        for of in self.jobs.chunk_by(|a, b| a.group == b.group) {
            let mut left = of
                .iter()
                .fold(0u32, |sum, job| sum.saturating_add(job.count()));
            let group = of.first().and_then(|job| self.groups.get(job.group));
            while let (Some(group), true) = (group, left > 0) {
                let now = left.min(most);
                let at = step.saturating_mul(STEP_STRIDE / 4);
                if let Some(to) = self.words.get_mut(at) {
                    *to = first;
                }
                out.steps
                    .push((group.group, word(at.saturating_mul(4)), now));
                first = first.saturating_add(now.saturating_mul(2));
                step = step.saturating_add(1);
                left = left.saturating_sub(now);
            }
        }
        self.bytes.clear();
        self.bytes
            .try_reserve(self.words.len().saturating_mul(4))
            .map_err(|_| RenderError::out_of_memory(self.words.len()))?;
        for word in &self.words {
            self.bytes.extend_from_slice(&word.to_le_bytes());
        }
        let (buffer, work) = self.work_buffer(cx.device(), kit, size)?;
        cx.device().write_buffer(buffer, 0, &self.bytes)?;
        cx.capture(&self.bytes);
        let [pipeline] = cx.require_compute_pipelines([kit.key])?;
        out.pipeline = Some(pipeline);
        out.work = Some(work);
        let vertices = self.jobs.iter().fold(0u64, |sum, job| {
            job.levels().fold(sum, |sum, span| {
                sum.saturating_add(span.end.saturating_sub(span.first).into())
            })
        });
        let counters = cx.counters();
        counters.morphed_vertices = counters.morphed_vertices.saturating_add(vertices);
        Ok(())
    }

    fn work_buffer(
        &mut self,
        device: &mut Device,
        kit: Kit,
        size: u64,
    ) -> Result<(Buffer, BindGroup), RenderError> {
        if let Some((buffer, room, group)) = self.work
            && room >= size
        {
            return Ok((buffer, group));
        }
        let limits = device.limits();
        let most = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        let room = size.next_power_of_two().clamp(4096, most.max(4096));
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("morph targets"),
            size: room,
            usage: BufferUsages::UNIFORM | BufferUsages::STORAGE | BufferUsages::COPY_DST,
        })?;
        let binding = |binding, size| BindGroupEntry {
            binding,
            resource: BindingResource::Buffer(BufferBinding {
                buffer,
                offset: 0,
                size,
            }),
        };
        let group = device.create_bind_group(
            kit.work,
            &BindGroupDescriptor {
                label: Some("morph targets (group 1)"),
                entries: &[binding(0, NonZeroU64::new(16)), binding(1, None)],
            },
        );
        let group = match group {
            Ok(group) => group,
            Err(error) => {
                let _ = device.destroy_buffer(buffer);
                return Err(error.into());
            }
        };
        let old = self.work.replace((buffer, room, group));
        self.old
            .extend(old.map(|(buffer, _, group)| (buffer, group)));
        Ok((buffer, group))
    }

    /// Gives back what was not used for a while.
    fn tidy(&mut self, device: &mut Device) -> Result<(), RenderError> {
        self.old.retain(|&(buffer, group)| {
            let _ = device.destroy_bind_group(group);
            device.destroy_buffer(buffer).is_err()
        });
        for group in &mut self.groups {
            group.idle = group.idle.saturating_add(1);
        }
        for job in &self.jobs {
            if let Some(group) = self.groups.get_mut(job.group) {
                group.idle = 0;
            }
        }
        self.groups.retain(|group| {
            let keep = group.idle <= IDLE;
            if !keep {
                let _ = device.destroy_bind_group(group.group);
            }
            keep
        });
        self.pool.trim(device)?;
        Ok(())
    }

    /// Adds the pass that writes the vertices, before all others of the scene.
    pub(crate) fn build(graph: &mut RenderGraphBuilder) {
        let mut pass = graph.compute_pass("3d morph targets");
        pass.side_effects();
        pass.record(|cx, pass| {
            let morphing = &cx.data::<SceneData>()?.morphing;
            if let (Some(pipeline), Some(work)) = (morphing.pipeline, morphing.work) {
                pass.set_pipeline(pipeline);
                for (group, step, count) in &morphing.steps {
                    pass.set_bind_group(0, *group, &[]);
                    pass.set_bind_group(1, work, &[*step]);
                    pass.dispatch_workgroups(*count, 1, 1);
                }
            }
            Ok(())
        });
    }
}

impl Morphing {
    pub(crate) fn has_work(&self) -> bool {
        !self.steps.is_empty()
    }
}

/// The weights of a job that have a target, up to the last that is not 0.
fn targets_of<'a>(states: &'a IdTable<MeshInstanceId, Morph>, job: &Job) -> &'a [f32] {
    let weights =
        states.get(job.id).map_or(
            &[][..],
            |morph| {
                if job.last { &morph.last } else { &morph.shown }
            },
        );
    let targets = job.mesh.morphs.map_or(0, |morphs| morphs.targets as usize);
    let weights = weights
        .get(..targets.min(weights.len()))
        .unwrap_or_default();
    let used = weights.iter().rposition(|weight| *weight != 0.0);
    let used = used.map_or(0, |last| last.saturating_add(1));
    weights.get(..used).unwrap_or_default()
}

fn lost(error: &RenderError) -> bool {
    use pragma_renderer_core::pragma_rhi::RhiError;
    matches!(error, RenderError::Rhi(RhiError::DeviceLost))
}

/// What `weights` add to the bounds of a mesh whose targets add `reach` at the most.
fn grown(weights: &[f32], reach: &[(Vec3, Vec3)]) -> (Vec3, Vec3) {
    let start = (Vec3::ZERO, Vec3::ZERO);
    let (low, high) = weights
        .iter()
        .zip(reach)
        .fold(start, |(low, high), (&weight, &(a, b))| {
            let (a, b) = (a * weight, b * weight);
            (low + a.min(b), high + a.max(b))
        });
    // What the sums lose.
    let pad = (high - low) * 1.0e-5;
    (low - pad, high + pad)
}

fn group_of(
    groups: &mut Vec<Group>,
    device: &mut Device,
    kit: Kit,
    pages: Pages,
) -> Result<usize, RenderError> {
    if let Some(at) = groups.iter().position(|group| group.pages == pages) {
        return Ok(at);
    }
    groups
        .try_reserve(1)
        .map_err(|_| RenderError::out_of_memory(size_of::<Group>()))?;
    let entry = |binding, buffer| BindGroupEntry {
        binding,
        resource: BindingResource::Buffer(BufferBinding {
            buffer,
            offset: 0,
            size: None,
        }),
    };
    let group = device.create_bind_group(
        kit.buffers,
        &BindGroupDescriptor {
            label: Some("morph targets (group 0)"),
            entries: &[
                entry(0, pages.source),
                entry(1, pages.morphs),
                entry(2, pages.target),
            ],
        },
    )?;
    groups.push(Group {
        pages,
        group,
        idle: 0,
    });
    Ok(groups.len().saturating_sub(1))
}

impl Kit {
    fn new(cx: &mut impl Registry) -> Result<Self, RenderError> {
        let entry = |binding, ty, has_dynamic_offset, size| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty,
                has_dynamic_offset,
                min_binding_size: NonZeroU64::new(size),
            },
        };
        let read = BufferBindingType::Storage { read_only: true };
        let write = BufferBindingType::Storage { read_only: false };
        let buffers = cx
            .device()
            .create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("morph targets (group 0)"),
                entries: &[
                    entry(0, read, false, 4),
                    entry(1, read, false, 4),
                    entry(2, write, false, 4),
                ],
            })?;
        let work = cx
            .device()
            .create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("morph targets (group 1)"),
                entries: &[
                    entry(0, BufferBindingType::Uniform, true, 16),
                    entry(1, read, false, 4),
                ],
            })?;
        let layout = cx
            .device()
            .create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("morph targets"),
                bind_group_layouts: &[buffers, work],
            })?;
        let key = cx.register_compute_pipeline("pragma::morph", &[], layout, Some("morph"))?;
        Ok(Self { buffers, work, key })
    }
}
