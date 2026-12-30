//! Impostors (DECISIONS.md #205): pictures of meshes that are far away, taken by the renderer itself from the nodes of
//! a grid over all directions, and drawn in the place of the mesh as its last level of detail.
//!
//! `impostor_grid.slang` says from where they are taken, `impostor_capture.slang` what is in them, and
//! `impostors.slang` finds the mesh in them again.

use std::collections::HashMap;
use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource,
    BindingType, Buffer, BufferBinding, BufferBindingType, BufferUsages, Device, FilterMode,
    IndexFormat, PipelineLayoutDescriptor, RenderPipeline, Sampler, SamplerDescriptor,
    ShaderStages, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDimension,
};
use pragma_renderer_core::{
    AssetChanges, Assets, ByteWriter, ColorLoad, DepthLoad, GpuMesh, GraphBinding, GraphTexture,
    ImportedTexture, InitContext, LinearRgba, MaterialId, MeshId, OffscreenView, PipelineKey,
    PrepareContext, RasterPass, RenderError, RenderGraphBuilder, RenderSettings,
    SCENE_DEPTH_FORMAT, TextureDesc, ViewDesc,
};

use crate::batch::Batch;
use crate::lod::LodTable;
use crate::material::{Materials, TEXTURE_BINDINGS};
use crate::pipelines::Pipelines;
use crate::registry::{Registry, optional};
use crate::surroundings::Owned;
use crate::visibility::Shared;

/// The pictures in a row and in a column; `GRID` in `impostor_grid.slang`.
const GRID: u32 = 8;
const VIEWS: u32 = GRID * GRID;
/// The part of a picture that the sphere around the mesh has; `FILLED`.
const FILLED: f32 = 0.875;
/// Texels across a picture, and across one in the last level.
const LEAST_TILE: u32 = 32;
const MOST_TILE: u32 = 128;
const LAST_TILE: u32 = 8;
const MOST_LEVELS: usize = 5;

/// What the textures hold, in the order of the targets: the height, the coverage, the roughness and the metal; the
/// color with the occlusion; the normal; the light, only for a material that has some.
pub(crate) const FORMATS: [TextureFormat; 4] = [
    TextureFormat::Rgba8Unorm,
    TextureFormat::Rgba8UnormSrgb,
    TextureFormat::Rgba8Unorm,
    TextureFormat::Rgba8UnormSrgb,
];
const NAMES: [&str; 4] = [
    "impostor heights",
    "impostor colors",
    "impostor normals",
    "impostor light",
];
/// Bytes of a texel in each of them.
const TEXEL: u64 = 4;

/// How many of them there are for a material with light of its own, or without.
pub(crate) const fn textures(light: bool) -> usize {
    if light { 4 } else { 3 }
}
const USAGE: TextureUsages = TextureUsages::RENDER_ATTACHMENT.union(TextureUsages::TEXTURE_BINDING);

/// `Capture` in `impostor_capture.slang`, and its binding.
const CAPTURE_BYTES: usize = 64;
const CAPTURE_BINDING: u32 = 15;
/// `ImpostorData` in `impostors.slang`.
const DATA_BYTES: usize = 48;

/// Frames that a mesh and its material stay as they are before pictures are taken again.
const SETTLED: u64 = 8;
/// Frames until something that could not be made is tried again.
const TRY_AGAIN: u64 = 60;
/// The most meshes whose pictures are taken in one frame.
const JOBS: usize = 4;
/// The passes for each of them: the pictures, then their smaller levels.
const PASSES: [[&str; MOST_LEVELS]; JOBS] = [
    [
        "impostor pictures 1",
        "impostor levels 1.1",
        "impostor levels 1.2",
        "impostor levels 1.3",
        "impostor levels 1.4",
    ],
    [
        "impostor pictures 2",
        "impostor levels 2.1",
        "impostor levels 2.2",
        "impostor levels 2.3",
        "impostor levels 2.4",
    ],
    [
        "impostor pictures 3",
        "impostor levels 3.1",
        "impostor levels 3.2",
        "impostor levels 3.3",
        "impostor levels 3.4",
    ],
    [
        "impostor pictures 4",
        "impostor levels 4.1",
        "impostor levels 4.2",
        "impostor levels 4.3",
        "impostor levels 4.4",
    ],
];

/// How the pictures of meshes [with an impostor](pragma_renderer_core::MeshData::with_impostor) are taken, in the
/// renderer's settings. Without such meshes nothing of it is made. A device needs four color attachments for them, as
/// WebGPU promises; one with fewer draws the meshes and says so in each report.
///
/// A picture is taken when a view would show it for the first time, over several frames if the mesh is large; until
/// then, and where there is no room for it, the coarsest mesh is drawn. Then the one becomes the other as any level
/// of detail does ([`LodSettings::fade`](crate::LodSettings::fade)). Each mesh has pictures with each of its
/// materials. After either was replaced the mesh is drawn until there are new ones, which are taken once both have
/// stayed as they are for some frames.
///
/// ```
/// use pragma_renderer_3d::ImpostorSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // For little memory and a weak device.
/// settings.set(ImpostorSettings {
///     memory: 16 << 20,
///     triangles_per_frame: 50_000,
///     ..ImpostorSettings::default()
/// });
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImpostorSettings {
    /// Without, the coarsest mesh is drawn instead.
    pub enabled: bool,
    /// The most bytes of all pictures together. Those of a mesh take 1.0 MB if they are meant for less than 28 pixels
    /// across, 4.2 MB for less than 56, and 16.8 MB above; a third more if the material has light of its own. Where there is no room, those that no view has wanted for the
    /// longest time go; those in use stay.
    pub memory: u64,
    /// About how many triangles are drawn into pictures in one frame. There are 64 pictures of each mesh, and at least
    /// one is taken in a frame that wants some; 0 takes none.
    pub triangles_per_frame: u32,
}

impl Default for ImpostorSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            memory: 64 << 20,
            triangles_per_frame: 200_000,
        }
    }
}

impl ImpostorSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get().copied().unwrap_or_default()
    }
}

/// Whether the device draws into all textures of the pictures at once. The least that the renderer runs on does not.
pub(crate) fn enough_targets(device: &Device) -> Result<(), RenderError> {
    let (needs, most) = (FORMATS.len(), device.limits().max_color_attachments);
    if (most as usize) < needs {
        let limit = "max_color_attachments";
        return Err(RenderError::limit_exceeded(
            limit,
            needs as u64,
            most.into(),
        ));
    }
    Ok(())
}

/// Texels across one picture of a mesh that is drawn so below `pixels`.
fn tile_for(pixels: f32) -> u32 {
    let fits = |tile: &u32| *tile as f32 * FILLED >= pixels;
    let tiles = [LEAST_TILE, LEAST_TILE * 2];
    tiles.into_iter().find(fits).unwrap_or(MOST_TILE)
}

/// The levels of its texture.
const fn levels_of(tile: u32) -> u32 {
    (tile / LAST_TILE).ilog2().saturating_add(1)
}

/// The bytes of all textures.
fn bytes_of(tile: u32, light: bool) -> u64 {
    let texel = TEXEL.saturating_mul(textures(light) as u64);
    (0..levels_of(tile)).fold(0u64, |all, level| {
        let edge = u64::from(tile.checked_shr(level).unwrap_or(0)).saturating_mul(GRID.into());
        all.saturating_add(edge.saturating_mul(edge).saturating_mul(texel))
    })
}

/// What pictures were made from: the revisions of the mesh, the material and its textures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Origin([u64; 7]);

impl Origin {
    fn of(assets: &Assets, (mesh, material): (MeshId, MaterialId)) -> Option<Self> {
        let mesh = assets.mesh(mesh)?.revision;
        let material = assets.material(material)?;
        let desc = &material.desc;
        let texture = |id| assets.texture_or_fallback(id).revision;
        Some(Self([
            mesh,
            material.revision,
            texture(desc.base_color_texture),
            texture(desc.normal_texture),
            texture(desc.metallic_roughness_texture),
            texture(desc.occlusion_texture),
            texture(desc.emissive_texture),
        ]))
    }
}

/// The pictures of a mesh on the device.
#[derive(Debug)]
struct Pictures {
    tile: u32,
    /// The material had light of its own, and there is a texture for it.
    light: bool,
    /// By level, and then as [`FORMATS`].
    levels: [[Option<TextureView>; 4]; MOST_LEVELS],
    capture: Buffer,
    capture_group: BindGroup,
    data: Buffer,
    /// What they are drawn with.
    group: BindGroup,
    owned: Owned,
}

#[derive(Debug)]
struct Entry {
    of: (MeshId, MaterialId),
    origin: Option<Origin>,
    /// The frame in which that became another one.
    changed: u64,
    /// The last frame in which a view drew the pictures or wanted them.
    used: u64,
    /// Not before this frame.
    retry: u64,
    /// How many of its pictures are there.
    done: u32,
    pictures: Option<Pictures>,
    /// A batch has it.
    held: bool,
}

impl Entry {
    fn ready(&self) -> Option<BindGroup> {
        let pictures = self.pictures.as_ref();
        pictures
            .filter(|_| self.done >= VIEWS)
            .map(|pictures| pictures.group)
    }

    fn bytes(&self) -> u64 {
        self.pictures
            .as_ref()
            .map_or(0, |of| bytes_of(of.tile, of.light))
    }

    /// Gives its memory back.
    fn drop_pictures(&mut self, old: &mut Owned) {
        self.done = 0;
        if let Some(pictures) = self.pictures.take() {
            old.take(pictures.owned);
        }
    }
}

/// The mesh that a frame takes pictures of.
#[derive(Debug, Clone, Copy)]
struct Source {
    pipeline: RenderPipeline,
    view: OffscreenView,
    material: BindGroup,
    vertices: Buffer,
    indices: Buffer,
    format: IndexFormat,
    range: (u32, u32),
    base_vertex: i32,
}

/// What a frame does for one mesh.
#[derive(Debug, Clone, Copy)]
struct Job {
    entry: usize,
    first: u32,
    end: u32,
    tile: u32,
    levels: [[Option<TextureView>; 4]; MOST_LEVELS],
    capture: BindGroup,
    source: Source,
    /// The smaller levels follow.
    shrink: Option<(RenderPipeline, BindGroupLayout)>,
}

/// What all of them share.
#[derive(Debug, Clone, Copy)]
struct Kit {
    capture: BindGroupLayout,
    levels: BindGroupLayout,
    sampler: Sampler,
    /// By whether the vertices are compact, and whether the material has maps and light.
    keys: [[[PipelineKey; 2]; 2]; 2],
    /// By whether there is light.
    shrink: [PipelineKey; 2],
}

/// The impostors of a scene.
#[derive(Debug, Default)]
pub(crate) struct Impostors {
    settings: ImpostorSettings,
    entries: Vec<Entry>,
    places: HashMap<(MeshId, MaterialId), usize>,
    /// By the index of a batch, its entry.
    of_batch: Vec<Option<usize>>,
    kit: Option<Kit>,
    old: Owned,
    seen: Option<AssetChanges>,
    /// The frames that the device had got when the jobs of the last one were made.
    pending: Option<u64>,
    jobs: Vec<Job>,
    /// Kept for its memory.
    order: Vec<usize>,
}

impl Impostors {
    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        let settings = self.settings;
        *self = Self {
            settings,
            ..Self::default()
        };
    }

    /// The device has too little memory: the pictures go, and are taken again.
    pub(crate) fn give_back(&mut self, device: &mut Device) {
        self.drop_pictures();
        self.old.destroy(device);
    }

    fn drop_pictures(&mut self) {
        for entry in &mut self.entries {
            entry.drop_pictures(&mut self.old);
        }
        self.jobs.clear();
        self.pending = None;
    }

    /// At the start: registers the pipelines, where the device can draw what they do.
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        pipelines: &Pipelines,
    ) -> Result<(), RenderError> {
        self.reset();
        if enough_targets(cx.device()).is_ok() {
            self.kit = optional(Kit::new(cx, pipelines))?;
        }
        Ok(())
    }

    /// The pipelines that take pictures.
    pub(crate) fn keys(&self) -> impl Iterator<Item = PipelineKey> + use<> {
        let keys = self.kit.into_iter();
        keys.flat_map(|kit| kit.keys.into_iter().flatten().flatten().chain(kit.shrink))
    }

    /// Before the views look: which batches have pictures to be drawn with. `refilled`: the batches may be other ones.
    pub(crate) fn sync(
        &mut self,
        cx: &mut PrepareContext<'_>,
        batches: &mut [Option<Batch>],
        lods: &mut LodTable,
        refilled: bool,
    ) -> Result<(), RenderError> {
        self.settings = ImpostorSettings::of(cx.settings());
        self.old.destroy(cx.device());
        if let Some(before) = self.pending.take()
            && cx.submitted_frames() != before
        {
            for job in &self.jobs {
                if let Some(entry) = self.entries.get_mut(job.entry) {
                    entry.done = job.end;
                }
            }
        }
        self.jobs.clear();
        if refilled {
            self.find(batches)?;
        }
        if self.entries.is_empty() {
            return Ok(());
        }
        let changes = cx.assets().changes();
        if refilled || self.seen != Some(changes) {
            self.seen = Some(changes);
            let now = cx.input().frame();
            for entry in &mut self.entries {
                let origin = Origin::of(cx.assets(), entry.of);
                if entry.origin != origin {
                    // Only what was something before has to settle.
                    if entry.origin.is_some() {
                        entry.changed = now.saturating_add(SETTLED);
                    }
                    entry.origin = origin;
                    entry.done = 0;
                }
            }
        }
        let enabled = self.settings.enabled;
        if !enabled {
            // They are taken again when somebody wants them.
            self.drop_pictures();
        }
        for (at, entry) in (0u32..).zip(&self.of_batch) {
            let Some(entry) = entry.and_then(|at| self.entries.get(at)) else {
                continue;
            };
            if let Some(Some(batch)) = batches.get_mut(at as usize) {
                batch.impostor = entry.ready().filter(|_| enabled);
                lods.set_pictures(at, batch.impostor.is_some(), enabled);
            }
        }
        Ok(())
    }

    /// Finds the entries of all batches again.
    fn find(&mut self, batches: &[Option<Batch>]) -> Result<(), RenderError> {
        let oom = |_| RenderError::out_of_memory(size_of::<Entry>());
        for entry in &mut self.entries {
            entry.held = false;
        }
        for batch in batches.iter().flatten() {
            let Some(material) = batch.key.impostor else {
                continue;
            };
            let of = (batch.key.mesh, material);
            if let Some(entry) = self
                .places
                .get(&of)
                .and_then(|at| self.entries.get_mut(*at))
            {
                entry.held = true;
                continue;
            }
            self.entries.try_reserve(1).map_err(oom)?;
            self.places.try_reserve(1).map_err(oom)?;
            self.places.insert(of, self.entries.len());
            self.entries.push(Entry {
                of,
                origin: None,
                changed: 0,
                used: 0,
                retry: 0,
                done: 0,
                pictures: None,
                held: true,
            });
        }
        if self.entries.iter().any(|entry| !entry.held) {
            let old = &mut self.old;
            self.entries.retain_mut(|entry| {
                if !entry.held {
                    entry.drop_pictures(old);
                }
                entry.held
            });
            self.places.clear();
            let places = self.entries.iter().enumerate();
            self.places.extend(places.map(|(at, entry)| (entry.of, at)));
        }
        self.of_batch.clear();
        self.of_batch.try_reserve(batches.len()).map_err(oom)?;
        self.of_batch.extend(batches.iter().map(|batch| {
            let key = &batch.as_ref()?.key;
            self.places.get(&(key.mesh, key.impostor?)).copied()
        }));
        Ok(())
    }

    /// After the views have looked: chooses the pictures that this frame takes.
    pub(crate) fn plan(
        &mut self,
        cx: &mut PrepareContext<'_>,
        visible: &Shared,
        (batches, materials): (&[Option<Batch>], &Materials),
        pipelines: &Pipelines,
    ) -> Result<(), RenderError> {
        if self.entries.is_empty() {
            return Ok(());
        }
        let now = cx.input().frame();
        self.order.clear();
        let (entries, of_batch, order) = (&mut self.entries, &self.of_batch, &mut self.order);
        let mut room = order.try_reserve(entries.len()).is_ok();
        visible.pictures(|batch, wanted| {
            let at = of_batch.get(batch as usize).copied().flatten();
            if let Some((at, entry)) = at.and_then(|at| Some((at, entries.get_mut(at)?))) {
                entry.used = now;
                room &= order.len() < order.capacity() || order.contains(&at);
                if wanted && room && !order.contains(&at) {
                    order.push(at);
                }
            }
        });
        let bytes = self.entries.iter().map(Entry::bytes);
        let bytes = bytes.fold(0u64, u64::saturating_add);
        let bytes = self.shrink(bytes);
        let (mut result, mut refusal) = (Ok(()), None);
        if self.settings.enabled && self.settings.triangles_per_frame > 0 {
            // What is begun comes first.
            let entries = &self.entries;
            let begun = |at: &usize| entries.get(*at).is_none_or(|entry| entry.done == 0);
            self.order.sort_unstable_by_key(|at| (begun(at), *at));
            let order = std::mem::take(&mut self.order);
            result = self.choose(
                cx,
                &order,
                (batches, materials),
                pipelines,
                bytes,
                &mut refusal,
            );
            self.order = order;
        }
        if let Some((count, error)) = refusal {
            cx.skipped("impostor", count, error);
        }
        if !self.jobs.is_empty() {
            self.pending = Some(cx.submitted_frames());
            cx.capture(b"impostors");
        }
        self.count(cx);
        result
    }

    fn count(&self, cx: &mut PrepareContext<'_>) {
        let ready = self.entries.iter().filter(|entry| entry.ready().is_some());
        let ready = u32::try_from(ready.count()).unwrap_or(u32::MAX);
        let waiting = self.order.iter().filter_map(|at| self.entries.get(*at));
        let waiting = waiting.filter(|entry| entry.ready().is_none()).count();
        let bytes = self.entries.iter().map(Entry::bytes);
        let bytes = bytes.fold(0u64, u64::saturating_add);
        let counts = &mut cx.counters().impostors;
        counts.ready = ready;
        counts.waiting = u32::try_from(waiting).unwrap_or(u32::MAX);
        counts.bytes = bytes;
        for job in &self.jobs {
            let taken = job.end.saturating_sub(job.first);
            let (first, end) = job.source.range;
            let triangles = u64::from(end.saturating_sub(first) / 3);
            counts.pictures = counts.pictures.saturating_add(taken);
            counts.triangles = counts
                .triangles
                .saturating_add(triangles.saturating_mul(taken.into()));
        }
    }

    fn choose(
        &mut self,
        cx: &mut PrepareContext<'_>,
        order: &[usize],
        (batches, materials): (&[Option<Batch>], &Materials),
        pipelines: &Pipelines,
        mut bytes: u64,
        refusal: &mut Option<(u32, RenderError)>,
    ) -> Result<(), RenderError> {
        let now = cx.input().frame();
        let mut left = self.settings.triangles_per_frame;
        let mut view = None;
        for &at in order {
            if self.jobs.len() >= JOBS || left == 0 {
                break;
            }
            let Some(entry) = self.entries.get(at) else {
                continue;
            };
            if entry.done >= VIEWS || entry.origin.is_none() || now < entry.changed.max(entry.retry)
            {
                continue;
            }
            let batch = self.of_batch.iter().position(|of| *of == Some(at));
            let batch = batch.and_then(|at| batches.get(at)?.as_ref());
            let Some((batch, slot)) = batch.and_then(|b| Some((b, materials.slot(entry.of.1)?)))
            else {
                continue;
            };
            let level = u8::try_from(batch.gpu.lods().len()).unwrap_or(0);
            let range = batch.indices(level);
            let triangles = (range.end.saturating_sub(range.start) / 3).max(1);
            let fits = left.checked_div(triangles).unwrap_or(0);
            if fits == 0 && !self.jobs.is_empty() {
                break;
            }
            let Some(desc) = cx.assets().material(entry.of.1).map(|of| of.desc) else {
                continue;
            };
            let light = desc.emissive.r.max(desc.emissive.g).max(desc.emissive.b);
            let light = if light.is_finite() {
                light.max(0.0)
            } else {
                0.0
            };
            if entry
                .pictures
                .as_ref()
                .is_some_and(|of| of.light != (light > 0.0))
            {
                bytes = bytes.saturating_sub(entry.bytes());
                if let Some(entry) = self.entries.get_mut(at) {
                    entry.drop_pictures(&mut self.old);
                }
            }
            if self.entries.get(at).is_some_and(|of| of.pictures.is_none()) {
                let tile = tile_for(batch.gpu.impostor.unwrap_or(0.0));
                let made = enough_targets(cx.device())
                    .and_then(|()| self.make_room(&mut bytes, bytes_of(tile, light > 0.0)))
                    .and_then(|()| self.make(cx, pipelines, (tile, light > 0.0)));
                match made {
                    Ok(pictures) => {
                        bytes = bytes.saturating_add(bytes_of(pictures.tile, pictures.light));
                        if let Some(entry) = self.entries.get_mut(at) {
                            entry.pictures = Some(pictures);
                        }
                    }
                    Err(error) if error.is_device_lost() => return Err(error),
                    Err(error) => {
                        // Without room it is asked again at once: that costs nothing.
                        let full = matches!(error, RenderError::LimitExceeded { .. });
                        if let Some(entry) = self.entries.get_mut(at).filter(|_| !full) {
                            entry.retry = now.saturating_add(TRY_AGAIN);
                        }
                        let count = refusal.take().map_or(0u32, |(count, _)| count);
                        *refusal = Some((count.saturating_add(1), error));
                        continue;
                    }
                }
            }
            let Some(entry) = self.entries.get(at) else {
                continue;
            };
            let Some(pictures) = &entry.pictures else {
                continue;
            };
            let first = entry.done;
            let end = first.saturating_add(fits.max(1)).min(VIEWS);
            let Some(kit) = &mut self.kit else {
                return Ok(());
            };
            let maps = batch.maps.is_some();
            let ready = kit.pipelines(cx, (batch.gpu.compact, maps, pictures.light))?;
            let Some((pipeline, shrink)) = ready else {
                // The report says why.
                if let Some(entry) = self.entries.get_mut(at) {
                    entry.retry = now.saturating_add(TRY_AGAIN);
                }
                continue;
            };
            let view = match view {
                Some(view) => view,
                None => {
                    let Some(target) = cx.views().first().map(ViewDesc::target) else {
                        return Ok(());
                    };
                    let desc = ViewDesc::new(
                        target,
                        Default::default(),
                        Default::default(),
                        Default::default(),
                    );
                    let edge = MOST_TILE.saturating_mul(GRID);
                    *view.insert(cx.write_view(&desc.with_pixels(edge, edge), &[])?)
                }
            };
            let capture = capture_bytes(&batch.gpu, slot, light);
            cx.device().write_buffer(pictures.capture, 0, &capture)?;
            let data = data_bytes(pictures.tile, light, desc.unlit);
            cx.device().write_buffer(pictures.data, 0, &data)?;
            let job = Job {
                entry: at,
                first,
                end,
                tile: pictures.tile,
                levels: pictures.levels,
                capture: pictures.capture_group,
                source: Source {
                    pipeline,
                    view,
                    material: batch.maps.unwrap_or(batch.group),
                    vertices: batch.gpu.vertices,
                    indices: batch.gpu.indices,
                    format: batch.gpu.index_format,
                    range: (range.start, range.end),
                    base_vertex: batch.gpu.base_vertex,
                },
                shrink: (end == VIEWS).then_some((shrink, kit.levels)),
            };
            self.jobs
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(size_of::<Job>()))?;
            self.jobs.push(job);
            let work = triangles.saturating_mul(end.saturating_sub(first));
            left = left.saturating_sub(work);
        }
        Ok(())
    }

    /// After the settings have less memory than before, lets go of what is too much. Returns the bytes that are left.
    fn shrink(&mut self, mut bytes: u64) -> u64 {
        while bytes > self.settings.memory {
            let kept = self.entries.iter_mut().filter(|of| of.pictures.is_some());
            let Some(entry) = kept.min_by_key(|entry| entry.used) else {
                break;
            };
            bytes = bytes.saturating_sub(entry.bytes());
            entry.drop_pictures(&mut self.old);
        }
        bytes
    }

    /// Lets go of what nothing has wanted for the longest time, until there is room for pictures of this size.
    fn make_room(&mut self, bytes: &mut u64, needs: u64) -> Result<(), RenderError> {
        let most = self.settings.memory;
        let newest = self.entries.iter().map(|entry| entry.used).max();
        while bytes.saturating_add(needs) > most {
            let idle = self.entries.iter_mut();
            let idle = idle.filter(|of| of.pictures.is_some() && Some(of.used) != newest);
            // Of those that are as old, the first.
            let Some(entry) = idle
                .min_by_key(|entry| entry.used)
                .filter(|_| needs <= most)
            else {
                return Err(RenderError::limit_exceeded(
                    "impostor memory",
                    bytes.saturating_add(needs),
                    most,
                ));
            };
            *bytes = bytes.saturating_sub(entry.bytes());
            entry.drop_pictures(&mut self.old);
        }
        Ok(())
    }

    fn make(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        (tile, light): (u32, bool),
    ) -> Result<Pictures, RenderError> {
        let kit = match self.kit {
            Some(kit) => kit,
            None => *self.kit.insert(Kit::new(cx, pipelines)?),
        };
        let mut owned = Owned::default();
        let made = make_textures(cx, &kit, pipelines, (tile, light), &mut owned);
        match made {
            Ok((levels, capture, capture_group, data, group)) => Ok(Pictures {
                tile,
                light,
                levels,
                capture,
                capture_group,
                data,
                group,
                owned,
            }),
            Err(error) => {
                self.old.take(owned);
                Err(error)
            }
        }
    }

    /// Adds the passes of this frame.
    pub(crate) fn build(&self, graph: &mut RenderGraphBuilder) {
        for (job, names) in self.jobs.iter().zip(PASSES) {
            job.build(graph, names);
        }
    }
}

type Made = (
    [[Option<TextureView>; 4]; MOST_LEVELS],
    Buffer,
    BindGroup,
    Buffer,
    BindGroup,
);

fn make_textures(
    cx: &mut PrepareContext<'_>,
    kit: &Kit,
    pipelines: &Pipelines,
    (tile, light): (u32, bool),
    owned: &mut Owned,
) -> Result<Made, RenderError> {
    let device = cx.device();
    let edge = tile.saturating_mul(GRID);
    let count = levels_of(tile);
    let mut levels = [[None; 4]; MOST_LEVELS];
    let mut whole = [None; 4];
    let some = FORMATS.into_iter().zip(NAMES).take(textures(light));
    for (at, (format, name)) in some.enumerate() {
        let texture = owned.texture(device, name, ((edge, edge), 1, count), format, USAGE)?;
        let flat = TextureViewDimension::D2;
        for (level, views) in (0..count).zip(&mut levels) {
            if let Some(view) = views.get_mut(at) {
                *view = Some(owned.view(device, texture, flat, Some(level))?);
            }
        }
        if let Some(whole) = whole.get_mut(at) {
            *whole = Some(owned.view(device, texture, flat, None)?);
        }
    }
    let [Some(height), Some(base), Some(normal), light] = whole else {
        return Err(RenderError::invalid("impostor", "a texture without a view"));
    };
    let usage = BufferUsages::COPY_DST;
    let size = CAPTURE_BYTES as u64;
    let capture = owned.buffer(device, "impostor", size, BufferUsages::UNIFORM | usage)?;
    let size = DATA_BYTES as u64;
    let data = owned.buffer(device, "impostor", size, BufferUsages::STORAGE | usage)?;
    let all_of = |buffer| {
        BindingResource::Buffer(BufferBinding {
            buffer,
            offset: 0,
            size: None,
        })
    };
    let entries = [(CAPTURE_BINDING, all_of(capture))];
    let capture_group = owned.group(device, kit.capture, &entries)?;
    // The places that a material has and an impostor does not have a picture again.
    let light = light.unwrap_or(height);
    let views = [height, base, normal, light, height, height, height];
    let mut entries = [(0, all_of(data)); 2 + TEXTURE_BINDINGS.len()];
    let textures = TEXTURE_BINDINGS
        .into_iter()
        .zip(views.map(BindingResource::TextureView));
    let others = [(2, BindingResource::Sampler(kit.sampler))]
        .into_iter()
        .chain(textures);
    for (entry, other) in entries.iter_mut().skip(1).zip(others) {
        *entry = other;
    }
    let group = owned.group(device, pipelines.materials.maps, &entries)?;
    Ok((levels, capture, capture_group, data, group))
}

/// `Capture` in `impostor_capture.slang`.
fn capture_bytes(mesh: &GpuMesh, material: u32, light: f32) -> [u8; CAPTURE_BYTES] {
    let (lo, hi) = mesh.bounds;
    let middle = (lo + hi) * 0.5;
    let radius = ((hi - lo) * 0.5).length().max(1e-12);
    let (first, size) = if mesh.compact {
        (lo.to_array(), (hi - lo).to_array())
    } else {
        ([0.0; 3], [1.0; 3])
    };
    let mut bytes = [0; CAPTURE_BYTES];
    let mut w = ByteWriter::new(&mut bytes);
    w.f32s(&middle.to_array());
    w.f32s(&[radius.recip()]);
    w.f32s(&first);
    w.f32s(&[0.0]);
    w.f32s(&size);
    w.f32s(&[0.0]);
    w.f32s(&[if light > 0.0 { light.recip() } else { 0.0 }]);
    w.u32(material);
    bytes
}

/// `ImpostorData` in `impostors.slang`.
fn data_bytes(tile: u32, light: f32, unlit: bool) -> [u8; DATA_BYTES] {
    let mut bytes = [0; DATA_BYTES];
    let last = levels_of(tile).saturating_sub(1);
    let across = tile as f32 * FILLED;
    let unlit = if unlit { 1.0 } else { 0.0 };
    ByteWriter::new(&mut bytes).f32s(&[light, unlit, across, last as f32]);
    bytes
}

impl Kit {
    fn new(cx: &mut impl Registry, pipelines: &Pipelines) -> Result<Self, RenderError> {
        let device = cx.device();
        let uniform = BindGroupLayoutEntry {
            binding: CAPTURE_BINDING,
            visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(CAPTURE_BYTES as u64),
            },
        };
        let capture = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("impostor capture (group 1)"),
            entries: &[uniform],
        })?;
        let mut layout = |material| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("impostor capture"),
                bind_group_layouts: &[pipelines.scene.view, capture, material],
            })
        };
        let layouts = [
            layout(pipelines.materials.plain)?,
            layout(pipelines.materials.maps)?,
        ];
        let texture = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: false },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
        };
        let levels = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("impostor levels"),
            entries: &[texture(0), texture(1), texture(2), texture(3)],
        })?;
        let levels_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("impostor levels"),
            bind_group_layouts: &[levels],
        })?;
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("impostor"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        })?;
        let mut capture_key = |compact, maps, light| {
            let layout = if maps { layouts[1] } else { layouts[0] };
            let of = (compact, maps, light);
            pipelines.impostor_capture(of, layout, &mut |r, d, desc| {
                cx.register_pipeline(r, d, desc)
            })
        };
        let mut by_light = |compact, maps| {
            Ok::<_, RenderError>([
                capture_key(compact, maps, false)?,
                capture_key(compact, maps, true)?,
            ])
        };
        let mut by_maps =
            |compact| Ok::<_, RenderError>([by_light(compact, false)?, by_light(compact, true)?]);
        let keys = [by_maps(false)?, by_maps(true)?];
        let mut shrink = |light| {
            pipelines.impostor_levels(light, levels_layout, &mut |r, d, desc| {
                cx.register_pipeline(r, d, desc)
            })
        };
        let shrink = [shrink(false)?, shrink(true)?];
        Ok(Self {
            capture,
            levels,
            sampler,
            keys,
            shrink,
        })
    }

    /// The pipeline that takes the pictures, and the one for their smaller levels. Compiled here and now when they are
    /// needed for the first time and nobody prewarmed them.
    fn pipelines(
        &self,
        cx: &mut PrepareContext<'_>,
        (compact, maps, light): (bool, bool, bool),
    ) -> Result<Option<(RenderPipeline, RenderPipeline)>, RenderError> {
        let key = self
            .keys
            .get(usize::from(compact))
            .and_then(|keys| keys.get(usize::from(maps)))
            .and_then(|keys| keys.get(usize::from(light)));
        let (Some(key), Some(shrink)) = (key, self.shrink.get(usize::from(light))) else {
            return Ok(None);
        };
        cx.compile_now([*key, *shrink])?;
        Ok(cx.pipeline(*key, None).zip(cx.pipeline(*shrink, None)))
    }
}

impl Job {
    fn build(
        &self,
        graph: &mut RenderGraphBuilder,
        [name, names @ ..]: [&'static str; MOST_LEVELS],
    ) {
        let job = *self;
        let edge = job.tile.saturating_mul(GRID);
        let [first, smaller @ ..] = job.levels;
        let Some(targets) = import(graph, first, edge) else {
            return;
        };
        let depth = TextureDesc::new(edge, edge, SCENE_DEPTH_FORMAT);
        let depth = graph.create_texture("impostor depth", depth);
        let mut pass = graph.raster_pass(name);
        let load = if job.first == 0 {
            ColorLoad::Clear(LinearRgba::TRANSPARENT)
        } else {
            ColorLoad::Load
        };
        let mut larger = write(&mut pass, targets, load);
        pass.write_depth(depth, DepthLoad::Clear(0.0));
        pass.record(move |cx, rp| {
            let of = &job.source;
            rp.set_pipeline(of.pipeline);
            let (view, offset) = cx.view_bind_group_at(of.view);
            rp.set_bind_group(0, view, &[offset]);
            rp.set_bind_group(1, job.capture, &[]);
            rp.set_bind_group(2, of.material, &[]);
            rp.set_vertex_buffer(0, of.vertices, 0, None);
            rp.set_index_buffer(of.indices, of.format, 0, None);
            let (first, end) = of.range;
            rp.draw_indexed(first..end, of.base_vertex, job.first..job.end);
            Ok(())
        });
        let Some((pipeline, layout)) = job.shrink else {
            return;
        };
        let levels = (1u32..levels_of(job.tile)).zip(smaller);
        for ((level, views), name) in levels.zip(names) {
            let edge = edge.checked_shr(level).unwrap_or(1);
            let Some(targets) = import(graph, views, edge) else {
                return;
            };
            let mut pass = graph.raster_pass(name);
            // Without light something has to be in its place in the layout.
            let [Some(a), b, c, d] = larger else {
                return;
            };
            let [b, c, d] = [b, c, d].map(|of| GraphBinding::Texture(of.unwrap_or(a)));
            let group = [(0, GraphBinding::Texture(a)), (1, b), (2, c), (3, d)];
            let group = pass.bind_group(layout, &group);
            let load = ColorLoad::Clear(LinearRgba::TRANSPARENT);
            larger = write(&mut pass, targets, load);
            pass.record(move |cx, rp| {
                rp.set_pipeline(pipeline);
                rp.set_bind_group(0, cx.bind_group(group)?, &[]);
                rp.draw(0..3, 0..1);
                Ok(())
            });
        }
    }
}

/// A level of the textures for the graph, `None` before there is one.
fn import(
    graph: &mut RenderGraphBuilder,
    views: [Option<TextureView>; 4],
    edge: u32,
) -> Option<[Option<GraphTexture>; 4]> {
    let mut out = [None; 4];
    let all = out
        .iter_mut()
        .zip(views)
        .zip(FORMATS.into_iter().zip(NAMES));
    for ((out, view), (format, name)) in all {
        *out = view.map(|view| {
            graph.import_texture(
                name,
                ImportedTexture {
                    view,
                    desc: TextureDesc::new(edge, edge, format),
                    usage: USAGE,
                },
            )
        });
    }
    out.first()?.is_some().then_some(out)
}

fn write(
    pass: &mut RasterPass<'_>,
    targets: [Option<GraphTexture>; 4],
    load: ColorLoad,
) -> [Option<GraphTexture>; 4] {
    targets.map(|target| target.map(|target| pass.write_color(target, load)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_as_large_as_they_are_drawn() {
        assert_eq!(
            [1.0, 28.0, 28.1, 56.0, 57.0, 500.0].map(tile_for),
            [32, 32, 64, 64, 128, 128]
        );
        assert_eq!([32, 64, 128].map(levels_of), [3, 4, 5]);
        assert_eq!(levels_of(MOST_TILE) as usize, MOST_LEVELS);
        // As the settings say.
        let megabytes = [32, 64, 128].map(|tile| bytes_of(tile, false) as f64 / 1e6);
        assert!(
            megabytes
                .iter()
                .zip([1.0, 4.2, 16.8])
                .all(|(is, says)| (is - says).abs() < 0.05),
            "{megabytes:?}"
        );
    }
}
