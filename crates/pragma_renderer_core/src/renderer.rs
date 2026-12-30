//! The renderer: the device, surfaces, features and the frame loop (architecture §3).

use std::panic::{AssertUnwindSafe, catch_unwind};

use pragma_rhi::pragma_core::jobs::ThreadPool;
use pragma_rhi::pragma_core::tasks::Executor;
use pragma_rhi::{
    Adapter, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, BlendComponent,
    BlendFactor, BlendOperation, BlendState, Buffer, BufferBinding, BufferDescriptor, BufferUsages,
    Color, ColorTargetState, CommandBuffer, CommandEncoder, ComputePassDescriptor, Device,
    Extent3d, FilterMode, FragmentState, FrameInfo, Limits, LoadOp, MultisampleState, Operations,
    Origin3d, PipelineLayout, PipelineLayoutDescriptor, PresentMode, PrimitiveState,
    RenderPassColorAttachment, RenderPassDepthStencilAttachment, RenderPassDescriptor,
    RenderPipeline, RenderPipelineDescriptor, RhiError, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderModule, ShaderStages, StoreOp, Surface, SurfaceConfiguration,
    SurfaceError, TexelCopyTextureInfo, Texture, TextureDescriptor, TextureFormat,
    TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension,
    VertexState,
};

use crate::assets::RENDER_TEXTURE_USAGE;
use crate::assets::{ApplyStats, AssetCommand};
use crate::capture::Fnv;
use crate::commands::Queues;
use crate::feature::TargetInfo;
use crate::finish::{Targets, create_targets, is_upscaled};
use crate::frame::{Scope, Sink};
use crate::gpu::RingSlot;
use crate::graph::{
    ColorLoad, DepthLoad, GraphBinding, GraphTexture, ImportedTexture, Origin, Part, PassContext,
    PassKind, Recorder, RenderGraph, Res, RingBindings, TextureDesc, Uniform, pass_label,
};
use crate::pick::{InFlightPicks, InFlightTexel, Joined, ObjectTable, PickRead, QueuedPick};
use crate::spatial::{CELL_BYTES, Spatial, SpatialCommand, ViewCells};
use crate::view::view_uniform;
use crate::{
    Assets, BindLayouts, BuildStage, Criticality, ExtractContext, FrameInput, FrameOutcome,
    FrameReport, FrameTable, IdSpace, IdTable, InitContext, Output, OverlayTarget, PickRequest,
    PickResult, PrepareContext, RENDER_TEXTURE_FORMAT, RenderError, RenderFeature,
    RenderGraphBuilder, RenderTarget, RenderWarning, Ring, RingUse, SceneBloom, SceneColor,
    SceneCommands, SceneObjectIds, ShaderLibrary, SkipReason, SurfaceId, SurfaceOutcome,
    SurroundingLight, TextureId, Tonemapping, ViewDesc, ViewExposure, ViewIndex,
};

/// The format of the HDR scene color ([`SceneColor`]).
pub const SCENE_COLOR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The format of the scene depth ([`SceneDepth`](crate::SceneDepth)): reversed-Z, cleared to 0 (DECISIONS.md #29).
pub const SCENE_DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;
/// The format of the normals of the scene ([`SceneNormals`](crate::SceneNormals)): 12 bits for each of two
/// octahedral coordinates, as `pragma.normals` packs them (DECISIONS.md #174).
pub const SCENE_NORMALS_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

/// The format of the [`SceneMotion`](crate::SceneMotion) slot.
pub const SCENE_MOTION_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The format of an offscreen surface ([`Renderer::add_offscreen_surface`]): 8-bit sRGB RGBA, as a
/// window's swapchain usually is.
pub const OFFSCREEN_FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

/// Frames a transient resource or a cached bind group survives unused before it is destroyed.
const EVICT_AFTER_FRAMES: u64 = 8;
/// The same for a texture of no more than [`SMALL_TEXTURE`] texels: a reflection probe that is caught again and
/// again draws its small pictures in some frames of each round only, and shall not allocate them each time. No more
/// than [`SMALL_KEPT`] wait so at a time.
const EVICT_SMALL_AFTER_FRAMES: u64 = 240;
const SMALL_TEXTURE: u64 = 256 * 256;
const SMALL_KEPT: usize = 8;

/// Optional device requirements in addition to the baseline descriptor.
/// Clustered items share a storage binding. Decals and impostors each use
/// one texture array. Probe cube zero is reserved for the global environment.
///
/// ```
/// use pragma_renderer_core::{BindingBudget, Renderer, RendererDescriptor, pragma_rhi::*};
/// let adapter=Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let budget=BindingBudget{local_probes:64,..BindingBudget::default()};
/// let renderer=Renderer::new_with_budget(&adapter,&RendererDescriptor::default(),vec![],budget)?;
/// assert!(renderer.binding_budget().local_probes<=64);
/// # Ok::<(),pragma_renderer_core::RenderError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindingBudget {
    /// Local probe cubes, excluding the environment.
    pub local_probes: u32,
    /// Additional sampled textures beyond the base material budget of 16.
    pub material_extensions: u32,
    /// Compression families to enable where available.
    pub compression: pragma_rhi::DeviceFeatures,
}

impl Default for BindingBudget {
    fn default() -> Self {
        Self {
            local_probes: 0,
            material_extensions: 0,
            compression: pragma_rhi::DeviceFeatures::TEXTURE_COMPRESSION_BC
                | pragma_rhi::DeviceFeatures::TEXTURE_COMPRESSION_ASTC,
        }
    }
}

impl BindingBudget {
    /// What of the budget is there.
    pub(crate) fn negotiate(self, caps: &Limits, features: pragma_rhi::DeviceFeatures) -> Self {
        let layers = self
            .local_probes
            .saturating_add(1)
            .saturating_mul(6)
            .min(caps.max_texture_array_layers);
        let sampled = self
            .material_extensions
            .saturating_add(16)
            .min(caps.max_sampled_textures_per_shader_stage);
        Self {
            local_probes: (layers / 6).saturating_sub(1),
            material_extensions: sampled.saturating_sub(16),
            compression: self.compression & features,
        }
    }

    /// Raises `limits` to what a negotiated budget needs.
    pub(crate) fn raise(self, limits: &mut Limits) {
        if self.local_probes > 0 {
            let layers = self.local_probes.saturating_add(1).saturating_mul(6);
            limits.max_texture_array_layers = limits.max_texture_array_layers.max(layers);
        }
        if self.material_extensions > 0 {
            limits.max_sampled_textures_per_shader_stage = limits
                .max_sampled_textures_per_shader_stage
                .max(self.material_extensions.saturating_add(16));
        }
    }
}

/// How the renderer creates its device. A descriptor: build it with
/// `..RendererDescriptor::default()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererDescriptor<'a> {
    /// A debug label for the device.
    pub label: Option<&'a str>,
    /// Frames the CPU may work ahead of the GPU, 1 to
    /// [`MAX_FRAMES_IN_FLIGHT`](pragma_rhi::MAX_FRAMES_IN_FLIGHT); fixed for the device's life
    /// (DECISIONS.md #34).
    pub frames_in_flight: u32,
    /// The limits to request, all of them mandatory. `None` asks for WebGPU's defaults where the
    /// adapter has them and for what it has where it has less, which the first frame reports
    /// ([`RenderWarning::LimitsReduced`], DECISIONS.md #69).
    pub required_limits: Option<Limits>,
    /// The initial size of each frame slot's ring in bytes; it grows when a frame needs more.
    pub ring_size: u64,
}

impl Default for RendererDescriptor<'_> {
    fn default() -> Self {
        Self {
            label: None,
            frames_in_flight: 2,
            required_limits: None,
            ring_size: 1 << 20,
        }
    }
}

/// How a surface is configured. A descriptor: build it with `..SurfaceDesc::default()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SurfaceDesc {
    /// Width in pixels (the window's inner size); 0 for a minimized window.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// How frames reach the display.
    pub present_mode: PresentMode,
}

impl Default for SurfaceDesc {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            present_mode: PresentMode::Fifo,
        }
    }
}

/// An offscreen surface's texture, created when it is configured.
#[derive(Debug, Clone, Copy)]
struct Offscreen {
    texture: Texture,
    view: TextureView,
}

/// What a surface presents to.
// A handful per renderer: boxing the window's surface would buy nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
enum Presenter {
    /// A window's swapchain.
    Window(Surface),
    /// A renderer-owned texture (headless rendering, screenshots, golden images).
    Offscreen(Option<Offscreen>),
}

#[derive(Debug)]
struct SurfaceEntry {
    presenter: Presenter,
    config: SurfaceConfiguration,
    /// The surface must be configured before the next acquire (resized, lost, minimized).
    dirty: bool,
    /// The window no longer exists: only a new surface helps.
    gone: bool,
}

struct FeatureSlot {
    feature: Box<dyn RenderFeature>,
    name: &'static str,
    criticality: Criticality,
    quarantine: Option<RenderError>,
    /// Whether it was said that it fails in `extract` while it is quarantined.
    deaf: bool,
    /// Whether what `init` made is there: then it is not called again on this device, where it would leave all of that
    /// behind (DECISIONS.md #253).
    ready: bool,
    /// [`Uploads::sends`](crate::uploads::Uploads::sends) when it last uploaded something: as long as that is the
    /// number, it may still be lost.
    uploads: Option<u64>,
    /// What it uploaded is lost: it starts again.
    again: bool,
}

#[derive(Debug)]
struct PooledTexture {
    desc: TextureDesc,
    usage: TextureUsages,
    texture: Texture,
    view: TextureView,
    last_used: u64,
    busy_through: Option<usize>,
}

#[derive(Debug)]
struct PooledBuffer {
    size: u64,
    usage: BufferUsages,
    buffer: Buffer,
    last_used: u64,
    busy_through: Option<usize>,
}

#[derive(Debug)]
struct CachedGroup {
    layout: BindGroupLayout,
    entries: Vec<BindGroupEntry>,
    group: BindGroup,
    last_used: u64,
}

/// The blend state for [display-referred](crate::LinearRgba) color over [`SceneColor`]: lines, outlines, a
/// grid. The shader writes the color as `display_referred` of `pragma.view` gives it and the opacity as
/// alpha. The more of a texel it covers, the less the view's tone curve changes it (DECISIONS.md #113).
pub const DISPLAY_BLEND: BlendState = BlendState {
    color: BlendState::ALPHA_BLENDING.color,
    alpha: BlendComponent {
        src_factor: BlendFactor::Zero,
        dst_factor: BlendFactor::OneMinusSrcAlpha,
        operation: BlendOperation::Add,
    },
};

/// The renderer's output pass: HDR scene color to the surface, with the view's exposure and tone curve.
#[derive(Debug)]
struct OutputPipelines {
    plain: OutputShader,
    /// With what a feature found for the view: from the first view on that has it.
    developed: Option<(OutputShader, Sampler)>,
    pipelines: Vec<((TextureFormat, Tonemapping, bool), RenderPipeline)>,
}

/// One variant of the shader of the output pass.
#[derive(Debug, Clone, Copy)]
struct OutputShader {
    module: ShaderModule,
    layout: BindGroupLayout,
    pipeline_layout: PipelineLayout,
}

impl OutputShader {
    fn new(
        device: &mut Device,
        shaders: &ShaderLibrary,
        layouts: &BindLayouts,
        modules: &mut crate::modules::ShaderModules,
        developed: bool,
    ) -> Result<Self, RenderError> {
        let defs = [("DEVELOPED".to_owned(), crate::ShaderDef::Bool(true))];
        let defs = if developed { defs.as_slice() } else { &[] };
        // Kept: a surface of another format or a view with another curve needs one more pipeline.
        let module = modules.acquire(device, shaders, "pragma::output", defs, Some("output"))?;
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
        };
        let texture = |filterable| BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let entries = [
            entry(0, texture(false)),
            BindGroupLayoutEntry {
                visibility: ShaderStages::VERTEX,
                ..entry(1, texture(false))
            },
            entry(2, texture(true)),
            entry(3, texture(true)),
            entry(4, BindingType::Sampler(SamplerBindingType::Filtering)),
        ];
        let count = if developed { entries.len() } else { 1 };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("pragma output (group 1)"),
            entries: entries.get(..count).unwrap_or_default(),
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("pragma output"),
            bind_group_layouts: &[layouts.view, layout],
        })?;
        Ok(Self {
            module,
            layout,
            pipeline_layout,
        })
    }
}

impl OutputPipelines {
    fn new(
        device: &mut Device,
        shaders: &ShaderLibrary,
        layouts: &BindLayouts,
        modules: &mut crate::modules::ShaderModules,
    ) -> Result<Self, RenderError> {
        Ok(Self {
            plain: OutputShader::new(device, shaders, layouts, modules, false)?,
            developed: None,
            pipelines: Vec::new(),
        })
    }

    /// The shader that takes what a feature found, made when it is first asked for: it is the larger one, and
    /// most programs never show a view with it.
    fn developed(
        &mut self,
        device: &mut Device,
        shaders: &ShaderLibrary,
        layouts: &BindLayouts,
        modules: &mut crate::modules::ShaderModules,
    ) -> Result<(OutputShader, Sampler), RenderError> {
        if let Some(made) = self.developed {
            return Ok(made);
        }
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("pragma output"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        })?;
        match OutputShader::new(device, shaders, layouts, modules, true) {
            Ok(shader) => Ok(*self.developed.insert((shader, sampler))),
            Err(error) => {
                let _ = device.destroy_sampler(sampler);
                Err(error)
            }
        }
    }

    fn pipeline(
        &mut self,
        device: &mut Device,
        format: TextureFormat,
        curve: Tonemapping,
        developed: Option<OutputShader>,
    ) -> Result<RenderPipeline, RenderError> {
        let key = (format, curve, developed.is_some());
        let shader = developed.unwrap_or(self.plain);
        let (module, layout) = (shader.module, shader.pipeline_layout);
        if let Some((_, pipeline)) = self.pipelines.iter().find(|(made, _)| *made == key) {
            return Ok(*pipeline);
        }
        // An sRGB target encodes what it gets, the others are encoded in the shader, as the UI is.
        let entry = match (curve, format.is_srgb()) {
            (Tonemapping::None, true) => "fs",
            (Tonemapping::None, false) => "fs_encode",
            (Tonemapping::Reinhard, true) => "fs_reinhard",
            (Tonemapping::Reinhard, false) => "fs_reinhard_encode",
            (Tonemapping::Aces, true) => "fs_aces",
            (Tonemapping::Aces, false) => "fs_aces_encode",
            (Tonemapping::AgX, true) => "fs_agx",
            (Tonemapping::AgX, false) => "fs_agx_encode",
        };
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("pragma output"),
            layout,
            vertex: VertexState {
                module,
                entry_point: Some("vs"),
                buffers: &[],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module,
                entry_point: Some(entry),
                targets: &[Some(ColorTargetState::from(format))],
            }),
        })?;
        self.pipelines
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        self.pipelines.push((key, pipeline));
        Ok(pipeline)
    }
}

/// Per-view data of the output pass, in the frame table.
#[derive(Debug, Default)]
struct OutputFrame {
    /// The pipeline of each view that has an output pass, in the order of the passes.
    pipelines: Vec<RenderPipeline>,
}

/// A feature's failure while building or recording a frame.
struct FeatureFailure {
    feature: usize,
    pass: Option<String>,
    error: RenderError,
}

/// The renderer: owns the `pragma_rhi` device, the surfaces, the assets and the render
/// features, and turns a [`FrameInput`] into a presented frame and a [`FrameReport`]
/// (architecture §3).
///
/// It is driven by one thread at a time (`&mut self`, like the device) and is `Send`, so an
/// engine may run [`render`](Self::render) as a task of its pool. It owns no threads: the
/// pool is passed to `render` (DECISIONS.md #2). Scene and asset changes arrive only as
/// [`SceneCommands`] (DECISIONS.md #11, #30).
///
/// ```
/// use pragma_renderer_core::{FrameInput, Renderer, RendererDescriptor, SurfaceDesc};
/// use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
///
/// let instance = Instance::new(&InstanceDescriptor::null());
/// let adapter = instance.adapters().remove(0);
/// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
/// let window = renderer.add_surface(
///     instance.create_null_surface(64, 32)?,
///     &SurfaceDesc { width: 64, height: 32, ..SurfaceDesc::default() },
/// )?;
/// let pool = ThreadPool::new(PoolConfig::default().with_workers(2))?;
/// let report = renderer.render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))?;
/// assert!(report.presented());
/// // Without features the surface is cleared to black.
/// let texels = renderer.surface(window).and_then(|s| s.null_presented()).unwrap();
/// assert_eq!(&texels[..4], &[0, 0, 0, 255]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Renderer {
    recording: Option<crate::FrameRecorder>,
    /// One that ended by itself.
    recorded: Option<crate::FrameRecorder>,
    replay: Option<crate::RecordedFrame>,
    pipelines: crate::PipelineCache,
    budget: BindingBudget,
    requested: BindingBudget,
    base_limits: Option<Limits>,
    /// What was said of the views of a feature.
    told_views: Vec<(&'static str, &'static str)>,
    /// The settings are new: whether anything reads them is not known yet.
    unread: bool,
    /// The least size of a slot of the ring.
    ring_size: u64,
    budget_warning: bool,
    /// A view of the last frame wants an exposure that nothing measured.
    unmeasured: bool,
    /// The device had too little memory for something of the last frame.
    short: bool,
    /// Before the next frame all goes that can be made again.
    make_room: bool,
    /// How many frames in a row were skipped as their uploads were lost.
    lost_frames: u32,
    /// That was done for these settings and surfaces: a refusal is one now.
    tried: bool,
    /// And once more when the program gave the same settings again.
    insisted: bool,
    /// Limits below WebGPU's, until the first frame reports them.
    reduced_limits: Vec<crate::ReducedLimit>,
    /// Counts devices, from 0.
    epoch: u64,
    features: Vec<FeatureSlot>,
    ids: IdSpace,
    pending: Queues,
    pending_dropped: usize,
    shaders: ShaderLibrary,
    ring: Ring,
    table: FrameTable,
    views: Vec<ViewDesc>,
    /// Those of the frame before.
    last_views: Vec<ViewDesc>,
    /// The uniform of each view, and that of its scene: the same unless that has another resolution.
    view_offsets: Vec<[u32; 3]>,
    targets: Vec<TargetInfo>,
    surfaces: IdTable<SurfaceId, SurfaceEntry>,
    settings: crate::RenderSettings,
    /// Those that wait for their pipelines, and whether a frame found all of them.
    coming: Option<(crate::RenderSettings, bool)>,
    /// The newest that were given while others waited: they begin when those are there.
    next: Option<crate::RenderSettings>,
    executor: Option<Executor>,
    sink: Sink,
    history: Vec<([TextureView; 2], TextureView)>,
    /// The frames that went to the device.
    submitted: u64,
    scratch_graph: RenderGraphBuilder,
    acquired: Vec<(SurfaceId, TextureView)>,
    frame_targets: Vec<FrameTarget>,
    plans: Vec<Compiled>,
    pooled_textures: Vec<PooledTexture>,
    pooled_buffers: Vec<PooledBuffer>,
    bind_groups: Vec<CachedGroup>,
    output: OutputPipelines,
    finish: crate::finish::Finish,
    /// One per frame in flight, by `FrameInfo::slot`.
    ring_slots: Vec<RingSlot>,
    assets: Assets,
    layouts: BindLayouts,
    frames: u64,
    objects: ObjectTable,
    /// The resident objects of every feature.
    residents: crate::ResidentBuffer,
    /// Object buffers that were replaced and that a slot of the ring still named.
    old_objects: Vec<pragma_rhi::Buffer>,
    spatial: Spatial,
    view_cells: ViewCells,
    /// The slots that features read early in this frame.
    asks: Vec<crate::feature::Ask>,
    /// Picks waiting for the next frame that renders.
    picks: Vec<QueuedPick>,
    /// Picks whose texel is being read back.
    in_flight: Vec<InFlightPicks>,
    joined: Vec<Joined>,
    captured: Option<Capture>,
    /// The picture of a surface that somebody asked for.
    screenshot: Option<Shot>,
    /// What puts such a picture into a window: from the first request on.
    show: Option<Show>,
    next_pick: u64,
    device: Device,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field(
                "features",
                &self.features.iter().map(|f| f.name).collect::<Vec<_>>(),
            )
            .field("surfaces", &self.surfaces.len())
            .field("assets", &self.assets.counts())
            .finish_non_exhaustive()
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a non-string panic payload".to_owned())
}

/// Runs a feature's callback, turning a panic into an error.
fn guarded<T>(call: impl FnOnce() -> Result<T, RenderError>) -> Result<T, RenderError> {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(result) => result,
        Err(payload) => Err(RenderError::Panic {
            message: panic_message(payload.as_ref()),
        }),
    }
}

fn rhi_color(color: crate::LinearRgba) -> Color {
    Color::new(
        f64::from(color.r),
        f64::from(color.g),
        f64::from(color.b),
        f64::from(color.a),
    )
}

impl Renderer {
    /// Starts recording the next frame and subsequent successful frames, at most 256 MiB, a million frames and a million
    /// events. What is full ends with a [warning](RenderWarning::RecordingEnded), and the frames go on.
    /// Returns any previous capture.
    ///
    /// Views that are [temporal](crate::AntiAliasing::Temporal) begin anew with it: a recording knows nothing
    /// of what was before its first frame.
    pub fn start_recording(&mut self) -> Option<crate::FrameRecorder> {
        self.begin_anew();
        let ended = self.recorded.take();
        let last = self.recording.replace(crate::FrameRecorder::default());
        last.or(ended)
    }

    /// The next frame knows of no view before it.
    pub(crate) fn begin_anew(&mut self) {
        self.views.clear();
    }

    /// Stores the engine's encoded commands, settings or resource reference for
    /// the next frame. Does nothing while recording is off.
    ///
    /// # Errors
    /// The payload exceeds the capture limit.
    pub fn record_input(&mut self, bytes: &[u8]) -> Result<(), RenderError> {
        if let Some(r) = &mut self.recording {
            let pending = r.events.iter().fold(bytes.len(), |sum, e| match e {
                crate::ReplayEvent::Payload(p) => sum.saturating_add(p.len()),
                _ => sum,
            });
            if pending > 16 * 1024 * 1024 || r.events.len() >= 1_000_000 {
                return Err(RenderError::invalid(
                    "recording",
                    "frame payload limit exceeded",
                ));
            }
            r.events.push(crate::ReplayEvent::Payload(bytes.to_vec()));
        }
        Ok(())
    }

    /// Stops recording and returns all complete frames; also those of a recording that
    /// [ended by itself](RenderWarning::RecordingEnded).
    pub fn finish_recording(&mut self) -> Option<crate::FrameRecorder> {
        self.recording.take().or_else(|| self.recorded.take())
    }

    pub(crate) fn replay_frame(
        &mut self,
        pool: &ThreadPool,
        expected: &crate::RecordedFrame,
    ) -> Result<(), RenderError> {
        use crate::ReplayEvent as E;
        if self.recording.is_some() {
            return Err(RenderError::invalid("replay", "recording already active"));
        }
        for event in &expected.events {
            if let E::Surface(id, w, h) = event {
                self.resize_surface(*id, *w, *h)?;
            }
        }
        self.replay = Some(expected.clone());
        self.recording = Some(crate::FrameRecorder::default());
        let report = self.render(pool, &expected.input);
        self.replay = None;
        let actual = self
            .finish_recording()
            .ok_or(RenderError::invalid("replay", "missing frame"))?;
        let report = report?;
        let observed = actual
            .frames()
            .first()
            .ok_or(RenderError::invalid("replay", "missing output"))?;
        let divergence = |stage: &str| RenderError::ReplayDivergence {
            frame: expected.input.frame(),
            stage: stage.to_owned(),
        };
        if expected.asset_hash != report.asset_hash {
            return Err(divergence("assets"));
        }
        let boundary = |event: &&E| {
            matches!(
                event,
                E::Requested(_)
                    | E::Pass(_)
                    | E::Outcome(_)
                    | E::Quarantine(_)
                    | E::Pipeline(_)
                    | E::RuntimePipeline(_)
                    | E::ShaderCompiled(_)
            )
        };
        let mut observed = observed.events.iter().filter(boundary);
        for event in expected.events.iter().filter(boundary) {
            if observed.next() != Some(event) {
                return Err(divergence(if let E::Pass(name) = event {
                    name
                } else {
                    "events"
                }));
            }
        }
        if observed.next().is_some() || report.outcome != expected.outcome {
            return Err(divergence("presentation"));
        }
        if report.capture_hash != expected.capture_hash {
            return Err(divergence("draw stream"));
        }
        Ok(())
    }

    /// Registered structural keys in registration order.
    pub fn pipeline_keys(&self) -> impl Iterator<Item = crate::PipelineKey> + '_ {
        self.pipelines.keys()
    }

    /// Number of registered pipeline variants for a shader root.
    #[must_use]
    pub fn pipeline_variants(&self, root: &str) -> usize {
        self.pipelines.variants(root)
    }

    /// Starts cold jobs without blocking. Poll progress between frames.
    ///
    /// # Errors
    /// Invalid keys, descriptors, shader source or an overlapping reload.
    pub fn prewarm(
        &mut self,
        keys: &[crate::PipelineKey],
        executor: &pragma_rhi::pragma_core::tasks::Executor,
    ) -> Result<crate::PrewarmProgress, RenderError> {
        if let Some(r) = &mut self.recording {
            r.events
                .extend(keys.iter().map(|k| crate::ReplayEvent::Prewarm(k.0 as u32)));
        }
        self.pipelines
            .prewarm(&mut self.device, &self.shaders, keys, executor)
    }

    /// Progress of a set of keys. Completed jobs are installed at frame entry.
    #[must_use]
    pub fn prewarm_progress(&self, keys: &[crate::PipelineKey]) -> crate::PrewarmProgress {
        self.pipelines.progress(keys)
    }

    /// The pipelines that are not there, and what each of them waits for: for a loading screen that does not end.
    /// Also those that nobody has begun, which are [`Cold`](crate::PipelineStage::Cold).
    pub fn pending_pipelines(&self) -> impl Iterator<Item = crate::PendingPipeline> {
        self.pipelines.pending()
    }

    /// How many pipelines are being compiled in the background: 0 when the next frames get no other ones than this
    /// one had, for as long as nothing in the scene or the settings asks for more.
    #[must_use]
    pub fn compiling_pipelines(&self) -> usize {
        self.pipelines.compiling()
    }

    /// Replaces the source of a shader module while the application runs (cargo feature
    /// `hot-reload`): `compiler` compiles every variant that depends on it on a blocking thread
    /// of `executor`, then their registered pipelines are built, and all of them are installed
    /// together at the start of a later frame.
    ///
    /// Returns at once. When a variant does not compile or a pipeline is rejected, everything
    /// stays as it was and a later report has [`RenderWarning::PipelineFailed`] with the
    /// compiler's messages. The output and UI passes build their pipelines outside of the
    /// registry: they take a change only when the device is created again.
    ///
    /// # Errors
    ///
    /// An unknown module, one that no registered pipeline depends on, or a compilation that is
    /// still in progress.
    ///
    /// ```
    /// use pragma_renderer_core::pragma_rhi::pragma_core::tasks::Executor;
    /// use pragma_renderer_core::{RenderError, Renderer, SlangCompiler};
    ///
    /// // `path` is the module's file, `pragma/lit.slang` for `pragma::lit`.
    /// fn changed(
    ///     renderer: &mut Renderer,
    ///     compiler: &SlangCompiler,
    ///     executor: &Executor,
    ///     path: &std::path::Path,
    /// ) -> Result<(), Box<dyn std::error::Error>> {
    ///     let source = std::fs::read_to_string(path)?;
    ///     Ok(renderer.reload_shader_module(compiler, "pragma::lit", &source, executor)?)
    /// }
    /// ```
    #[cfg(feature = "hot-reload")]
    pub fn reload_shader_module(
        &mut self,
        compiler: &crate::SlangCompiler,
        name: &str,
        source: &str,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
    ) -> Result<(), RenderError> {
        if let Some(r) = &mut self.recording {
            r.events.push(crate::ReplayEvent::Shader(
                name.to_owned(),
                source.to_owned(),
            ));
        }
        let result = self.pipelines.reload(
            &self.device,
            &self.shaders,
            compiler,
            name,
            source,
            executor,
        );
        if let Err(err) = &result {
            self.pipelines.diagnostic(err.clone());
        }
        result
    }

    /// The shader library: which modules exist, their sources and dependencies.
    #[must_use]
    pub const fn shaders(&self) -> &ShaderLibrary {
        &self.shaders
    }

    /// The settings of a [`QualityLevel`](crate::QualityLevel) on this device (DECISIONS.md #34, #207): what the
    /// renderer and each of its features say of it. A start: change what you like, and give them to
    /// [`apply_settings`](Self::apply_settings). They only have what costs something: which lights have shadows,
    /// whether a scene has surroundings or an exposure is automatic is of the scene, and no level turns it on.
    ///
    /// ```
    /// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
    /// use pragma_renderer_core::{AntiAliasing, QualityLevel, Renderer, RendererDescriptor};
    ///
    /// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
    /// let mut settings = renderer.quality_settings(QualityLevel::High);
    /// settings.set(AntiAliasing::Off);
    /// renderer.apply_settings(settings)?;
    /// # Ok::<(), pragma_renderer_core::RenderError>(())
    /// ```
    #[must_use]
    pub fn quality_settings(&self, level: crate::QualityLevel) -> crate::RenderSettings {
        let mut settings = crate::RenderSettings::default();
        settings.set(crate::RenderResolution::from(level));
        settings.set(crate::AntiAliasing::from(level));
        for slot in &self.features {
            slot.feature
                .quality(level, self.device.limits(), &mut settings);
        }
        settings
    }

    /// `level`, or the best one below it whose large textures the device has room for now, beside what it holds
    /// (DECISIONS.md #230). So a level that cannot be is not tried: to try costs a frame that waits for the GPU, and on
    /// Windows memory over the budget may be granted and then stall the frames. Of a card, 512 MiB count as those of
    /// other programs, and a quarter of the rest is left for what comes later ([`spare_memory`](crate::spare_memory)):
    /// a card of 1 GiB does not get `Ultra` in a window of 1920 by 1080.
    ///
    /// It is a guess before the textures are made, and other programs come and go. So what
    /// [`apply_settings`](Self::apply_settings) says about a refusal still holds.
    ///
    /// ```
    /// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
    /// use pragma_renderer_core::{QualityLevel, Renderer, RendererDescriptor};
    ///
    /// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
    /// let level = renderer.fitting_quality(QualityLevel::Ultra)?;
    /// renderer.apply_settings(renderer.quality_settings(level))?;
    /// # Ok::<(), pragma_renderer_core::RenderError>(())
    /// ```
    ///
    /// # Errors
    /// The device does not say what it has, as when it is lost.
    pub fn fitting_quality(
        &self,
        level: crate::QualityLevel,
    ) -> Result<crate::QualityLevel, RenderError> {
        let now = self.device.memory_budget()?;
        let surfaces = || self.surfaces.iter().map(|(_, entry)| &entry.config);
        let targets = |settings: &crate::RenderSettings| {
            let sizes = surfaces().map(|c| (c.width, c.height));
            sizes.fold(0i64, |sum, size| {
                sum.saturating_add(crate::quality::targets(settings, size))
            })
        };
        // Before the first frame there are none.
        let held = if self.frames > 0 {
            targets(&self.settings)
        } else {
            0
        };
        let spare = crate::spare_memory(&now);
        let mut level = level;
        while let Some(lower) = level.lower() {
            let settings = self.quality_settings(level);
            let new = targets(&settings).saturating_sub(held);
            let more = self.features.iter().fold(new, |sum, slot| {
                sum.saturating_add(slot.feature.memory_change(&settings))
            });
            let more = u64::try_from(more).unwrap_or(0);
            if more == 0 || more.saturating_add(spare.later) <= spare.free {
                break;
            }
            level = lower;
        }
        Ok(level)
    }

    /// Whether what `settings` need has too little room beside what is there now, which frames on their way still have:
    /// then the old goes first (DECISIONS.md #233). An eighth of what the program may have is to stay free. All that is
    /// held counts twice, as nobody says what of it is made anew.
    fn crowds(&self, settings: &crate::RenderSettings) -> bool {
        if self.frames == 0 {
            return false;
        }
        let of = |settings: &crate::RenderSettings| {
            let surfaces = self.surfaces.iter().map(|(_, entry)| &entry.config);
            let targets = surfaces.fold(0i64, |sum, c| {
                sum.saturating_add(crate::quality::targets(settings, (c.width, c.height)))
            });
            self.features.iter().fold(targets, |sum, slot| {
                sum.saturating_add(slot.feature.memory_change(settings))
            })
        };
        let more = of(settings).saturating_sub(of(&self.settings));
        if more == 0 {
            return false;
        }
        // A device that is lost says so in the next frame.
        let Ok(now) = self.device.memory_budget() else {
            return false;
        };
        let spare = crate::spare_memory(&now);
        let comes = now.allocated.saturating_add_signed(more);
        spare.free < comes.saturating_add(spare.all >> 3)
    }

    /// The threads for work in the background: with them [`apply_settings`](Self::apply_settings) stops no
    /// frame. Without, as at first, new settings are there at once, and what they need is made when it is drawn.
    pub fn set_executor(&mut self, executor: Option<Executor>) {
        self.executor = executor;
    }

    /// The settings of the last frame.
    #[must_use]
    pub const fn settings(&self) -> &crate::RenderSettings {
        &self.settings
    }

    /// Settings that wait: those of the last [`apply_settings`](Self::apply_settings).
    #[must_use]
    pub fn coming_settings(&self) -> Option<&crate::RenderSettings> {
        let coming = self.coming.as_ref().map(|(settings, _)| settings);
        self.next.as_ref().or(coming)
    }

    /// Changes the settings that the program gave last, whether they are there or still wait, and
    /// [applies](Self::apply_settings) the result: what `change` does not name stays.
    ///
    /// ```
    /// # use pragma_renderer_core::{Renderer, RenderError, RenderResolution};
    /// # fn smaller(renderer: &mut Renderer) -> Result<(), RenderError> {
    /// renderer.change_settings(|settings| settings.set(RenderResolution::Scale(0.75)))
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// As [`apply_settings`](Self::apply_settings).
    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut crate::RenderSettings),
    ) -> Result<(), RenderError> {
        let mut settings = self.coming_settings().unwrap_or(&self.settings).clone();
        change(&mut settings);
        self.apply_settings(settings)
    }

    /// Installs a settings snapshot for subsequent frames.
    ///
    /// With an [executor](Self::set_executor), and after the first frame, the frames go on with the settings
    /// from before while the pipelines for the new ones are compiled in the background, and then all of
    /// the new ones come at once. [`FrameReport::settings`] says when. Settings that wait are not held up by a second
    /// call: they come, and after them the newest that were given in the meantime. The settings that are shown take
    /// the place of all that wait, and those that were given last change nothing, so a program may call
    /// this in every frame. A replay needs an executor where the recording had one.
    ///
    /// After a frame for which the device had too little memory ([`FrameReport::is_out_of_memory`] or
    /// [`RenderError::is_out_of_memory`]) they come at once: the next frame waits for the GPU, gives back what
    /// the ones before had, starts the features again that were quarantined for it, and only then makes what the new ones
    /// need. So a lower [`QualityLevel`](crate::QualityLevel) is all that a program has to answer. The same settings
    /// again do so once; after that [`retry_feature`](Self::retry_feature) is for a program that took something away.
    ///
    /// # Errors
    /// Any feature can reject the update. The previous settings remain active.
    pub fn apply_settings(
        &mut self,
        mut settings: crate::RenderSettings,
    ) -> Result<(), RenderError> {
        settings.forget_reads();
        // Not all renderers have what these are for.
        let _ = settings.get::<crate::AntiAliasing>();
        let _ = settings.get::<crate::WorkSettings>();
        if let Some(resolution) = settings.get::<crate::RenderResolution>() {
            resolution.validate()?;
        }
        for slot in &self.features {
            guarded(|| slot.feature.validate_settings(&settings))?;
        }
        if let Some(r) = &mut self.recording {
            r.events.push(crate::ReplayEvent::Settings);
        }
        if self.executor.is_some() && self.frames > 0 && !self.short {
            if settings == self.settings {
                (self.coming, self.next) = (None, None);
            } else if let Some((coming, _)) = &self.coming {
                self.next = (settings != *coming).then_some(settings);
            } else {
                self.coming = Some((settings, false));
            }
            return Ok(());
        }
        (self.coming, self.next) = (None, None);
        if settings != self.settings {
            self.make_room |= self.short || self.crowds(&settings);
            self.settings = settings;
            self.unread = true;
            (self.tried, self.insisted) = (false, false);
        } else if self.short && !std::mem::replace(&mut self.insisted, true) {
            self.make_room = true;
        }
        Ok(())
    }

    /// Registers an observer or disables scope events with None.
    pub fn set_profile_sink(&mut self, sink: Option<std::sync::Arc<dyn crate::ProfileSink>>) {
        self.sink = sink;
    }

    /// Creates the device on `adapter`, the renderer's shared GPU objects, and initializes
    /// `features` in order.
    ///
    /// # Errors
    ///
    /// [`RenderError::Rhi`] when the device or a shared object cannot be created;
    /// [`RenderError::Feature`] when an essential feature's `init` fails (an optional one is
    /// quarantined and reported in the first frame).
    pub fn new(
        adapter: &Adapter,
        desc: &RendererDescriptor<'_>,
        features: Vec<Box<dyn RenderFeature>>,
    ) -> Result<Self, RenderError> {
        Self::new_with_budget(adapter, desc, features, BindingBudget::default())
    }

    /// The negotiated optional settings on the current device.
    #[must_use]
    pub const fn binding_budget(&self) -> BindingBudget {
        self.budget
    }

    /// Creates a renderer with optional limits. Unsupported settings are reduced
    /// and reported. Explicit required limits in the descriptor remain mandatory.
    ///
    /// # Errors
    /// [`RenderError::UnsupportedDevice`] when the adapter has less than the renderer needs,
    /// and as [`Self::new`].
    pub fn new_with_budget(
        adapter: &Adapter,
        desc: &RendererDescriptor<'_>,
        features: Vec<Box<dyn RenderFeature>>,
        requested: BindingBudget,
    ) -> Result<Self, RenderError> {
        let device = crate::DeviceRequirements::renderer(adapter, desc, requested)?
            .request(adapter, desc)?;
        Self::from_device(device, desc, features, requested)
    }

    /// Creates a renderer on a device the application made, to share it with other users such
    /// as a GPU solver whose buffers the renderer reads (DECISIONS.md #70). The renderer owns
    /// the device from here on; the others reach it between frames with [`Self::device_mut`].
    ///
    /// Join what every user needs with [`DeviceRequirements`](crate::DeviceRequirements). Of
    /// `desc`, `label`, `frames_in_flight` and `required_limits` are the device's already and
    /// are ignored; [`Self::recover`] asks for `required_limits` when it creates a device.
    ///
    /// # Errors
    ///
    /// [`RenderError::UnsupportedDevice`] when the device lacks what the renderer needs, and as
    /// [`Self::new`]. The device is dropped: create the renderer before the others' resources.
    ///
    /// ```
    /// use pragma_renderer_core::pragma_rhi::{BufferDescriptor, BufferUsages, Instance, InstanceDescriptor};
    /// use pragma_renderer_core::{BindingBudget, DeviceRequirements, Renderer, RendererDescriptor};
    ///
    /// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let (desc, budget) = (RendererDescriptor::default(), BindingBudget::default());
    /// let device = DeviceRequirements::renderer(&adapter, &desc, budget)?.request(&adapter, &desc)?;
    /// let mut renderer = Renderer::from_device(device, &desc, Vec::new(), budget)?;
    ///
    /// // The solver's own buffer, on the same device.
    /// let height = renderer.device_mut().create_buffer(&BufferDescriptor {
    ///     label: Some("height"),
    ///     size: 1024,
    ///     usage: BufferUsages::STORAGE,
    /// })?;
    /// renderer.release_external_buffer(height);
    /// renderer.device_mut().destroy_buffer(height)?;
    /// # Ok::<(), pragma_renderer_core::RenderError>(())
    /// ```
    pub fn from_device(
        mut device: Device,
        desc: &RendererDescriptor<'_>,
        features: Vec<Box<dyn RenderFeature>>,
        requested: BindingBudget,
    ) -> Result<Self, RenderError> {
        crate::requirements::check_minimum(device.limits())?;
        let budget = requested.negotiate(device.limits(), device.features());
        let shaders = ShaderLibrary::new();
        let mut pipelines = crate::PipelineCache::default();
        let layouts = BindLayouts::new(&mut device)?;
        let assets = Assets::new(&mut device, &shaders)?;
        let output = OutputPipelines::new(&mut device, &shaders, &layouts, &mut pipelines.modules)?;
        let limits = device.limits();
        let alignment = limits
            .min_uniform_buffer_offset_alignment
            .max(limits.min_storage_buffer_offset_alignment);
        let ring = Ring::new(alignment, limits);
        let mut residents = crate::ResidentBuffer::new("pragma objects", crate::OBJECT_SIZE)?;
        let objects = residents.sync(&mut device, 0, |_, _| {})?;
        let mut ring_slots = Vec::new();
        for _ in 0..device.frames_in_flight() {
            ring_slots.push(RingSlot::new(
                &mut device,
                &layouts,
                objects.buffer,
                desc.ring_size,
            )?);
        }
        let mut renderer = Self {
            recording: None,
            recorded: None,
            replay: None,
            pipelines,
            budget,
            requested,
            base_limits: desc.required_limits,
            ring_size: desc.ring_size,
            unmeasured: false,
            short: false,
            make_room: false,
            lost_frames: 0,
            tried: false,
            insisted: false,
            budget_warning: budget.local_probes != requested.local_probes
                || budget.material_extensions != requested.material_extensions,
            reduced_limits: crate::requirements::reduced(device.limits()),
            epoch: 0,
            features: Vec::new(),
            ids: IdSpace::new(),
            pending: Queues::default(),
            pending_dropped: 0,
            shaders,
            ring,
            table: FrameTable::new(),
            views: Vec::new(),
            last_views: Vec::new(),
            view_offsets: Vec::new(),
            targets: Vec::new(),
            surfaces: IdTable::new(),
            settings: Default::default(),
            coming: None,
            next: None,
            executor: None,
            sink: None,
            history: Vec::new(),
            submitted: 0,
            scratch_graph: RenderGraphBuilder::new(),
            acquired: Vec::new(),
            frame_targets: Vec::new(),
            plans: Vec::new(),
            pooled_textures: Vec::new(),
            pooled_buffers: Vec::new(),
            bind_groups: Vec::new(),
            output,
            finish: Default::default(),
            ring_slots,
            assets,
            layouts,
            frames: 0,
            objects: ObjectTable::default(),
            residents,
            old_objects: Vec::new(),
            told_views: Vec::new(),
            unread: true,
            spatial: Spatial::default(),
            view_cells: ViewCells::default(),
            asks: Vec::new(),
            picks: Vec::new(),
            in_flight: Vec::new(),
            joined: Vec::new(),
            captured: None,
            screenshot: None,
            show: None,
            next_pick: 0,
            device,
        };
        for feature in features {
            renderer.add_feature(feature)?;
        }
        Ok(renderer)
    }

    /// Runs `init`, again or for the first time: modules held from before, and those of a failed
    /// one, are given back.
    fn init_feature(
        &mut self,
        feature: &mut dyn RenderFeature,
        name: &'static str,
    ) -> Result<(), RenderError> {
        let modules = &mut self.pipelines.modules;
        modules.release_all(&mut self.device, Some(name), |_, _| true)?;
        let mut cx = InitContext {
            pipelines: &mut self.pipelines,
            device: &mut self.device,
            shaders: &mut self.shaders,
            layouts: &self.layouts,
            assets: &self.assets,
            any_module: self.output.plain.module,
            feature: name,
        };
        let result = guarded(|| feature.init(&mut cx));
        if result.is_err() {
            let modules = &mut self.pipelines.modules;
            modules.release_all(&mut self.device, Some(name), |_, _| true)?;
        }
        result
    }

    fn add_feature(&mut self, mut feature: Box<dyn RenderFeature>) -> Result<(), RenderError> {
        let name = feature.name();
        if self.features.iter().any(|slot| slot.name == name) {
            let reason = "there is another one of this name: a renderer has one of each";
            return Err(RenderError::Feature {
                feature: name,
                pass: None,
                source: Box::new(RenderError::invalid("feature", reason)),
            });
        }
        let criticality = feature.criticality();
        let before = crate::uploads::total(&self.device);
        let result = self.init_feature(&mut *feature, name);
        let quarantine = match result {
            Ok(()) => None,
            Err(error) if criticality == Criticality::Essential => {
                return Err(RenderError::Feature {
                    feature: name,
                    pass: None,
                    source: Box::new(error),
                });
            }
            Err(error) => Some(error),
        };
        self.features
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let uploads = self.uploads_since(before);
        self.features.push(FeatureSlot {
            feature,
            name,
            criticality,
            ready: quarantine.is_none(),
            quarantine,
            deaf: false,
            uploads,
            again: false,
        });
        Ok(())
    }

    /// Simulates device loss for recovery tests on the null backend.
    pub fn simulate_device_loss(&mut self) {
        self.device.simulate_device_loss();
    }

    /// Rebuilds device-dependent state after device loss. IDs, pending commands,
    /// settings and feature instances survive. Readbacks from the old device
    /// cannot complete. Picks are rescheduled and pending screenshots fail.
    ///
    /// A GPU that hung is not waited for again, and the new device gets the
    /// [wait limit](Device::set_wait_limit) of the old one (DECISIONS.md #261).
    ///
    /// # Errors
    /// Returns an error for a healthy device, unsupported limits, failed restoration
    /// or an essential feature that fails to initialize. Recovery may be retried.
    ///
    /// ```
    /// # use pragma_renderer_core::{Renderer,RendererDescriptor,RenderError,pragma_rhi::*};
    /// let adapter=Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let mut renderer=Renderer::new(&adapter,&RendererDescriptor::default(),vec![])?;
    /// renderer.simulate_device_loss();
    /// renderer.recover(&adapter)?;
    /// assert!(!renderer.device().is_lost());
    /// # Ok::<(),RenderError>(())
    /// ```
    pub fn recover(&mut self, adapter: &Adapter) -> Result<(), RenderError> {
        if !self.device.is_lost() {
            return Err(RenderError::invalid("recover", "device is healthy"));
        }
        let desc = RendererDescriptor {
            frames_in_flight: self.device.frames_in_flight(),
            required_limits: self.base_limits,
            ..Default::default()
        };
        let mut device = crate::DeviceRequirements::renderer(adapter, &desc, self.requested)?
            .request(adapter, &desc)?;
        device.set_wait_limit(self.device.wait_limit());
        self.recover_with_device(device)
    }

    /// As [`Self::recover`], on a device the application made: for a device that others share,
    /// with the joint requirements it was made with at first ([`Self::from_device`]). Whoever
    /// else uses the device creates its resources again afterwards, through
    /// [`Self::device_mut`]; [`Self::device_epoch`] tells that it has to.
    ///
    /// Features initialize here, before the others have buffers again: a feature forgets the
    /// foreign handles it was given in `init`, and draws without them until it gets new ones.
    ///
    /// # Errors
    ///
    /// As [`Self::recover`], and [`RenderError::UnsupportedDevice`]. The new device is dropped,
    /// and recovery may be tried again with another.
    ///
    /// ```
    /// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
    /// use pragma_renderer_core::{BindingBudget, DeviceRequirements, Renderer, RendererDescriptor};
    ///
    /// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let (desc, budget) = (RendererDescriptor::default(), BindingBudget::default());
    /// let needs = DeviceRequirements::renderer(&adapter, &desc, budget)?;
    /// let mut renderer = Renderer::from_device(needs.request(&adapter, &desc)?, &desc, vec![], budget)?;
    /// renderer.simulate_device_loss();
    /// renderer.recover_with_device(needs.request(&adapter, &desc)?)?;
    /// assert_eq!(renderer.device_epoch(), 1);
    /// # Ok::<(), pragma_renderer_core::RenderError>(())
    /// ```
    pub fn recover_with_device(&mut self, device: Device) -> Result<(), RenderError> {
        if !self.device.is_lost() {
            return Err(RenderError::invalid("recover", "device is healthy"));
        }
        if device.is_lost() {
            return Err(RhiError::DeviceLost.into());
        }
        let desc = RendererDescriptor {
            required_limits: self.base_limits,
            ring_size: self.ring_size,
            ..Default::default()
        };
        let mut next = Self::from_device(device, &desc, Vec::new(), self.requested)?;
        next.epoch = self.epoch.saturating_add(1);
        next.assets.restore(&mut next.device, &self.assets)?;
        next.shaders = self.shaders.clone();
        next.picks
            .try_reserve(self.pending_picks())
            .map_err(|_| RenderError::out_of_memory(self.pending_picks()))?;
        for slot in &mut self.features {
            let before = crate::uploads::total(&next.device);
            let made = next.init_feature(&mut *slot.feature, slot.name);
            (slot.uploads, slot.again) = (next.uploads_since(before), false);
            slot.ready = made.is_ok();
            match made {
                Ok(()) => slot.quarantine = None,
                Err(source) if slot.criticality == Criticality::Essential => {
                    return Err(RenderError::Feature {
                        feature: slot.name,
                        pass: None,
                        source: Box::new(source),
                    });
                }
                Err(error) => slot.quarantine = Some(error),
            }
        }
        next.recording = self.recording.take();
        next.recorded = self.recorded.take();
        if let Some(r) = &mut next.recording {
            r.events.push(crate::ReplayEvent::Recovery);
        }
        next.assets.transfer_jobs(&mut self.assets);
        next.features = std::mem::take(&mut self.features);
        next.ids = self.ids.clone();
        next.pending = std::mem::take(&mut self.pending);
        next.pending_dropped = self.pending_dropped;
        next.surfaces = std::mem::take(&mut self.surfaces);
        for (_, surface) in next.surfaces.iter_mut() {
            surface.dirty = true;
            if let Presenter::Offscreen(target) = &mut surface.presenter {
                *target = None;
            }
        }
        // On the new device nothing is there for either.
        let coming = self.coming.take().map(|(coming, _)| coming);
        next.settings = match self.next.take().or(coming) {
            Some(newest) => newest,
            None => std::mem::take(&mut self.settings),
        };
        next.executor = self.executor.take();
        next.sink = self.sink.take();
        next.frames = self.frames;
        next.objects = std::mem::take(&mut self.objects);
        next.spatial = std::mem::take(&mut self.spatial);
        next.next_pick = self.next_pick;
        next.picks.extend(
            self.in_flight
                .drain(..)
                .flat_map(|read| read.picks)
                .filter(|read| read.part.is_none())
                .map(|read| read.pick),
        );
        next.picks
            .extend(self.joined.drain(..).map(|joined| joined.pick));
        next.picks.append(&mut self.picks);
        if self.captured.is_some() {
            next.captured = Some(Capture::Failed(RhiError::DeviceLost.into()));
        }
        if self.screenshot.is_some() {
            next.screenshot = Some(Shot::Failed(RhiError::DeviceLost.into()));
        }
        next.residents.adopt(&mut self.residents, next.epoch);
        *self = next;
        Ok(())
    }

    /// The device.
    #[must_use]
    pub const fn device(&self) -> &Device {
        &self.device
    }

    /// The device, for other users of it: between frames they create their resources and submit
    /// their work here (DECISIONS.md #70). There is one queue. What is submitted before
    /// [`Self::render`] runs before that frame's passes and is visible to them; what is
    /// submitted after it runs after them. Give each user only this borrow, once per frame.
    ///
    /// Every user destroys what it made, never what the renderer or another made, and submits
    /// outside of `begin_frame` and `end_frame`, which are the renderer's. A lost device here
    /// ([`RenderError::is_device_lost`]) is the renderer's too: recover it, then create the resources again.
    ///
    /// How long the renderer waits for a GPU that does not answer is set here as well (DECISIONS.md #261):
    ///
    /// ```
    /// # use pragma_renderer_core::{Renderer, RendererDescriptor};
    /// # use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
    /// # let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// # let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), vec![])?;
    /// let limit = std::time::Duration::from_secs(10);
    /// renderer.device_mut().set_wait_limit(Some(limit));
    /// # assert_eq!(renderer.device().wait_limit(), Some(limit));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub const fn device_mut(&mut self) -> &mut Device {
        &mut self.device
    }

    /// What a feature left in the frame table for the engine in the last frame that rendered, such
    /// as `d3::VisibleObjects` of `pragma_renderer` (DECISIONS.md #81).
    ///
    /// ```
    /// use pragma_renderer_core::{Renderer, RendererDescriptor};
    /// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
    ///
    /// /// Written by a feature with `PrepareContext::table`.
    /// struct Seen(u32);
    ///
    /// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let renderer = Renderer::new(&adapter, &RendererDescriptor::default(), vec![])?;
    /// assert!(renderer.frame_data::<Seen>().is_none());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn frame_data<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.table.get()
    }

    /// How many times the renderer was recovered. A user of [`Self::device_mut`] keeps the value
    /// next to its handles: when it differs, the handles are of a lost device.
    #[must_use]
    pub const fn device_epoch(&self) -> u64 {
        self.epoch
    }

    /// Forgets the bind groups that the graph made for a buffer it does not own
    /// ([`GraphBinding::ExternalBuffer`]). The owner calls this right before it destroys the
    /// buffer, which is refused while a bind group refers to it; the device then keeps the
    /// memory until frames in flight are done with it. Groups that a feature made itself are
    /// the feature's to destroy first.
    pub fn release_external_buffer(&mut self, buffer: Buffer) {
        let device = &mut self.device;
        self.bind_groups.retain(|cached| {
            let refers = |e: &BindGroupEntry| {
                matches!(e.resource, BindingResource::Buffer(b) if b.buffer == buffer)
            };
            let forget = cached.entries.iter().any(refers);
            if forget {
                let _ = device.destroy_bind_group(cached.group);
            }
            !forget
        });
    }

    /// Snapshot of producer completions for the next [`FrameInput::with_ready_assets`].
    /// Sample once before rendering and record the mask with that input.
    #[must_use]
    pub fn ready_assets(&self) -> u64 {
        self.assets.ready_mask()
    }

    /// The assets.
    #[must_use]
    pub const fn assets(&self) -> &Assets {
        &self.assets
    }

    /// The renderer's id space: clone it into threads that record [`SceneCommands`].
    #[must_use]
    pub fn ids(&self) -> IdSpace {
        self.ids.clone()
    }

    /// An empty batch of commands reserving ids from this renderer.
    #[must_use]
    pub fn commands(&self) -> SceneCommands {
        SceneCommands::new(&self.ids)
    }

    /// The names of the features, in order, with whether each is quarantined.
    pub fn features(&self) -> impl Iterator<Item = (&'static str, bool)> + '_ {
        self.features
            .iter()
            .map(|slot| (slot.name, slot.quarantine.is_some()))
    }

    /// Re-enables a quarantined feature: it joins the next frame with what it has. Its `init` runs again only if that
    /// failed on this device, or if the feature panicked.
    /// Returns `false` for an unknown or active feature.
    ///
    /// # Errors
    ///
    /// The error of `init` when it fails again (the feature stays quarantined).
    pub fn retry_feature(&mut self, name: &str) -> Result<bool, RenderError> {
        let Some(index) = self
            .features
            .iter()
            .position(|slot| slot.name == name && slot.quarantine.is_some())
        else {
            return Ok(false);
        };
        // Out of the list for the call, and back in its place whatever `init` returned.
        let mut slot = self.features.remove(index);
        let result = if slot.ready {
            Ok(())
        } else {
            let _feature = Scope::new(&self.sink, slot.name);
            let before = crate::uploads::total(&self.device);
            let made = self.init_feature(&mut *slot.feature, slot.name);
            slot.uploads = self.uploads_since(before).or(slot.uploads);
            made
        };
        if result.is_ok() {
            slot.ready = true;
            slot.quarantine = None;
        }
        self.features.insert(index, slot);
        result?;
        if let Some(r) = &mut self.recording {
            r.events.push(crate::ReplayEvent::Retry(name.to_owned()));
        }
        Ok(true)
    }

    /// Queues `commands` for the next frame's extract stage.
    ///
    /// # Errors
    ///
    /// [`RenderError::ForeignCommands`] when they reserved ids from another renderer.
    pub fn apply(&mut self, commands: SceneCommands) -> Result<(), RenderError> {
        let (ids, queues, dropped) = commands.into_parts();
        if !ids.same_space(&self.ids) {
            return Err(RenderError::ForeignCommands);
        }
        let lost = self.pending.append(queues);
        let dropped = dropped.saturating_add(lost);
        self.pending_dropped = self.pending_dropped.saturating_add(dropped);
        Ok(())
    }

    /// Adds a window surface and configures it in the best sRGB format it supports.
    ///
    /// # Errors
    ///
    /// [`RenderError::Rhi`] with [`SurfaceError::Unsupported`] when the device cannot present
    /// to it, or a configuration error.
    pub fn add_surface(
        &mut self,
        mut surface: Surface,
        desc: &SurfaceDesc,
    ) -> Result<SurfaceId, RenderError> {
        let caps = self.device.surface_capabilities(&surface);
        if !caps.is_supported() {
            return Err(RhiError::Surface(SurfaceError::Unsupported).into());
        }
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or(RhiError::Surface(SurfaceError::Unsupported))?;
        let present_mode = if caps.present_modes.contains(&desc.present_mode) {
            desc.present_mode
        } else {
            PresentMode::Fifo
        };
        let config = SurfaceConfiguration {
            format,
            width: desc.width,
            height: desc.height,
            present_mode,
            ..SurfaceConfiguration::default()
        };
        let minimized = desc.width == 0 || desc.height == 0;
        if !minimized {
            self.device.configure_surface(&mut surface, &config)?;
        }
        let id: SurfaceId = self.ids.reserve();
        self.surfaces.insert(
            id,
            SurfaceEntry {
                presenter: Presenter::Window(surface),
                config,
                dirty: minimized,
                gone: false,
            },
        )?;
        Ok(id)
    }

    /// Adds an **offscreen surface**: a renderer-owned [`OFFSCREEN_FORMAT`] texture that views
    /// and overlays render to exactly as to a window, without a window or a swapchain —
    /// headless rendering on a real GPU (CI on lavapipe), screenshots,
    /// thumbnails. [`read_surface`](Self::read_surface) reads what the last frame rendered;
    /// [`resize_surface`](Self::resize_surface) resizes it; a zero size skips it as minimized.
    ///
    /// # Errors
    ///
    /// [`RenderError::OutOfMemory`] when the surface table cannot grow. The texture is created
    /// by the next frame.
    ///
    /// ```
    /// use pragma_renderer_core::{FrameInput, Renderer, RendererDescriptor, SurfaceDesc};
    /// use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
    /// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
    ///
    /// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
    /// let target = renderer.add_offscreen_surface(&SurfaceDesc { width: 4, height: 2, ..SurfaceDesc::default() })?;
    /// let pool = ThreadPool::new(PoolConfig::default().with_workers(1))?;
    /// assert!(renderer.render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))?.presented());
    /// let texels = renderer.read_surface(target)?;
    /// assert_eq!(texels.len(), 4 * 2 * 4);
    /// assert_eq!(&texels[..4], &[0, 0, 0, 255]); // no views: cleared to black
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn add_offscreen_surface(&mut self, desc: &SurfaceDesc) -> Result<SurfaceId, RenderError> {
        let config = SurfaceConfiguration {
            format: OFFSCREEN_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC
                | TextureUsages::TEXTURE_BINDING,
            width: desc.width,
            height: desc.height,
            present_mode: desc.present_mode,
            ..SurfaceConfiguration::default()
        };
        let id: SurfaceId = self.ids.reserve();
        self.surfaces.insert(
            id,
            SurfaceEntry {
                presenter: Presenter::Offscreen(None),
                config,
                dirty: true,
                gone: false,
            },
        )?;
        Ok(id)
    }

    /// The texels of an offscreen surface as the last frame left them: rows of
    /// [`OFFSCREEN_FORMAT`] texels (RGBA, 8 bits each, sRGB-encoded), top row first, tightly
    /// packed. Waits for the GPU (a blocking readback: tools, tests and screenshots).
    ///
    /// # Errors
    ///
    /// [`RenderError::UnknownSurface`]; [`RenderError::Invalid`] for a window surface or an
    /// offscreen surface that has not rendered yet; [`RenderError::Rhi`] when the readback fails.
    pub fn read_surface(&mut self, surface: SurfaceId) -> Result<Vec<u8>, RenderError> {
        let entry = self
            .surfaces
            .get(surface)
            .ok_or(RenderError::UnknownSurface(surface))?;
        let Presenter::Offscreen(offscreen) = &entry.presenter else {
            return Err(RenderError::invalid(
                "read_surface",
                "a window surface; only offscreen surfaces can be read",
            ));
        };
        let offscreen = offscreen.ok_or(RenderError::invalid(
            "read_surface",
            "the offscreen surface has not rendered yet",
        ))?;
        if entry.dirty {
            return Err(RenderError::invalid(
                "read_surface",
                "the offscreen surface was resized and has not rendered since",
            ));
        }
        let size = Extent3d {
            width: entry.config.width,
            height: entry.config.height,
            depth_or_array_layers: 1,
        };
        Ok(self
            .device
            .read_texture(TexelCopyTextureInfo::new(offscreen.texture), size)?)
    }

    /// Resizes a surface (the window's new inner size); a zero size marks it minimized, until
    /// the next call with a size. Where the platform tells the window's size, the renderer
    /// follows it on its own too: a missed resize costs a skipped frame, not the picture.
    ///
    /// # Errors
    ///
    /// [`RenderError::UnknownSurface`].
    pub fn resize_surface(
        &mut self,
        surface: SurfaceId,
        width: u32,
        height: u32,
    ) -> Result<(), RenderError> {
        let entry = self
            .surfaces
            .get_mut(surface)
            .ok_or(RenderError::UnknownSurface(surface))?;
        if (entry.config.width, entry.config.height) != (width, height) {
            entry.config.width = width;
            entry.config.height = height;
            entry.dirty = true;
            (self.tried, self.insisted) = (false, false);
        }
        Ok(())
    }

    /// Replaces a surface by a new one: of the same window, or of a living window after
    /// [`SkipReason::WindowGone`].
    ///
    /// # Errors
    ///
    /// [`RenderError::UnknownSurface`].
    pub fn replace_surface(
        &mut self,
        surface: SurfaceId,
        new: Surface,
    ) -> Result<Surface, RenderError> {
        let entry = self
            .surfaces
            .get_mut(surface)
            .ok_or(RenderError::UnknownSurface(surface))?;
        let Presenter::Window(old) = &mut entry.presenter else {
            return Err(RenderError::invalid(
                "replace_surface",
                "an offscreen surface has no window",
            ));
        };
        entry.dirty = true;
        entry.gone = false;
        Ok(std::mem::replace(old, new))
    }

    /// Removes a window surface and gives it back (to drop it before its window).
    ///
    /// # Errors
    ///
    /// [`RenderError::UnknownSurface`]; [`RenderError::Invalid`] for an offscreen surface
    /// (removed with [`remove_offscreen_surface`](Self::remove_offscreen_surface)).
    pub fn remove_surface(&mut self, surface: SurfaceId) -> Result<Surface, RenderError> {
        match self.surfaces.get(surface).map(|entry| &entry.presenter) {
            None => return Err(RenderError::UnknownSurface(surface)),
            Some(Presenter::Offscreen(_)) => {
                return Err(RenderError::invalid(
                    "remove_surface",
                    "an offscreen surface; use remove_offscreen_surface",
                ));
            }
            Some(Presenter::Window(_)) => {}
        }
        let entry = self
            .surfaces
            .remove(surface)
            .ok_or(RenderError::UnknownSurface(surface))?;
        self.ids.release(surface);
        match entry.presenter {
            Presenter::Window(window) => Ok(window),
            Presenter::Offscreen(_) => Err(RenderError::UnknownSurface(surface)),
        }
    }

    /// Removes an offscreen surface and destroys its texture.
    ///
    /// # Errors
    ///
    /// [`RenderError::UnknownSurface`]; [`RenderError::Invalid`] for a window surface.
    pub fn remove_offscreen_surface(&mut self, surface: SurfaceId) -> Result<(), RenderError> {
        match self.surfaces.get(surface).map(|entry| &entry.presenter) {
            None => return Err(RenderError::UnknownSurface(surface)),
            Some(Presenter::Window(_)) => {
                return Err(RenderError::invalid(
                    "remove_offscreen_surface",
                    "a window surface; use remove_surface",
                ));
            }
            Some(Presenter::Offscreen(_)) => {}
        }
        if let Some(SurfaceEntry {
            presenter: Presenter::Offscreen(Some(offscreen)),
            ..
        }) = self.surfaces.remove(surface)
        {
            destroy_offscreen(&mut self.device, offscreen);
        }
        self.ids.release(surface);
        Ok(())
    }

    /// A window surface, e.g. to read what a null surface presented; `None` for an offscreen
    /// one.
    #[must_use]
    pub fn surface(&self, surface: SurfaceId) -> Option<&Surface> {
        match &self.surfaces.get(surface)?.presenter {
            Presenter::Window(window) => Some(window),
            Presenter::Offscreen(_) => None,
        }
    }

    /// A window surface, mutably: a null surface's "window" is resized through it in tests
    /// ([`Surface::set_null_size`]). Configure it only through the renderer.
    pub fn surface_mut(&mut self, surface: SurfaceId) -> Option<&mut Surface> {
        match &mut self.surfaces.get_mut(surface)?.presenter {
            Presenter::Window(window) => Some(window),
            Presenter::Offscreen(_) => None,
        }
    }

    /// The current configuration of a surface (its format and size).
    #[must_use]
    pub fn surface_configuration(&self, surface: SurfaceId) -> Option<SurfaceConfiguration> {
        self.surfaces.get(surface).map(|entry| entry.config)
    }

    /// Waits until the GPU has finished every submitted frame (before shutdown).
    ///
    /// # Errors
    ///
    /// [`RenderError::Rhi`] with device loss.
    pub fn wait_idle(&mut self) -> Result<(), RenderError> {
        Ok(self.device.wait_idle()?)
    }

    /// Asks which object is drawn at pixel `(x, y)` of `target` (origin top-left, in target
    /// pixels) — the editor's click or hover (DECISIONS.md #36, #57). **Asynchronous**: the next
    /// frame that renders `target` gives the topmost view containing the pixel an object-id
    /// target (if it has none) and copies that texel into a readback after its submission; so do the
    /// [overlay views](crate::ViewDesc::with_overlay) above it, and the uppermost view that has an
    /// object there answers (DECISIONS.md #152). It is read together
    /// with those of other picks close to it (DECISIONS.md #91);
    /// the [`PickResult`] arrives in the [`FrameReport::picks`](crate::FrameReport::picks) of a
    /// later frame, usually within [`frames in flight`](RendererDescriptor::frames_in_flight) + 1
    /// frames, without the pipeline ever waiting. Thousands of picks all over a large target may
    /// take a few frames more: what is too much for one frame is read in the next. A pixel outside every view, a target that
    /// does not render, or a view whose features draw no ids answer `object: None`.
    ///
    /// ```
    /// use pragma_renderer_core::{FrameInput, RenderTarget, Renderer, RendererDescriptor, SurfaceDesc};
    /// use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
    /// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
    ///
    /// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
    /// let window = renderer.add_offscreen_surface(&SurfaceDesc { width: 8, height: 8, ..SurfaceDesc::default() })?;
    /// let request = renderer.pick(RenderTarget::Surface(window), 3, 4);
    /// let pool = ThreadPool::new(PoolConfig::default().with_workers(1))?;
    /// let report = renderer.render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))?;
    /// // No views: answered at once, with no object.
    /// assert_eq!(report.picks[0].request, request);
    /// assert_eq!(report.picks[0].object, None);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn pick(&mut self, target: RenderTarget, x: u32, y: u32) -> PickRequest {
        let request = PickRequest(self.next_pick);
        self.next_pick = self.next_pick.wrapping_add(1);
        if self.picks.try_reserve(1).is_ok() {
            self.picks.push(QueuedPick {
                request,
                target,
                x,
                y,
            });
        }
        request
    }

    /// Picks asked and not answered yet (queued or being read back).
    #[must_use]
    pub fn pending_picks(&self) -> usize {
        let single = |read: &InFlightPicks| read.picks.iter().filter(|p| p.part.is_none()).count();
        let read = self.in_flight.iter().map(single);
        let queued = self.picks.len().saturating_add(self.joined.len());
        read.fold(queued, usize::saturating_add)
    }

    /// Queue the next submitted frame's HDR scene for a frame-local view index.
    /// Call [`Self::poll_capture`] on subsequent frames. Only one request may be outstanding.
    ///
    /// # Errors
    /// Returns an error if the previous request has not been consumed.
    ///
    /// ```
    /// use pragma_renderer_core::{Renderer,RendererDescriptor,ViewIndex};
    /// use pragma_renderer_core::pragma_rhi::{Instance,InstanceDescriptor};
    /// let adapter=Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let mut renderer=Renderer::new(&adapter,&RendererDescriptor::default(),Vec::new())?;
    /// renderer.capture(ViewIndex(0))?;
    /// assert!(renderer.poll_capture().is_none());
    /// # Ok::<(),Box<dyn std::error::Error>>(())
    /// ```
    pub fn capture(&mut self, view: ViewIndex) -> Result<(), RenderError> {
        if self.captured.is_some() {
            return Err(RenderError::invalid("capture", "request pending"));
        }
        self.captured = Some(Capture::Queued(view));
        Ok(())
    }

    /// Take the completed HDR image without waiting. Returns `None` while idle or pending,
    /// and an error for an absent view, an oversized image or a failed transfer.
    pub fn poll_capture(&mut self) -> Option<Result<HdrImage, RenderError>> {
        let result = match self.captured.as_mut()? {
            Capture::Queued(_) => return None,
            Capture::Failed(_) => {
                if let Some(Capture::Failed(err)) = self.captured.take() {
                    return Some(Err(err));
                } else {
                    return None;
                }
            }
            Capture::Reading {
                size,
                frame,
                pre_exposure,
                readback,
            } => self
                .device
                .poll_readback(readback)?
                .map(|mut pixels| {
                    to_nits(&mut pixels, *pre_exposure);
                    HdrImage {
                        width: size.0,
                        height: size.1,
                        frame: *frame,
                        pixels,
                    }
                })
                .map_err(RenderError::from),
        };
        self.captured = None;
        Some(result)
    }

    /// Asks for the finished picture of a surface, a window or an offscreen one: with the tone curve, with all
    /// views and with the UI, as the next frame shows it. [`Self::poll_screenshot`] gives it some frames later;
    /// no frame waits for it. One request at a time (DECISIONS.md #189).
    ///
    /// In the frame of the request a window's picture takes a way through a texture, with one draw more: the
    /// window itself need not allow copies. The first request makes the pipeline for that. A frame that does not
    /// show the surface, as while the window is minimized, leaves the request for the next one.
    ///
    /// # Errors
    ///
    /// [`RenderError::UnknownSurface`]; [`RenderError::Invalid`] while another request is there, for a surface
    /// whose texels have not four channels of 8 bits, and for one of more than 7680 by 4320 pixels; what making
    /// the pipeline returns.
    ///
    /// ```
    /// use pragma_renderer_core::{FrameInput, Renderer, RendererDescriptor, SurfaceDesc};
    /// use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
    /// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
    ///
    /// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
    /// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
    /// let desc = SurfaceDesc { width: 4, height: 2, ..SurfaceDesc::default() };
    /// let surface = renderer.add_offscreen_surface(&desc)?;
    /// let pool = ThreadPool::new(PoolConfig::default().with_workers(1))?;
    /// renderer.screenshot(surface)?;
    /// let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    /// let picture = loop {
    ///     renderer.render(&pool, &input)?;
    ///     input = input.next(1.0 / 60.0);
    ///     if let Some(picture) = renderer.poll_screenshot() {
    ///         break picture?;
    ///     }
    /// };
    /// assert_eq!((picture.width, picture.height, picture.frame), (4, 2, 0));
    /// assert_eq!(&picture.pixels[..4], &[0, 0, 0, 255]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn screenshot(&mut self, surface: SurfaceId) -> Result<(), RenderError> {
        if self.screenshot.is_some() {
            return Err(RenderError::invalid("screenshot", "request pending"));
        }
        let entry = self
            .surfaces
            .get(surface)
            .ok_or(RenderError::UnknownSurface(surface))?;
        let format = entry.config.format;
        if swapped(format).is_none() {
            return Err(RenderError::invalid(
                "screenshot",
                "the surface has not four channels of 8 bits",
            ));
        }
        if !small_enough(&entry.config) {
            return Err(RenderError::invalid(
                "screenshot",
                "more than 7680 by 4320 pixels",
            ));
        }
        if matches!(entry.presenter, Presenter::Window(_)) {
            let show = match self.show {
                Some(show) => show,
                None => *self.show.insert(Show::new(&mut self.device)?),
            };
            if show.of(format).is_none() {
                let pipeline = show.pipeline(
                    &mut self.device,
                    &self.shaders,
                    &mut self.pipelines.modules,
                    format,
                )?;
                let old = self
                    .show
                    .as_mut()
                    .and_then(|show| show.made.replace((format, pipeline)));
                if let Some((_, old)) = old {
                    self.device.destroy_render_pipeline(old)?;
                }
            }
        }
        self.screenshot = Some(Shot::Queued(surface));
        Ok(())
    }

    /// Takes the finished screenshot without waiting: `None` while none was asked for or it is on its way. An
    /// error when the surface is gone or has become too large, for a lost device and for a failed transfer.
    pub fn poll_screenshot(&mut self) -> Option<Result<Screenshot, RenderError>> {
        let result = match self.screenshot.as_mut()? {
            Shot::Queued(surface) if self.surfaces.get(*surface).is_none() => {
                Err(RenderError::UnknownSurface(*surface))
            }
            Shot::Queued(_) => return None,
            Shot::Failed(error) => Err(error.clone()),
            Shot::Reading {
                size: (width, height),
                frame,
                swap,
                readback,
            } => match self.device.poll_readback(readback)? {
                Ok(mut pixels) => {
                    if *swap {
                        for [first, _, third, _] in pixels.as_chunks_mut::<4>().0 {
                            std::mem::swap(first, third);
                        }
                    }
                    Ok(Screenshot {
                        width: *width,
                        height: *height,
                        frame: *frame,
                        pixels,
                    })
                }
                Err(error) => Err(error.into()),
            },
        };
        self.screenshot = None;
        Some(result)
    }

    /// Copies the picture that was asked for, once its frame is submitted.
    fn start_screenshot(
        &mut self,
        plan: &PickPlan,
        physical: &[Option<Texture>],
        input: &FrameInput,
        acquired: &[(SurfaceId, TextureView)],
    ) {
        let Some(Shot::Queued(surface)) = self.screenshot else {
            return;
        };
        let Some(entry) = self.surfaces.get(surface) else {
            return;
        };
        if !acquired.iter().any(|(id, _)| *id == surface) {
            return;
        }
        let config = entry.config;
        let texture = match (plan.shown, &entry.presenter) {
            (Some(at), _) => physical.get(at as usize).copied().flatten(),
            (None, Presenter::Offscreen(offscreen)) => offscreen.as_ref().map(|o| o.texture),
            // Its format is another one since the request.
            (None, Presenter::Window(_)) => None,
        };
        let size = Extent3d {
            width: config.width,
            height: config.height,
            depth_or_array_layers: 1,
        };
        let read = match (texture, swapped(config.format)) {
            (Some(texture), Some(swap)) if small_enough(&config) => self
                .device
                .read_texture_async(TexelCopyTextureInfo::new(texture), size)
                .map(|readback| Shot::Reading {
                    size: (config.width, config.height),
                    frame: input.frame(),
                    swap,
                    readback,
                })
                .map_err(RenderError::from),
            _ => Err(RenderError::invalid(
                "screenshot",
                "the surface has changed since the request",
            )),
        };
        self.screenshot = Some(read.unwrap_or_else(Shot::Failed));
    }

    /// The texels of a render texture as the last frame that rendered it left them: rows of
    /// [`RENDER_TEXTURE_FORMAT`] texels (RGBA, sRGB-encoded), top row first, tightly packed.
    /// Waits for the GPU (a blocking readback for tools, tests and screenshots).
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`] for a texture that is not a render texture with a size;
    /// [`RenderError::Rhi`] when the readback fails.
    pub fn read_render_texture(&mut self, texture: TextureId) -> Result<Vec<u8>, RenderError> {
        let gpu = *self
            .assets
            .render_texture(texture)
            .ok_or(RenderError::invalid(
                "read_render_texture",
                "not a render texture with a size",
            ))?;
        let size = Extent3d {
            width: gpu.width,
            height: gpu.height,
            depth_or_array_layers: 1,
        };
        Ok(self
            .device
            .read_texture(TexelCopyTextureInfo::new(gpu.texture), size)?)
    }

    /// Starts the readbacks of this frame's picks (after its submission) and answers the ones
    /// with nothing to read. Picks close to each other share a readback, and what exceeds
    /// [`MAX_PICK_READS`] waits for a later frame: every readback is a memory allocation of its
    /// own, and a device has few of them for everything.
    fn start_picks(
        &mut self,
        plan: &PickPlan,
        physical: &[Option<Texture>],
        input: &FrameInput,
        report: &mut FrameReport,
    ) {
        self.picks.clear();
        if plan.assigned.is_empty() {
            return;
        }
        let mut reads = Vec::new();
        if reads.try_reserve(plan.assigned.len()).is_err() {
            let same = |(a, _): &(QueuedPick, _), (b, _): &(QueuedPick, _)| a.request == b.request;
            let picks = plan.assigned.chunk_by(same).filter_map(|p| p.first());
            let none = picks.map(|(pick, _)| unanswered(*pick, input.frame()));
            report.picks.extend(none);
            return;
        }
        // The views of a pick stand together, the uppermost first.
        for asked in plan
            .assigned
            .chunk_by(|(a, _), (b, _)| a.request == b.request)
        {
            let Some((pick, _)) = asked.first().copied() else {
                continue;
            };
            let begin = reads.len();
            for (_, view) in asked {
                let Some(read) = plan.views.iter().find(|read| Some(read.view) == *view) else {
                    continue;
                };
                reads.push(TexelRead {
                    pick,
                    part: u32::try_from(reads.len().saturating_sub(begin)).ok(),
                    texture: read.texture,
                    x: pick.x.saturating_sub(read.origin.0),
                    y: pick.y.saturating_sub(read.origin.1),
                });
            }
            let left = reads.len().saturating_sub(begin);
            if left == 0 {
                report.picks.push(unanswered(pick, input.frame()));
            } else if left == 1 {
                if let Some(read) = reads.last_mut() {
                    read.part = None;
                }
            } else if self.joined.try_reserve(1).is_ok() {
                self.joined.push(Joined {
                    pick,
                    left: u32::try_from(left).unwrap_or(u32::MAX),
                    best: None,
                    again: false,
                });
            } else {
                reads.truncate(begin);
                report.picks.push(unanswered(pick, input.frame()));
            }
        }
        reads.sort_unstable_by_key(|read| (read.tile(), read.pick.request));
        let mut tiles: Vec<&[TexelRead]> = reads.chunk_by(|a, b| a.tile() == b.tile()).collect();
        // The oldest first, so that none waits for ever.
        tiles.sort_unstable_by_key(|tile| tile.first().map(|read| read.pick.request));
        for tile in tiles {
            let left = tile.iter().fold((u32::MAX, u32::MAX), |(x, y), read| {
                (x.min(read.x), y.min(read.y))
            });
            let right = tile
                .iter()
                .fold((0, 0), |(x, y), read| (x.max(read.x), y.max(read.y)));
            let width = right.0.saturating_sub(left.0).saturating_add(1);
            let height = right.1.saturating_sub(left.1).saturating_add(1);
            let source = tile
                .first()
                .and_then(|read| physical.get(read.texture as usize).copied().flatten());
            let mut picks = smallvec::SmallVec::<[InFlightTexel; 1]>::new();
            let room =
                picks.try_reserve(tile.len()).is_ok() && self.in_flight.try_reserve(1).is_ok();
            let full = self.in_flight.len() >= MAX_PICK_READS;
            let started = source.filter(|_| room && !full).map(|texture| {
                self.device.read_texture_async(
                    TexelCopyTextureInfo {
                        origin: Origin3d {
                            x: left.0,
                            y: left.1,
                            z: 0,
                        },
                        ..TexelCopyTextureInfo::new(texture)
                    },
                    Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                )
            });
            let waits = match started {
                Some(Ok(readback)) => {
                    picks.extend(tile.iter().map(|read| {
                        let row = read.y.saturating_sub(left.1).saturating_mul(width);
                        InFlightTexel {
                            pick: read.pick,
                            part: read.part,
                            texel: row.saturating_add(read.x.saturating_sub(left.0)),
                        }
                    }));
                    self.in_flight.push(InFlightPicks {
                        picks,
                        frame: input.frame(),
                        counter: self.frames,
                        readback,
                    });
                    continue;
                }
                // The device has no more allocations for reads: once some of these are done.
                Some(Err(RhiError::LimitExceeded { .. })) => !self.in_flight.is_empty(),
                Some(Err(_)) => false,
                None => source.is_some() && full,
            };
            for read in tile {
                let read_back = if waits {
                    PickRead::Later
                } else {
                    PickRead::Found(None)
                };
                self.settle_pick((read.pick, read.part), read_back, input.frame(), report);
            }
        }
        self.picks.sort_unstable_by_key(|pick| pick.request);
    }

    /// Takes one read of a pick, and answers the pick with the last one.
    fn settle_pick(
        &mut self,
        (pick, part): (QueuedPick, Option<u32>),
        read: PickRead,
        frame: u64,
        report: &mut FrameReport,
    ) {
        let read = match part {
            None => read,
            Some(part) => {
                let same = |joined: &Joined| joined.pick.request == pick.request;
                let Some(at) = self.joined.iter().position(same) else {
                    return;
                };
                let Some(joined) = self.joined.get_mut(at) else {
                    return;
                };
                match read {
                    PickRead::Later => joined.again = true,
                    PickRead::Found(Some(object))
                        if joined.best.is_none_or(|(best, _)| part < best) =>
                    {
                        joined.best = Some((part, object));
                    }
                    PickRead::Found(_) => {}
                }
                joined.left = joined.left.saturating_sub(1);
                if joined.left > 0 {
                    return;
                }
                let joined = self.joined.swap_remove(at);
                if joined.again {
                    PickRead::Later
                } else {
                    PickRead::Found(joined.best.map(|(_, object)| object))
                }
            }
        };
        match read {
            PickRead::Later if self.picks.try_reserve(1).is_ok() => self.picks.push(pick),
            PickRead::Later => report.picks.push(unanswered(pick, frame)),
            PickRead::Found(object) => report.picks.push(PickResult {
                object,
                ..unanswered(pick, frame)
            }),
        }
    }

    /// Answers the picks whose readback completed.
    fn poll_picks(&mut self, report: &mut FrameReport) {
        let mut index = 0;
        while let Some(in_flight) = self.in_flight.get_mut(index) {
            let Some(result) = self.device.poll_readback(&mut in_flight.readback) else {
                index = index.saturating_add(1);
                continue;
            };
            let texels = result.unwrap_or_default();
            let texels = texels.as_chunks::<4>().0;
            let in_flight = self.in_flight.remove(index);
            for InFlightTexel { pick, part, texel } in in_flight.picks {
                let object = texels.get(texel as usize).and_then(|texel| {
                    self.objects
                        .resolve(in_flight.counter, u32::from_le_bytes(*texel))
                });
                let found = PickRead::Found(object);
                self.settle_pick((pick, part), found, in_flight.frame, report);
            }
        }
    }

    /// Renders one frame: extract → prepare → graph → record → submit → present → report.
    ///
    /// Surface errors skip a surface (`FrameOutcome::Skipped`), never fail the frame; an
    /// optional feature's failure quarantines it. `pool` is the engine's; independent passes record on it in parallel.
    ///
    /// # Errors
    ///
    /// One of which [`RenderError::is_device_lost`] says so after a device loss, also when the GPU hangs,
    /// [`RenderError::Feature`] when an essential feature fails, other device errors.
    pub fn render(
        &mut self,
        pool: &ThreadPool,
        input: &FrameInput,
    ) -> Result<FrameReport, RenderError> {
        let mut report = FrameReport::new(input.frame());
        self.render_into(pool, input, &mut report)?;
        Ok(report)
    }

    /// Renders the next frame using the storage of a previous report.
    /// The report is cleared on entry and may be incomplete on error.
    ///
    /// # Errors
    /// The same errors as [`Self::render`].
    ///
    /// ```
    /// # use pragma_renderer_core::{Renderer, FrameInput, RenderError,pragma_rhi::pragma_core::jobs::ThreadPool};
    /// # fn frames(renderer:&mut Renderer,pool:&ThreadPool)->Result<(),RenderError>{
    /// let input=FrameInput::fixed(0,0.016);
    /// let mut report=renderer.render(pool,&input)?;
    /// renderer.render_into(pool,&input.next(0.016),&mut report)?;
    /// assert_eq!(report.frame,1);
    /// # Ok(()) }
    /// ```
    pub fn render_into(
        &mut self,
        pool: &ThreadPool,
        input: &FrameInput,
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        let _frame = Scope::new(&self.sink, "frame");
        let drawn = match self.render_frame(pool, input, report) {
            Err(error) if error.loses_uploads() => self.skip_lost(error, report),
            drawn => drawn,
        };
        report.lacks_feature = self.features.iter().any(|slot| {
            let error = slot.quarantine.as_ref();
            error.is_some_and(RenderError::is_out_of_memory)
        });
        let refused = match &drawn {
            Ok(()) => report.was_refused(),
            Err(error) => error.is_out_of_memory(),
        };
        // Until the pipelines are there that make a scene smaller, it is drawn with all pixels and takes more than the
        // settings will.
        let settled = self.pipelines.runtime.waiting() == 0;
        self.short = refused && std::mem::replace(&mut self.tried, true) && settled;
        self.insisted &= refused;
        if !refused || self.short {
            // A feature that had too little for its cache alone goes on without it.
            return drawn;
        }
        // Perhaps what was there before had the memory.
        self.make_room = true;
        report.makes_room = true;
        if drawn.is_err() {
            report.outcome = FrameOutcome::Skipped(SkipReason::MakesRoom);
        }
        Ok(())
    }

    fn render_frame(
        &mut self,
        pool: &ThreadPool,
        input: &FrameInput,
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        report.reset(input.frame());
        if std::mem::take(&mut self.make_room) {
            self.make_room()?;
        }
        // Between the frames the program has the device.
        self.mend(report)?;
        self.start_again()?;
        let mut capture = Fnv::new();
        capture.u64(input.frame());
        capture.u64(input.time().to_bits());
        capture.u32(input.delta().to_bits());
        if let Some(bits) = input.decisions() {
            capture.str("decisions");
            capture.u64(bits);
        }
        if let Some(scale) = input.resolution_scale() {
            capture.str("resolution");
            capture.u32(scale.steps().into());
        }
        self.pipelines.poll(
            &mut self.device,
            &mut self.shaders,
            report,
            self.recording.as_mut(),
            self.replay.as_ref(),
        )?;
        self.pipelines.runtime.poll(
            &mut self.device,
            report,
            self.recording.as_mut(),
            self.replay.as_ref(),
        )?;
        self.pipelines.watch(input.delta(), report);
        report.settings = match &self.coming {
            Some((settings, true)) => {
                // While they still wait: a device that is lost here must not take them with it.
                if self.crowds(settings) {
                    self.make_room()?;
                }
                let next = self.next.take().map(|next| (next, false));
                if let Some((settings, _)) = std::mem::replace(&mut self.coming, next) {
                    self.settings = settings;
                    self.unread = true;
                    (self.tried, self.insisted) = (false, false);
                }
                crate::SettingsState::Changed
            }
            Some(_) => crate::SettingsState::Waiting,
            None => crate::SettingsState::Current,
        };
        let frame = {
            // Blocks until the oldest frame on its way is done.
            let _wait = Scope::new(&self.sink, "wait");
            self.device.begin_frame()?
        };
        self.frames = self.frames.wrapping_add(1);
        if std::mem::take(&mut self.budget_warning) {
            report.warn(RenderWarning::BudgetReduced {
                requested: self.requested,
                enabled: self.budget,
            });
        }
        if std::mem::take(&mut self.unmeasured) {
            report.warn(RenderWarning::Feature {
                feature: "output",
                message: "automatic exposure needs a feature that measures the light, as `Develop` of pragma_renderer_post: the middle of its range is shown".to_owned(),
            });
        }
        if !self.reduced_limits.is_empty() {
            report.warn(RenderWarning::LimitsReduced {
                limits: std::mem::take(&mut self.reduced_limits),
            });
        }
        self.poll_picks(report);
        let mut acquired = std::mem::take(&mut self.acquired);
        let result = self.frame(pool, frame, input, report, &mut capture, &mut acquired);
        if result.is_err() {
            for (id, _) in &acquired {
                if let Some(SurfaceEntry {
                    presenter: Presenter::Window(surface),
                    ..
                }) = self.surfaces.get_mut(*id)
                {
                    let _ = self.device.discard_frame(surface);
                }
            }
        }
        acquired.clear();
        self.acquired = acquired;
        let ended = self.device.end_frame();
        result?;
        ended?;
        let _report = Scope::new(&self.sink, "report");
        for slot in &self.features {
            if slot.quarantine.is_some() && !report.quarantined.contains(&slot.name) {
                report.quarantined.push(slot.name);
            }
        }
        report.capture_hash = capture.finish();
        if let Some(record) = &mut self.recording {
            record
                .events
                .extend(self.targets.iter().filter_map(|t| match t.target {
                    // As the frame was prepared: acquiring may have found another size.
                    RenderTarget::Surface(id) => {
                        Some(crate::ReplayEvent::Surface(id, t.width, t.height))
                    }
                    RenderTarget::Texture(_) => None,
                }));
            if let Err(error) = record.finish(*input, report) {
                let frames = record.frames().len();
                self.recorded = self.recording.take();
                report.warn(RenderWarning::RecordingEnded { frames, error });
            }
        }
        Ok(())
    }

    fn frame(
        &mut self,
        pool: &ThreadPool,
        frame: FrameInfo,
        input: &FrameInput,
        report: &mut FrameReport,
        capture: &mut Fnv,
        acquired: &mut Vec<(SurfaceId, TextureView)>,
    ) -> Result<(), RenderError> {
        {
            let _stage = Scope::new(&self.sink, "extract");
            self.extract(input, report, capture)?;
        }
        {
            let _stage = Scope::new(&self.sink, "prepare");
            self.prepare(pool, frame, input, report, capture)?;
        }
        {
            let _stage = Scope::new(&self.sink, "acquire");
            self.acquire(report, acquired)?;
        }
        let textures = self
            .views
            .iter()
            .any(|view| matches!(view.target(), RenderTarget::Texture(_)) && !view.is_capture());
        if acquired.is_empty() && !textures {
            if self.surfaces.is_empty() {
                report.outcome = FrameOutcome::Skipped(SkipReason::NoSurface);
            }
            // Nothing renders: every queued pick finds no object.
            for pick in self.picks.drain(..) {
                report.picks.push(unanswered(pick, input.frame()));
            }
            return Ok(());
        }
        // Build and compile; a failing optional feature is quarantined and the graph rebuilt
        // without it.
        let graph_scope = Scope::new(&self.sink, "graph");
        let mut attempts = self.features.len().saturating_add(1);
        let (mut compiled, plan) = loop {
            match self.build_graph(acquired)? {
                Ok(built) => break built,
                Err(failure) => {
                    self.fail_feature(failure, report)?;
                    attempts = attempts.saturating_sub(1);
                    if attempts == 0 {
                        return Err(RenderError::invalid(
                            "render graph",
                            "no feature set compiles",
                        ));
                    }
                }
            }
        };
        let graph = &compiled.graph;
        report.counters.graph_cache_hit = compiled.hit;
        report.counters.passes = u32::try_from(graph.order_indices().len()).unwrap_or(u32::MAX);
        report.counters.culled_passes = u32::try_from(graph.culled().count()).unwrap_or(u32::MAX);
        for label in compiled.commands.recordings() {
            // A screenshot changes nothing in what the frame shows: a replay knows nothing of it.
            if label.starts_with("surface") && SHOT_PASSES.iter().any(|end| label.ends_with(end)) {
                continue;
            }
            if let Some(r) = &mut self.recording {
                r.events.push(crate::ReplayEvent::Pass(label.to_owned()));
            }
            capture.str(label);
        }
        drop(graph_scope);
        let recording = Scope::new(&self.sink, "record");
        match self.record(pool, frame, input, &mut compiled, &mut report.counters)? {
            Ok(()) => {}
            Err(failure) => {
                self.fail_feature(failure, report)?;
                return self.skip_acquired(acquired, report, SkipReason::FeatureFailed);
            }
        };
        drop(recording);
        let _submit = Scope::new(&self.sink, "submit");
        for pass in &mut compiled.graph.builder.passes {
            pass.recorder = Recorder::None;
        }
        self.check_uploads(report)?;
        let mut submitted = self.device.submit_ref(&compiled.recorded).map(drop);
        if let Err(error) = &submitted
            && matches!(error, RhiError::UploadsDiscarded { .. })
        {
            // The commands did not run and are as good as before.
            self.assets
                .mend_after(&mut self.device, &error.clone().into())?;
            self.check_uploads(report)?;
            submitted = self.device.submit_ref(&compiled.recorded).map(drop);
        }
        let graph = &compiled.graph;
        let physical = &compiled.physical;
        if let Err(error) = submitted {
            let failure = match &error {
                RhiError::InvalidCommand {
                    label: Some(label), ..
                } => graph
                    .builder
                    .passes
                    .iter()
                    .find(|pass| pass_label(pass) == *label)
                    .and_then(|pass| pass.feature)
                    .map(|feature| FeatureFailure {
                        feature,
                        pass: Some(label.clone()),
                        error: RenderError::Rhi(error.clone()),
                    }),
                _ => None,
            };
            match failure {
                Some(failure) => {
                    self.fail_feature(failure, report)?;
                    return self.skip_acquired(acquired, report, SkipReason::FeatureFailed);
                }
                None => return Err(error.into()),
            }
        }
        self.submitted = self.submitted.wrapping_add(1);
        self.assets.mend(&mut self.device)?;
        self.lost_frames = 0;
        self.history.clear();
        self.history.extend(graph.builder.submitted_histories());
        if matches!(self.captured, Some(Capture::Queued(_))) {
            self.captured = Some(
                match plan.capture.and_then(|(id, w, h, pre)| {
                    Some((physical.get(id as usize).copied().flatten()?, w, h, pre))
                }) {
                    None => Capture::Failed(RenderError::invalid(
                        "capture",
                        "missing scene or more than 16 megapixels",
                    )),
                    Some((texture, w, h, pre)) => match self.device.read_texture_async(
                        TexelCopyTextureInfo::new(texture),
                        Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    ) {
                        Ok(readback) => Capture::Reading {
                            size: (w, h),
                            frame: input.frame(),
                            pre_exposure: pre,
                            readback,
                        },
                        Err(err) => Capture::Failed(err.into()),
                    },
                },
            );
        }
        self.start_screenshot(&plan, physical, input, acquired);
        self.start_picks(&plan, physical, input, report);
        if self.plans.len() >= 8 {
            self.plans.remove(0);
        }
        self.plans.push(compiled);
        for (id, _) in acquired.drain(..) {
            let Some(entry) = self.surfaces.get_mut(id) else {
                continue;
            };
            let presented = match &mut entry.presenter {
                Presenter::Window(surface) => {
                    // Blocks with some drivers while the display has a picture that waits.
                    let _present = Scope::new(&self.sink, "present");
                    self.device.present(surface)
                }
                Presenter::Offscreen(_) => Ok(()),
            };
            let outcome = match presented {
                Ok(()) => FrameOutcome::Presented,
                Err(RhiError::Surface(error)) => {
                    entry.dirty = true;
                    FrameOutcome::Skipped(skip_reason(error))
                }
                Err(error) => return Err(error.into()),
            };
            report.surfaces.push(SurfaceOutcome {
                surface: id,
                outcome,
            });
            if outcome == FrameOutcome::Presented {
                report.outcome = FrameOutcome::Presented;
            }
        }
        self.evict();
        Ok(())
    }

    fn skip_acquired(
        &mut self,
        acquired: &mut Vec<(SurfaceId, TextureView)>,
        report: &mut FrameReport,
        reason: SkipReason,
    ) -> Result<(), RenderError> {
        for (id, _) in acquired.drain(..) {
            if let Some(SurfaceEntry {
                presenter: Presenter::Window(surface),
                ..
            }) = self.surfaces.get_mut(id)
            {
                self.device.discard_frame(surface)?;
            }
            report.surfaces.push(SurfaceOutcome {
                surface: id,
                outcome: FrameOutcome::Skipped(reason),
            });
        }
        report.outcome = FrameOutcome::Skipped(reason);
        Ok(())
    }

    /// [`Uploads::sends`](crate::uploads::Uploads::sends) if something was uploaded since there were `before` bytes, or
    /// may have been.
    fn uploads_since(&mut self, before: u64) -> Option<u64> {
        let uploads = &mut self.assets.uploads;
        uploads.look(&self.device);
        (crate::uploads::total(&self.device) != before).then_some(uploads.sends())
    }

    /// Uploads the assets again that are lost, and notes which features have to start again. Whether there are some.
    fn mend(&mut self, report: &mut FrameReport) -> Result<Option<u64>, RenderError> {
        self.assets.mend(&mut self.device)?;
        let Some(lost) = self.assets.uploads.take_lost() else {
            return Ok(None);
        };
        let bytes = lost.bytes;
        report.warn(RenderWarning::UploadsLost { bytes });
        let mut any = false;
        for slot in &mut self.features {
            if slot.uploads.is_some_and(|sends| lost.has(sends)) {
                (slot.again, slot.uploads) = (true, None);
                any = true;
            }
        }
        Ok(any.then_some(bytes))
    }

    /// Whether the frame has all that was uploaded for it. If not, it is not drawn.
    fn check_uploads(&mut self, report: &mut FrameReport) -> Result<(), RenderError> {
        match self.mend(report)? {
            Some(bytes) => Err(RenderError::UploadsLost { bytes }),
            None => Ok(()),
        }
    }

    /// Has the features make their things again whose uploads were lost.
    fn start_again(&mut self) -> Result<(), RenderError> {
        for index in 0..self.features.len() {
            let Some(slot) = self.features.get_mut(index).filter(|slot| slot.again) else {
                continue;
            };
            let (name, criticality) = (slot.name, slot.criticality);
            // Out of the frame until it is there, whatever goes wrong.
            slot.ready = false;
            let before = slot.quarantine.take();
            slot.quarantine = Some(RenderError::invalid("uploads", "were lost"));
            let made = self.retry_feature(name).map(drop);
            let Some(slot) = self.features.get_mut(index) else {
                continue;
            };
            match made {
                Ok(()) => (slot.again, slot.quarantine) = (false, before),
                Err(error) if error.loses_uploads() || error.is_device_lost() => {
                    slot.quarantine = before;
                    return Err(error);
                }
                Err(error) if criticality == Criticality::Essential => {
                    slot.quarantine = before;
                    return Err(RenderError::Feature {
                        feature: name,
                        pass: None,
                        source: Box::new(error),
                    });
                }
                Err(error) => (slot.again, slot.quarantine) = (false, Some(error)),
            }
        }
        Ok(())
    }

    /// The end of a frame whose uploads were lost: the next one has them again. Not without end, if that goes on.
    fn skip_lost(
        &mut self,
        error: RenderError,
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        self.assets.mend_after(&mut self.device, &error)?;
        self.mend(report)?;
        self.make_room |= error.is_out_of_memory();
        self.lost_frames = self.lost_frames.saturating_add(1);
        if self.lost_frames > MAX_LOST_FRAMES {
            return Err(error);
        }
        report.outcome = FrameOutcome::Skipped(SkipReason::UploadsLost);
        Ok(())
    }

    /// Quarantines an optional feature, or fails the frame for an essential one.
    fn fail_feature(
        &mut self,
        failure: FeatureFailure,
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        let Some(slot) = self.features.get_mut(failure.feature) else {
            return Err(failure.error);
        };
        if failure.error.loses_uploads() {
            // Those of anybody, so it is not its fault. But what it was at is half done.
            slot.again = true;
            return Err(failure.error);
        }
        if slot.criticality == Criticality::Essential || failure.error.is_device_lost() {
            return Err(RenderError::Feature {
                feature: slot.name,
                pass: failure.pass,
                source: Box::new(failure.error),
            });
        }
        report.warn(RenderWarning::FeatureQuarantined {
            feature: slot.name,
            error: failure.error.clone(),
        });
        // What a panic left behind may be anything.
        slot.ready &= !matches!(failure.error, RenderError::Panic { .. });
        slot.quarantine = Some(failure.error);
        slot.deaf = false;
        Ok(())
    }

    /// Stage 1: asset commands, then every feature's commands.
    fn extract(
        &mut self,
        input: &FrameInput,
        report: &mut FrameReport,
        capture: &mut Fnv,
    ) -> Result<(), RenderError> {
        if self.pending_dropped > 0 {
            report.warn(RenderWarning::CommandsDropped {
                count: self.pending_dropped,
            });
            self.pending_dropped = 0;
        }
        let mut stats = ApplyStats {
            failures: std::mem::take(&mut self.assets.failures),
            ..ApplyStats::default()
        };
        let completed = self.assets.complete(
            input.ready_assets(),
            self.replay.is_some(),
            &mut self.device,
            &self.ids,
            &mut stats,
        );
        if completed.is_err() {
            self.keep(Vec::new(), stats);
            return completed;
        }
        if input.ready_assets() != 0 {
            capture.str("asset completions");
            capture.u64(input.ready_assets());
        }
        self.extract_spatial(report);
        let commands: Vec<AssetCommand> = self.pending.drain::<AssetCommand>().collect();
        let mut commands = commands.into_iter();
        while let Some(command) = commands.next() {
            let applied = self
                .assets
                .apply(&mut self.device, command, &self.ids, &mut stats);
            if applied.is_err() {
                self.keep(commands.collect(), stats);
                return applied;
            }
        }
        report.counters.upload_bytes = report
            .counters
            .upload_bytes
            .saturating_add(stats.upload_bytes);
        for request in self.assets.reload_requests() {
            report
                .reload
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            report.reload.push(request);
        }
        report.asset_hash = stats.capture.finish();
        capture.u64(report.asset_hash);
        if stats.stale > 0 {
            report.warn(RenderWarning::StaleId {
                kind: "asset",
                count: stats.stale,
            });
        }
        for (kind, error) in stats.failures {
            report.warn(RenderWarning::AssetFailed { kind, error });
        }
        for index in 0..self.features.len() {
            let Some(slot) = self.features.get_mut(index) else {
                continue;
            };
            // A quarantined one too: it draws nothing, but what is in it is up to date when it comes back, and
            // what was too much for it can be taken away (DECISIONS.md #245).
            let active = slot.quarantine.is_none();
            let result = {
                let mut cx = ExtractContext {
                    active,
                    queues: &mut self.pending,
                    ids: &self.ids,
                    assets: &self.assets,
                    report,
                    capture,
                    table: &mut self.table,
                    feature: slot.name,
                };
                let _feature = Scope::new(&self.sink, slot.name);
                let feature = &mut slot.feature;
                guarded(|| feature.extract(&mut cx))
            };
            if !active {
                match result {
                    Ok(()) => {}
                    Err(error) if error.is_device_lost() => return Err(error),
                    Err(_) if slot.deaf => {}
                    Err(error) => {
                        slot.deaf = true;
                        report.warn(RenderWarning::Feature {
                            feature: slot.name,
                            message: format!(
                                "while it is quarantined, changes of its content are lost: {error}"
                            ),
                        });
                    }
                }
            } else if let Err(error) = result {
                self.fail_feature(
                    FeatureFailure {
                        feature: index,
                        pass: None,
                        error,
                    },
                    report,
                )?;
            }
        }
        // Commands of types that no feature drains are dropped, not kept forever.
        let undrained = self.pending.clear();
        if undrained > 0 {
            report.warn(RenderWarning::CommandsDropped { count: undrained });
        }
        Ok(())
    }

    /// The frame ends in the middle of the asset commands: the one that failed with the device and those after it wait
    /// for the next frame, on another device or on this one, and so does what is to be reported.
    fn keep(&mut self, rest: Vec<AssetCommand>, stats: ApplyStats) {
        let mut commands: Vec<_> = self.assets.take_undone().into_iter().collect();
        commands.extend(rest);
        let count = commands.len();
        if !commands.is_empty() && !self.pending.put_back(commands) {
            self.pending_dropped = self.pending_dropped.saturating_add(count);
        }
        self.assets.failures = stats.failures;
    }

    /// The commands of spatial frames, before the features place objects in them.
    fn extract_spatial(&mut self, report: &mut FrameReport) {
        self.spatial.trim_log();
        let (mut stale, mut bad, mut any) = (0u32, None::<(u32, RenderError)>, false);
        for command in self.pending.drain::<SpatialCommand>() {
            any = true;
            match command {
                SpatialCommand::Set(id, _) if !self.spatial.admits(id) => {
                    stale = stale.saturating_add(1);
                }
                SpatialCommand::Set(id, frame) => {
                    if let Err(error) = self.spatial.set(id, frame) {
                        let (count, _) = bad.get_or_insert((0, error));
                        *count = count.saturating_add(1);
                    }
                }
                SpatialCommand::Remove(id) => {
                    if self.spatial.remove(id) {
                        self.ids.release(id);
                    } else {
                        stale = stale.saturating_add(1);
                    }
                }
            }
        }
        if any {
            self.spatial.settle();
        }
        if stale > 0 {
            report.warn(RenderWarning::StaleId {
                kind: "spatial frame",
                count: stale,
            });
        }
        if let Some((count, error)) = bad {
            report.warn(RenderWarning::ContentSkipped {
                kind: "spatial frame",
                count,
                error,
            });
        }
    }

    /// Every view's table of cells and its uniform, into the ring.
    fn write_views(
        &mut self,
        input: &FrameInput,
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        self.view_offsets.clear();
        let mut dropped = None::<(u32, RenderError)>;
        for view in &mut self.views {
            let cells = self.view_cells.of(view.index());
            let size = u32::try_from(cells.len().saturating_mul(CELL_BYTES)).unwrap_or(u32::MAX);
            let table = match self.ring.alloc(size, RingUse::Table) {
                Ok((alloc, bytes)) => {
                    self.spatial.write_table(view, cells, bytes);
                    // In elements of 16 bytes.
                    alloc.offset / 16
                }
                Err(error) => {
                    view.dropped = true;
                    let (count, _) = dropped.get_or_insert((0, error));
                    *count = count.saturating_add(1);
                    0
                }
            };
            let single = view.with_samples(1);
            let bytes = view_uniform(&single, input, table);
            let own = self.ring.write(&bytes, RingUse::Uniform)?.offset;
            let scene = if view.apart() {
                let bytes = view_uniform(&single.internal(), input, table);
                self.ring.write(&bytes, RingUse::Uniform)?.offset
            } else {
                own
            };
            let samples = if view.samples() > 1 {
                let bytes = view_uniform(&view.internal(), input, table);
                self.ring.write(&bytes, RingUse::Uniform)?.offset
            } else {
                scene
            };
            self.view_offsets.push([own, scene, samples]);
        }
        if let Some((count, error)) = dropped {
            report.warn(RenderWarning::ContentSkipped {
                kind: "view",
                count,
                error,
            });
        }
        Ok(())
    }

    /// Uploads the changed objects; a grown buffer goes into every ring slot's groups.
    fn sync_objects(
        &mut self,
        report: &mut FrameReport,
        capture: &mut Fnv,
    ) -> Result<(), RenderError> {
        let done = self
            .residents
            .sync(&mut self.device, self.epoch, |at, bytes| {
                capture.u64(at);
                capture.bytes(bytes);
            })?;
        if let Some(old) = done.replaced {
            self.old_objects
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            self.old_objects.push(old);
        }
        for slot in &mut self.ring_slots {
            slot.use_objects(&mut self.device, &self.layouts, done.buffer)?;
        }
        // Also those of a frame in which a slot could not change over.
        let device = &mut self.device;
        self.old_objects.retain(|old| {
            let gone = device.destroy_buffer(*old);
            matches!(gone, Err(RhiError::ResourceInUse { .. }))
        });
        let counters = &mut report.counters;
        counters.upload_bytes = counters.upload_bytes.saturating_add(done.uploaded);
        Ok(())
    }

    /// Stage 2: features prepare, views are resolved, the ring goes to the GPU.
    fn prepare(
        &mut self,
        pool: &ThreadPool,
        frame: FrameInfo,
        input: &FrameInput,
        report: &mut FrameReport,
        capture: &mut Fnv,
    ) -> Result<(), RenderError> {
        self.ring.reset();
        self.view_cells.begin_frame();
        self.asks.clear();
        std::mem::swap(&mut self.views, &mut self.last_views);
        self.views.clear();
        self.targets.clear();
        self.objects.begin_frame(self.frames);
        for (id, gpu) in self.assets.render_textures() {
            self.targets.push(TargetInfo {
                target: RenderTarget::Texture(id),
                width: gpu.width,
                height: gpu.height,
                format: RENDER_TEXTURE_FORMAT,
            });
        }
        for (id, entry) in self.surfaces.iter() {
            self.targets.push(TargetInfo {
                target: RenderTarget::Surface(id),
                width: entry.config.width,
                height: entry.config.height,
                format: entry.config.format,
            });
        }
        let mut able = self.features.iter().filter(|f| f.quarantine.is_none());
        let smooths = able.any(|slot| slot.feature.smooths(crate::AntiAliasing::Temporal));
        let mut hold = false;
        for index in 0..self.features.len() {
            let Some(slot) = self.features.get_mut(index) else {
                continue;
            };
            if slot.quarantine.is_some() {
                continue;
            }
            let before = crate::uploads::total(&self.device);
            let result = {
                let mut cx = PrepareContext {
                    smooths,
                    told: &mut self.told_views,
                    last_views: &self.last_views,
                    pool,
                    picking: !self.picks.is_empty(),
                    sink: &self.sink,
                    recording: self.recording.as_mut(),
                    pipelines: &mut self.pipelines,
                    shaders: &self.shaders,
                    settings: &self.settings,
                    device: &mut self.device,
                    epoch: self.epoch,
                    submitted: self.submitted,
                    frame,
                    input,
                    assets: &self.assets,
                    layouts: &self.layouts,
                    ring: &mut self.ring,
                    table: &mut self.table,
                    views: &mut self.views,
                    targets: &self.targets,
                    objects: &mut self.objects,
                    residents: &mut self.residents,
                    spatial: &mut self.spatial,
                    view_cells: &mut self.view_cells,
                    report,
                    capture,
                    feature: slot.name,
                    asks: &mut self.asks,
                    finish: &mut self.finish,
                    any_module: self.output.plain.module,
                    executor: self.executor.as_ref(),
                    coming: self.coming.as_ref().map(|(settings, _)| settings),
                    hold: &mut hold,
                };
                let _feature = Scope::new(&self.sink, slot.name);
                let feature = &mut slot.feature;
                guarded(|| feature.prepare(&mut cx))
            };
            let since = self.uploads_since(before);
            if let Some(slot) = self.features.get_mut(index) {
                slot.uploads = since.or(slot.uploads);
            }
            if let Err(error) = result {
                self.fail_feature(
                    FeatureFailure {
                        feature: index,
                        pass: None,
                        error,
                    },
                    report,
                )?;
            }
        }
        self.check_uploads(report)?;
        if let Some((_, ready)) = &mut self.coming {
            let mut maker = crate::finish::Maker {
                device: &mut self.device,
                shaders: &self.shaders,
                layouts: &self.layouts,
                runtime: &mut self.pipelines.runtime,
                module: self.output.plain.module,
                report,
            };
            // What waits for memory may wait for ever: the new settings may have the room.
            *ready = !hold && !self.finish.waits(&mut maker)? || self.pipelines.runtime.is_short();
        }
        let active = self.features.iter().all(|slot| slot.quarantine.is_none());
        if active && std::mem::take(&mut self.unread) {
            let settings = self.settings.unread();
            if !settings.is_empty() {
                report.warn(RenderWarning::SettingsUnread { settings });
            }
        }
        self.write_views(input, report)?;
        self.sync_objects(report, capture)?;
        report.counters.views = u32::try_from(self.views.len()).unwrap_or(u32::MAX);
        // The ring to the GPU.
        let slot = self
            .ring_slots
            .get_mut(frame.slot)
            .ok_or(RenderError::invalid("frame", "slot out of range"))?;
        let required = self.ring.required();
        if let Some(capacity) = slot.ensure(&mut self.device, &self.layouts, required)? {
            report.warn(RenderWarning::RingGrew { bytes: capacity });
        } else {
            let sizes = (required, self.ring_size);
            slot.trim(&mut self.device, &self.layouts, sizes, false)?;
        }
        let uploaded = slot.sync(&mut self.device, self.ring.bytes())?;
        capture.bytes(self.ring.bytes());
        report.counters.ring_bytes = self.ring.used();
        report.counters.upload_bytes = report.counters.upload_bytes.saturating_add(uploaded);
        self.assets.collect_retired(&mut self.device)?;
        self.assets.trim(&mut self.device, false)?;
        Ok(())
    }

    /// Acquires every surface that can present; configures surfaces that changed.
    fn acquire(
        &mut self,
        report: &mut FrameReport,
        acquired: &mut Vec<(SurfaceId, TextureView)>,
    ) -> Result<(), RenderError> {
        let mut skipped = None;
        for (id, entry) in self.surfaces.iter_mut() {
            if let Some(frame) = &self.replay
                && let Some(reason) = frame.events.iter().find_map(|e| match e {
                    crate::ReplayEvent::Outcome(SurfaceOutcome {
                        surface,
                        outcome: FrameOutcome::Skipped(reason),
                    }) if *surface == id
                        && matches!(
                            reason,
                            SkipReason::Timeout
                                | SkipReason::Occluded
                                | SkipReason::SurfaceLost
                                | SkipReason::Resized
                                | SkipReason::Minimized
                                | SkipReason::WindowGone
                        ) =>
                    {
                        Some(*reason)
                    }
                    _ => None,
                })
            {
                report.surfaces.push(SurfaceOutcome {
                    surface: id,
                    outcome: FrameOutcome::Skipped(reason),
                });
                skipped = Some(reason);
                continue;
            }
            if entry.config.width == 0 || entry.config.height == 0 {
                report.surfaces.push(SurfaceOutcome {
                    surface: id,
                    outcome: FrameOutcome::Skipped(SkipReason::Minimized),
                });
                skipped = Some(SkipReason::Minimized);
                continue;
            }
            if let Presenter::Offscreen(offscreen) = &mut entry.presenter {
                if entry.dirty || offscreen.is_none() {
                    if let Some(old) = offscreen.take() {
                        destroy_offscreen(&mut self.device, old);
                    }
                    *offscreen = Some(create_offscreen(&mut self.device, &entry.config)?);
                    entry.dirty = false;
                }
                if let Some(target) = offscreen {
                    acquired
                        .try_reserve(1)
                        .map_err(|_| RenderError::out_of_memory(1))?;
                    acquired.push((id, target.view));
                }
                continue;
            }
            let Presenter::Window(surface) = &mut entry.presenter else {
                continue;
            };
            let mut skip = |reason, report: &mut FrameReport| {
                report.surfaces.push(SurfaceOutcome {
                    surface: id,
                    outcome: FrameOutcome::Skipped(reason),
                });
                skipped = Some(reason);
            };
            if entry.gone {
                skip(SkipReason::WindowGone, report);
                continue;
            }
            if entry.dirty
                && let Some(reason) = configure(
                    &mut self.device,
                    surface,
                    &mut entry.config,
                    &mut entry.dirty,
                    &mut entry.gone,
                )?
            {
                if reason != SkipReason::Resized && reason != SkipReason::Minimized {
                    report.warn(RenderWarning::Surface {
                        surface: id,
                        reason,
                    });
                }
                skip(reason, report);
                continue;
            }
            match self.device.acquire_frame(surface) {
                Ok(frame) => {
                    acquired
                        .try_reserve(1)
                        .map_err(|_| RenderError::out_of_memory(1))?;
                    acquired.push((id, frame.view));
                }
                Err(RhiError::Surface(error)) => {
                    let mut reason = skip_reason(error);
                    if matches!(error, SurfaceError::Outdated | SurfaceError::Lost) {
                        // Configure again now, so the next frame can acquire.
                        entry.dirty = true;
                        let again = configure(
                            &mut self.device,
                            surface,
                            &mut entry.config,
                            &mut entry.dirty,
                            &mut entry.gone,
                        )?;
                        if let Some(found @ (SkipReason::Minimized | SkipReason::WindowGone)) =
                            again
                        {
                            reason = found;
                        }
                    }
                    if entry.gone {
                        report.warn(RenderWarning::Surface {
                            surface: id,
                            reason,
                        });
                    }
                    skip(reason, report);
                }
                Err(error) => return Err(error.into()),
            }
        }
        if acquired.is_empty()
            && let Some(reason) = skipped
        {
            report.outcome = FrameOutcome::Skipped(reason);
        }
        Ok(())
    }

    /// Stage 4: the graph of every render texture with views, then of every acquired surface,
    /// with their views; the passes that read picked texels.
    fn build_graph(
        &mut self,
        acquired: &[(SurfaceId, TextureView)],
    ) -> Result<Result<(Compiled, PickPlan), FeatureFailure>, RenderError> {
        let mut graph = std::mem::take(&mut self.scratch_graph);
        graph.previous.clone_from(&self.history);
        graph.set_asks(&self.asks);
        let nothing = GraphBinding::ExternalTexture(self.assets.texture_or_fallback(None).view);
        let mut unmeasured = false;
        let plan = self.plan_picks();
        if self.table.get::<OutputFrame>().is_none() {
            self.table.insert(OutputFrame::default());
        }
        let output = self
            .table
            .get_mut::<OutputFrame>()
            .ok_or(RenderError::invalid("output", "missing frame table entry"))?;
        output.pipelines.clear();
        let targets = &mut self.frame_targets;
        targets.clear();
        for (id, gpu) in self.assets.render_textures() {
            let target = RenderTarget::Texture(id);
            let mut views = self.views.iter().filter(|view| !view.is_capture());
            if !views.any(|view| view.target() == target) {
                continue;
            }
            targets
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            targets.push(FrameTarget {
                target,
                overlay: None,
                imported: ImportedTexture {
                    view: gpu.view,
                    desc: TextureDesc::new(gpu.width, gpu.height, RENDER_TEXTURE_FORMAT),
                    usage: RENDER_TEXTURE_USAGE,
                },
            });
        }
        for (id, surface_view) in acquired {
            let Some(entry) = self.surfaces.get(*id) else {
                continue;
            };
            let config = entry.config;
            targets
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            targets.push(FrameTarget {
                target: RenderTarget::Surface(*id),
                overlay: Some(OverlayTarget {
                    surface: *id,
                    width: config.width,
                    height: config.height,
                    format: config.format,
                }),
                imported: ImportedTexture {
                    view: *surface_view,
                    desc: TextureDesc::new(config.width, config.height, config.format),
                    usage: config.usage,
                },
            });
        }
        graph.begin_view(None);
        for (index, slot) in self.features.iter().enumerate() {
            if slot.quarantine.is_some() {
                continue;
            }
            graph.set_feature(Some(index));
            let _feature = Scope::new(&self.sink, slot.name);
            if let Err(error) = guarded(|| slot.feature.build_frame(&mut graph)) {
                return Ok(Err(FeatureFailure {
                    feature: index,
                    pass: None,
                    error,
                }));
            }
        }
        graph.set_feature(None);
        graph.end_frame_passes();
        for view in self
            .views
            .iter()
            .filter(|view| view.is_capture() && !view.dropped)
        {
            graph.begin_view(Some(view.index()));
            let builder = ViewBuilder {
                features: &self.features,
                sink: &self.sink,
                finish: &self.finish,
                view,
                ids: false,
            };
            if let Err(failure) = builder.capture(&mut graph) {
                return Ok(Err(failure));
            }
        }
        let mut capture = None;
        let mut shown = None;
        let shot = match self.screenshot {
            Some(Shot::Queued(surface)) => Some(surface),
            _ => None,
        };
        let mut picked_views: Vec<PickedView> = Vec::new();
        for (ordinal, frame_target) in (0u32..).zip(targets.iter()) {
            graph.begin_surface(ordinal);
            let name = if frame_target.overlay.is_some() {
                "surface"
            } else {
                "render texture"
            };
            let place = graph.import_texture(name, frame_target.imported);
            // A window's picture that somebody wants: a texture of the renderer's takes its place in this frame,
            // since few windows can be copied from (DECISIONS.md #189).
            let show = frame_target
                .overlay
                .filter(|overlay| shot == Some(overlay.surface))
                .filter(|_| {
                    !frame_target
                        .imported
                        .usage
                        .contains(TextureUsages::COPY_SRC)
                })
                .and_then(|overlay| self.show?.of(overlay.format));
            let target = match show {
                Some(_) => graph.create_texture("screenshot", frame_target.imported.desc),
                None => place,
            };
            let mut clear = graph.raster_pass("clear");
            let mut current = clear.write_color(target, ColorLoad::Clear(crate::LinearRgba::BLACK));
            drop(clear);
            // The target's views, by order then by index; those over the others last.
            let mut views: Vec<&ViewDesc> = self
                .views
                .iter()
                .filter(|view| view.target() == frame_target.target)
                .filter(|view| !view.dropped && !view.is_capture())
                .collect();
            views.sort_by_key(|view| view.rank());
            for view in views {
                graph.begin_view(Some(view.index()));
                graph.set_feature(None);
                let (width, height) = view.extent();
                let picked = plan.view_has_picks(view.index());
                let builder = ViewBuilder {
                    features: &self.features,
                    sink: &self.sink,
                    finish: &self.finish,
                    view,
                    ids: view.object_ids() || picked,
                };
                let before = current;
                if let Err(failure) = builder.build(&mut graph, current) {
                    return Ok(Err(failure));
                }
                current = graph.slot::<Output>()?;
                let scene = graph.slot::<SceneColor>()?;
                // The scene was drawn and no feature (post-processing) resolved it: the
                // renderer's output pass does, with the view's exposure and tone curve.
                if scene.version() > 0 && current == before && !view.is_overlay() {
                    let format = frame_target.imported.desc.format;
                    let exposure = graph.written_slot::<ViewExposure>();
                    unmeasured |= exposure.is_none() && view.auto_exposure().is_some();
                    let bloom = graph.written_slot::<SceneBloom>();
                    let around = graph.written_slot::<SurroundingLight>();
                    let developed = match exposure {
                        Some(exposure) => {
                            let made = self.output.developed(
                                &mut self.device,
                                &self.shaders,
                                &self.layouts,
                                &mut self.pipelines.modules,
                            )?;
                            Some((exposure, made))
                        }
                        None => None,
                    };
                    let pipeline = self.output.pipeline(
                        &mut self.device,
                        format,
                        view.tonemapping(),
                        developed.map(|(_, (shader, _))| shader),
                    )?;
                    let at = output.pipelines.len();
                    output.pipelines.push(pipeline);
                    let mut pass = graph.raster_pass("output");
                    let texture =
                        |of: Option<GraphTexture>| of.map_or(nothing, GraphBinding::Texture);
                    let scene = GraphBinding::Texture(scene);
                    let group = match developed {
                        None => pass.bind_group(self.output.plain.layout, &[(0, scene)]),
                        Some((exposure, (shader, sampler))) => pass.bind_group(
                            shader.layout,
                            &[
                                (0, scene),
                                (1, GraphBinding::Texture(exposure)),
                                (2, texture(bloom)),
                                (3, texture(around)),
                                (4, GraphBinding::Sampler(sampler)),
                            ],
                        ),
                    };
                    current = pass.write_color(current, ColorLoad::Load);
                    let viewport = view.viewport_px();
                    pass.record(move |ctx, rp| {
                        let frame = ctx.data::<OutputFrame>()?;
                        let pipeline = frame.pipelines.get(at).copied().ok_or(
                            RenderError::MissingFrameData {
                                type_name: "OutputFrame",
                            },
                        )?;
                        let (view_group, offset) = ctx.view_bind_group();
                        rp.set_pipeline(pipeline);
                        rp.set_bind_group(0, view_group, &[offset]);
                        rp.set_bind_group(1, ctx.bind_group(group)?, &[]);
                        let [x, y, w, h] = viewport;
                        rp.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
                        rp.draw(0..3, 0..1);
                        Ok(())
                    });
                }
                if matches!(self.captured, Some(Capture::Queued(index)) if index == view.index())
                    && let Ok(scene) = graph.slot::<SceneColor>()
                    && scene.version() > 0
                    && u64::from(width).saturating_mul(u64::from(height)) <= 16_777_216
                {
                    let mut pass = graph.transfer_pass("capture");
                    pass.copy_from_texture(scene);
                    pass.side_effects();
                    drop(pass);
                    graph.retain_for_readback(scene);
                    capture = Some((scene.index, width, height, view.pre_exposure()));
                }
                // Picks on this view read their texel once the frame is submitted.
                if picked
                    && let Ok(ids) = graph.slot::<SceneObjectIds>()
                    && ids.version() > 0
                {
                    let mut pass = graph.transfer_pass("pick");
                    pass.copy_from_texture(ids);
                    pass.side_effects();
                    drop(pass);
                    graph.retain_for_readback(ids);
                    let [vx, vy, _, _] = view.viewport_px();
                    picked_views
                        .try_reserve(1)
                        .map_err(|_| RenderError::out_of_memory(1))?;
                    picked_views.push(PickedView {
                        view: view.index(),
                        texture: ids.index,
                        origin: (vx, vy),
                    });
                }
            }
            // The overlay stage of a surface: after every view, at its native resolution.
            let Some(overlay) = frame_target.overlay else {
                continue;
            };
            graph.begin_surface(ordinal);
            graph.set_slot::<Output>(current);
            for (index, slot) in self.features.iter().enumerate() {
                if slot.quarantine.is_some() {
                    continue;
                }
                graph.set_feature(Some(index));
                let _feature = Scope::new(&self.sink, slot.name);
                let feature = &slot.feature;
                if let Err(error) = guarded(|| feature.build_overlay(&mut graph, &overlay)) {
                    return Ok(Err(FeatureFailure {
                        feature: index,
                        pass: None,
                        error,
                    }));
                }
            }
            graph.set_feature(None);
            if let Some((layout, pipeline)) = show {
                let picture = graph.slot::<Output>()?;
                let mut pass = graph.transfer_pass("screenshot copy");
                pass.copy_from_texture(picture);
                pass.side_effects();
                drop(pass);
                graph.retain_for_readback(picture);
                shown = Some(picture.index);
                let mut pass = graph.raster_pass("screenshot shown");
                let group = pass.bind_group(layout, &[(0, GraphBinding::Texture(picture))]);
                let _ = pass.write_color(place, ColorLoad::Clear(crate::LinearRgba::BLACK));
                pass.record(move |ctx, rp| {
                    rp.set_pipeline(pipeline);
                    rp.set_bind_group(0, ctx.bind_group(group)?, &[]);
                    rp.draw(0..3, 0..1);
                    Ok(())
                });
            }
        }

        self.unmeasured = unmeasured;
        let plan = PickPlan {
            capture,
            shown,
            views: picked_views,
            ..plan
        };
        if let Some(i) = self.plans.iter().position(|p| p.graph.matches(&graph)) {
            let mut cached = self.plans.remove(i);
            self.scratch_graph = cached.graph.rebind(graph);
            self.scratch_graph.recycle();
            cached.hit = true;
            return Ok(Ok((cached, plan)));
        }
        Ok(match graph.compile_attributed() {
            Ok(graph) => Ok((Compiled::new(graph)?, plan)),
            Err((error, Some(feature))) => Err(FeatureFailure {
                feature,
                pass: None,
                error: error.into(),
            }),
            Err((error, None)) => return Err(error.into()),
        })
    }

    /// Assigns every queued pick to the views of its target that contain its pixel: the topmost one with
    /// a scene, and before it those that lie over it, from the top down.
    fn plan_picks(&self) -> PickPlan {
        let mut plan = PickPlan::default();
        for pick in &self.picks {
            let mut hit: smallvec::SmallVec<[&ViewDesc; 4]> = self
                .views
                .iter()
                .filter(|view| view.target() == pick.target && view.contains_pixel(pick.x, pick.y))
                .collect();
            hit.sort_unstable_by_key(|view| std::cmp::Reverse(view.rank()));
            // Those over the scenes, and the topmost one with a scene.
            let over = hit.iter().take_while(|view| view.is_overlay()).count();
            hit.truncate(over.saturating_add(1));
            if plan
                .assigned
                .try_reserve(hit.len().saturating_add(1))
                .is_err()
            {
                continue;
            }
            if hit.is_empty() {
                plan.assigned.push((*pick, None));
            }
            let asked = hit.iter().map(|view| (*pick, Some(view.index())));
            plan.assigned.extend(asked);
        }
        plan
    }

    /// Stage 5: physical resources, bind groups and the recording of every live pass.
    fn record(
        &mut self,
        pool: &ThreadPool,
        frame: FrameInfo,
        input: &FrameInput,
        compiled: &mut Compiled,
        counters: &mut crate::FrameCounters,
    ) -> Result<Result<(), FeatureFailure>, RenderError> {
        let graph = &mut compiled.graph;
        let now = self.frames;
        for pooled in &mut self.pooled_textures {
            pooled.busy_through = None;
        }
        for pooled in &mut self.pooled_buffers {
            pooled.busy_through = None;
        }
        let builder = &graph.builder;
        let ring_slot = self
            .ring_slots
            .get(frame.slot)
            .ok_or(RenderError::invalid("frame", "slot out of range"))?;
        let ring = RingBindings {
            buffer: ring_slot.buffer,
            view_group: ring_slot.view_group,
            draw_group: ring_slot.draw_group,
            instance_group: ring_slot.instance_group,
            data_group: ring_slot.data_group,
        };
        let resources = &mut compiled.resources;
        if resources.is_empty() {
            resources.insert(RecordingFrame {
                sink: None,
                passes: Vec::new(),
                table: FrameTable::new(),
                views: Vec::new(),
                offsets: Vec::new(),
                input: *input,
                ring,
                textures: vec![None; builder.textures.len()],
                buffers: vec![None; builder.buffers.len()],
                bindings: vec![Vec::new(); graph.order_indices().len()],
                state: Default::default(),
                failure: Default::default(),
            });
        }
        let missing = || RenderError::invalid("graph", "missing frame");
        let data = resources.get_mut::<RecordingFrame>().ok_or_else(missing)?;
        let textures = &mut data.textures;
        let buffers = &mut data.buffers;
        let physical = &mut compiled.physical;
        textures.fill(None);
        physical.fill(None);
        buffers.fill(None);
        // First use, not declaration order, determines the greedy interval assignment.
        for &first in graph.order_indices() {
            let Some(pass) = builder.passes.get(first) else {
                continue;
            };
            for res in pass.resources() {
                match res {
                    Res::Texture(t) => {
                        let i = t as usize;
                        let (Some(slot), Some(raw), Some(resource)) = (
                            textures.get_mut(i),
                            physical.get_mut(i),
                            builder.textures.get(i),
                        ) else {
                            continue;
                        };
                        if slot.is_some() {
                            continue;
                        }
                        *slot = Some(match resource.origin {
                            Origin::Imported(imported) => imported.view,
                            Origin::Transient => {
                                let (texture, view) =
                                    self.transient_texture(resource, first, now)?;
                                *raw = Some(texture);
                                view
                            }
                        });
                    }
                    Res::Buffer(b) => {
                        let i = b as usize;
                        let (Some(slot), Some(resource)) =
                            (buffers.get_mut(i), builder.buffers.get(i))
                        else {
                            continue;
                        };
                        if slot.is_some() {
                            continue;
                        }
                        *slot = Some(match resource.origin {
                            Origin::Imported((buffer, _)) => buffer,
                            Origin::Transient => self.transient_buffer(resource, first, now)?,
                        });
                    }
                }
            }
        }
        for (&index, groups) in graph.order_indices().iter().zip(&mut data.bindings) {
            let pass = builder.passes.get(index).ok_or_else(missing)?;
            groups.clear();
            for decl in &pass.bind_groups {
                match self.bind_group(decl.layout, &decl.entries, textures, buffers, now) {
                    Ok(group) => groups.push(group),
                    // A feature may bind what it does not own, a solver's buffer for one, after
                    // the owner destroyed it: that is the feature's failure, not the frame's.
                    Err(error) => match pass.feature {
                        Some(feature)
                            if !error.is_device_lost()
                                && !matches!(
                                    error,
                                    RenderError::Rhi(RhiError::OutOfMemory { .. })
                                ) =>
                        {
                            return Ok(Err(FeatureFailure {
                                feature,
                                pass: Some(pass_label(pass)),
                                error,
                            }));
                        }
                        _ => return Err(error),
                    },
                }
            }
        }
        // Lend owned frame inputs to the pool. Reclaim them before propagating any error.
        data.sink = self.sink.clone();
        data.input = *input;
        data.ring = ring;
        data.passes = std::mem::take(&mut graph.builder.passes);
        data.table = std::mem::take(&mut self.table);
        data.views = std::mem::take(&mut self.views);
        data.offsets = std::mem::take(&mut self.view_offsets);
        let result = compiled
            .commands
            .record_into(pool, resources, &mut compiled.recorded);
        let data = resources.get_mut::<RecordingFrame>().ok_or_else(missing)?;
        data.sink = None;
        counters.bind_groups = std::mem::take(data.state.bind_groups.get_mut());
        counters.buffers = std::mem::take(data.state.buffers.get_mut());
        self.table = std::mem::take(&mut data.table);
        self.views = std::mem::take(&mut data.views);
        self.view_offsets = std::mem::take(&mut data.offsets);
        graph.builder.passes = std::mem::take(&mut data.passes);
        result?;
        if let Some((index, error)) = data
            .failure
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            if let Some(pass) = graph.builder.passes.get(index)
                && let Some(feature) = pass.feature
            {
                return Ok(Err(FeatureFailure {
                    feature,
                    pass: Some(pass_label(pass)),
                    error,
                }));
            }
            return Err(error);
        }
        Ok(Ok(()))
    }

    fn transient_texture(
        &mut self,
        resource: &crate::graph::TextureResource,
        first: usize,
        now: u64,
    ) -> Result<(Texture, TextureView), RenderError> {
        let (name, usage) = (resource.name, resource.usage);
        let desc = resource.desc;
        let last = resource.last_pass;
        if let Some(pooled) = self.pooled_textures.iter_mut().find(|p| {
            p.busy_through.is_none_or(|end| end < first) && p.desc == desc && p.usage == usage
        }) {
            pooled.busy_through = Some(last);
            pooled.last_used = now;
            return Ok((pooled.texture, pooled.view));
        }
        self.pooled_textures
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        // `PassContext::texture` promises a view of every texture, and the RHI refuses a view of
        // one that can only be copied.
        let viewable = TextureUsages::TEXTURE_BINDING
            | TextureUsages::STORAGE_BINDING
            | TextureUsages::RENDER_ATTACHMENT;
        let desc_of = TextureDescriptor {
            label: Some(name),
            size: Extent3d {
                width: desc.width,
                height: desc.height,
                depth_or_array_layers: 1,
            },
            sample_count: desc.samples,
            format: desc.format,
            usage: if usage.intersects(viewable) {
                usage
            } else {
                usage | TextureUsages::TEXTURE_BINDING
            },
            ..TextureDescriptor::default()
        };
        let texture = self.device.create_texture(&desc_of)?;
        let view = match self
            .device
            .create_texture_view(texture, &TextureViewDescriptor::default())
        {
            Ok(view) => view,
            Err(error) => {
                let _ = self.device.destroy_texture(texture);
                return Err(error.into());
            }
        };
        self.pooled_textures.push(PooledTexture {
            desc,
            usage,
            texture,
            view,
            last_used: now,
            busy_through: Some(last),
        });
        Ok((texture, view))
    }

    fn transient_buffer(
        &mut self,
        resource: &crate::graph::BufferResource,
        first: usize,
        now: u64,
    ) -> Result<Buffer, RenderError> {
        let (name, usage) = (resource.name, resource.usage);
        let size = resource.desc.size;
        let last = resource.last_pass;
        if let Some(pooled) = self.pooled_buffers.iter_mut().find(|p| {
            p.busy_through.is_none_or(|end| end < first) && p.size == size && p.usage == usage
        }) {
            pooled.busy_through = Some(last);
            pooled.last_used = now;
            return Ok(pooled.buffer);
        }
        self.pooled_buffers
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let desc = BufferDescriptor {
            label: Some(name),
            size,
            usage,
        };
        let buffer = self.device.create_buffer(&desc)?;
        self.pooled_buffers.push(PooledBuffer {
            size,
            usage,
            buffer,
            last_used: now,
            busy_through: Some(last),
        });
        Ok(buffer)
    }

    fn bind_group(
        &mut self,
        layout: BindGroupLayout,
        entries: &[(u32, GraphBinding)],
        textures: &[Option<TextureView>],
        buffers: &[Option<Buffer>],
        now: u64,
    ) -> Result<BindGroup, RenderError> {
        let mut resolved = Vec::with_capacity(entries.len());
        for &(binding, resource) in entries {
            let resource = match resource {
                GraphBinding::Texture(texture) => BindingResource::TextureView(
                    textures
                        .get(graph_index_texture(texture))
                        .copied()
                        .flatten()
                        .ok_or(RenderError::invalid("bind group", "texture not live"))?,
                ),
                GraphBinding::Buffer(buffer) => BindingResource::Buffer(BufferBinding {
                    buffer: buffers
                        .get(graph_index_buffer(buffer))
                        .copied()
                        .flatten()
                        .ok_or(RenderError::invalid("bind group", "buffer not live"))?,
                    offset: 0,
                    size: None,
                }),
                GraphBinding::ExternalTexture(view) => BindingResource::TextureView(view),
                GraphBinding::ExternalBuffer(binding) => BindingResource::Buffer(binding),
                GraphBinding::Sampler(sampler) => BindingResource::Sampler(sampler),
            };
            resolved.push(BindGroupEntry { binding, resource });
        }
        if let Some(cached) = self
            .bind_groups
            .iter_mut()
            .find(|c| c.layout == layout && c.entries == resolved)
        {
            cached.last_used = now;
            return Ok(cached.group);
        }
        let group = self.device.create_bind_group(
            layout,
            &BindGroupDescriptor {
                label: Some("pragma graph bind group"),
                entries: &resolved,
            },
        )?;
        self.bind_groups
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        self.bind_groups.push(CachedGroup {
            layout,
            entries: resolved,
            group,
            last_used: now,
        });
        Ok(group)
    }

    /// The device had too little memory for the settings before: gives back all that can be made again, once the GPU is
    /// done with it, and starts the features again that were quarantined for it.
    fn make_room(&mut self) -> Result<(), RenderError> {
        let _room = Scope::new(&self.sink, "make room");
        self.device.wait_idle()?;
        self.drop_pools();
        for slot in &mut self.features {
            slot.feature.make_room(&mut self.device);
        }
        self.assets.collect_retired(&mut self.device)?;
        self.assets.trim(&mut self.device, true)?;
        // The frame that failed may have needed much; the next one makes them as large as it must.
        for slot in &mut self.ring_slots {
            slot.trim(&mut self.device, &self.layouts, (0, self.ring_size), true)?;
        }
        // Destroying sends the uploads of a frame that failed, and what is destroyed waits for them.
        self.device.wait_idle()?;
        // Now nothing reads what the uploads went through.
        self.device.trim_uploads()?;
        self.assets.retry(&mut self.device)?;
        self.pipelines.hurry();
        for index in 0..self.features.len() {
            let name = self.features.get(index).and_then(|slot| {
                let error = slot.quarantine.as_ref()?;
                error.is_out_of_memory().then_some(slot.name)
            });
            if let Some(name) = name {
                match self.retry_feature(name) {
                    Err(error) if error.is_device_lost() => return Err(error),
                    // It stays as it was, and the reports go on naming it.
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Gives back what the graph keeps from frame to frame.
    fn drop_pools(&mut self) {
        let device = &mut self.device;
        self.bind_groups
            .retain(|cached| device.destroy_bind_group(cached.group).is_err());
        self.pooled_textures.retain(|pooled| {
            let _ = device.destroy_texture_view(pooled.view);
            device.destroy_texture(pooled.texture).is_err()
        });
        self.pooled_buffers
            .retain(|pooled| device.destroy_buffer(pooled.buffer).is_err());
    }

    /// Destroys transient resources and bind groups unused for a while, dependents first.
    fn evict(&mut self) {
        let now = self.frames;
        let stale = |last_used: u64| now.saturating_sub(last_used) > EVICT_AFTER_FRAMES;
        let device = &mut self.device;
        self.bind_groups.retain(|cached| {
            if stale(cached.last_used) {
                let _ = device.destroy_bind_group(cached.group);
                false
            } else {
                true
            }
        });
        let bind_groups = &self.bind_groups;
        let mut kept = 0;
        self.pooled_textures.retain(|pooled| {
            let pinned = bind_groups.iter().any(|c| {
                c.entries
                    .iter()
                    .any(|e| e.resource == BindingResource::TextureView(pooled.view))
            });
            if !stale(pooled.last_used) || pinned {
                return true;
            }
            let texels = u64::from(pooled.desc.width).saturating_mul(pooled.desc.height.into());
            let small = texels.saturating_mul(pooled.desc.samples.into()) <= SMALL_TEXTURE
                && now.saturating_sub(pooled.last_used) <= EVICT_SMALL_AFTER_FRAMES;
            if small && kept < SMALL_KEPT {
                kept = kept.saturating_add(1);
                true
            } else {
                let _ = device.destroy_texture_view(pooled.view);
                let _ = device.destroy_texture(pooled.texture);
                false
            }
        });
        self.pooled_buffers.retain(|pooled| {
            if stale(pooled.last_used) {
                let _ = device.destroy_buffer(pooled.buffer);
                false
            } else {
                true
            }
        });
    }
}

/// A target of the frame: a render texture or an acquired surface.
#[derive(Debug, Clone, Copy)]
struct FrameTarget {
    target: RenderTarget,
    /// Set for a surface: its overlay stage.
    overlay: Option<OverlayTarget>,
    imported: ImportedTexture,
}

/// How many frames in a row may lose their uploads before that is an error.
const MAX_LOST_FRAMES: u32 = 3;

/// The most readbacks of picks at a time, far below the memory allocations of any device.
const MAX_PICK_READS: usize = 256;
/// The side of the squares whose picks share a readback of at most 64 KiB.
const PICK_TILE: u32 = 128;

/// A view whose object ids are read once the frame is submitted.
#[derive(Debug, Clone, Copy)]
struct PickedView {
    view: ViewIndex,
    /// The graph texture index of the view's object ids.
    texture: u32,
    /// Where the view begins in its target.
    origin: (u32, u32),
}

/// A pick's texel in the object ids of its view.
#[derive(Debug, Clone, Copy)]
struct TexelRead {
    pick: QueuedPick,
    part: Option<u32>,
    texture: u32,
    x: u32,
    y: u32,
}

impl TexelRead {
    /// The picks with the same one are read together.
    const fn tile(&self) -> (u32, u32, u32) {
        (self.texture, self.y / PICK_TILE, self.x / PICK_TILE)
    }
}

/// The frame's picks, each with every view it asks, and the views to read.
#[derive(Debug, Default)]
struct PickPlan {
    assigned: Vec<(QueuedPick, Option<ViewIndex>)>,
    views: Vec<PickedView>,
    capture: Option<(u32, u32, u32, f32)>,
    /// The texture that a window's picture was drawn to, for a screenshot.
    shown: Option<u32>,
}

impl PickPlan {
    fn view_has_picks(&self, view: ViewIndex) -> bool {
        self.assigned.iter().any(|(_, v)| *v == Some(view))
    }
}

/// The answer to a pick with nothing to read.
fn unanswered(pick: QueuedPick, frame: u64) -> PickResult {
    PickResult {
        request: pick.request,
        target: pick.target,
        position: (pick.x, pick.y),
        object: None,
        frame,
    }
}

fn graph_index_texture(texture: crate::GraphTexture) -> usize {
    texture.index as usize
}

fn graph_index_buffer(buffer: crate::GraphBuffer) -> usize {
    buffer.index as usize
}

fn create_offscreen(
    device: &mut Device,
    config: &SurfaceConfiguration,
) -> Result<Offscreen, RenderError> {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("offscreen surface"),
        size: Extent3d {
            width: config.width,
            height: config.height,
            depth_or_array_layers: 1,
        },
        format: config.format,
        usage: config.usage,
        ..TextureDescriptor::default()
    })?;
    match device.create_texture_view(texture, &TextureViewDescriptor::default()) {
        Ok(view) => Ok(Offscreen { texture, view }),
        Err(error) => {
            let _ = device.destroy_texture(texture);
            Err(error.into())
        }
    }
}

/// Destroys an offscreen texture; the device defers it while frames in flight use it.
fn destroy_offscreen(device: &mut Device, offscreen: Offscreen) {
    let _ = device.destroy_texture_view(offscreen.view);
    let _ = device.destroy_texture(offscreen.texture);
}

/// Configures a window surface, at the window's size where the platform tells it (migration
/// L-33). Returns why the surface cannot render in this frame, if so: also when the size
/// changed, since the frame was prepared for the old one.
fn configure(
    device: &mut Device,
    surface: &mut Surface,
    config: &mut SurfaceConfiguration,
    dirty: &mut bool,
    gone: &mut bool,
) -> Result<Option<SkipReason>, RenderError> {
    let window = device.surface_capabilities(surface).current_size;
    if let Some((0, _) | (_, 0)) = window {
        // No swapchain fits it. The next frame looks again.
        return Ok(Some(SkipReason::Minimized));
    }
    let resized = window.is_some_and(|size| size != (config.width, config.height));
    if let Some((width, height)) = window {
        (config.width, config.height) = (width, height);
    }
    match device.configure_surface(surface, config) {
        Ok(()) => {
            *dirty = false;
            Ok(resized.then_some(SkipReason::Resized))
        }
        Err(RhiError::Surface(SurfaceError::Lost)) => {
            *gone = true;
            Ok(Some(SkipReason::WindowGone))
        }
        Err(RhiError::Surface(error)) => Ok(Some(skip_reason(error))),
        Err(error) => Err(error.into()),
    }
}

fn skip_reason(error: SurfaceError) -> SkipReason {
    match error {
        SurfaceError::Outdated => SkipReason::Resized,
        SurfaceError::Timeout => SkipReason::Timeout,
        SurfaceError::Occluded => SkipReason::Occluded,
        _ => SkipReason::SurfaceLost,
    }
}

/// Records one pass into `encoder`.
fn record_pass(
    pass: &crate::graph::PassDecl,
    ctx: &PassContext<'_>,
    textures: &[Option<TextureView>],
    encoder: &mut CommandEncoder,
) -> Result<(), RenderError> {
    match (&pass.recorder, pass.kind) {
        (Recorder::Compute(record), _) => {
            let mut compute = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some(pass.name),
            });
            record(ctx, &mut compute)
        }
        // The RHI times it as one, beside the other passes.
        (Recorder::Transfer(record), _) => record(ctx, &mut encoder.begin_copy_pass()),
        (Recorder::None, PassKind::Compute | PassKind::Transfer) => Ok(()),
        (recorder @ (Recorder::Raster(_) | Recorder::None), _) => {
            let missing = || RenderError::invalid("render pass", "attachment not live");
            let mut colors = smallvec::SmallVec::<[_; 1]>::with_capacity(pass.colors.len());
            for target in &pass.colors {
                let view = textures
                    .get(target.texture as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(missing)?;
                let load = match target.load {
                    ColorLoad::Clear(color) => LoadOp::Clear(rhi_color(color)),
                    ColorLoad::Load => LoadOp::Load,
                };
                colors.push(Some(RenderPassColorAttachment {
                    view,
                    resolve_target: match target.resolve {
                        Some(to) => Some(
                            textures
                                .get(to as usize)
                                .copied()
                                .flatten()
                                .ok_or_else(missing)?,
                        ),
                        None => None,
                    },
                    ops: Operations {
                        load,
                        store: if target.resolve.is_some() {
                            StoreOp::Discard
                        } else {
                            StoreOp::Store
                        },
                    },
                }));
            }
            let depth = match &pass.depth {
                Some(target) => {
                    let view = textures
                        .get(target.texture as usize)
                        .copied()
                        .flatten()
                        .ok_or_else(missing)?;
                    Some(match target.load {
                        // The pass may sample the texture as well.
                        None => RenderPassDepthStencilAttachment::read_only(view),
                        Some(load) => RenderPassDepthStencilAttachment {
                            view,
                            depth_ops: Some(Operations {
                                load: match load {
                                    DepthLoad::Clear(value) => LoadOp::Clear(value),
                                    DepthLoad::Load => LoadOp::Load,
                                },
                                store: StoreOp::Store,
                            }),
                            stencil_ops: None,
                        },
                    })
                }
                None => None,
            };
            let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some(pass.name),
                color_attachments: &colors,
                depth_stencil_attachment: depth,
            });
            // The scene uses a part of its targets: the same part of whatever this pass draws to.
            if !pass.part.whole
                && let Some(view) = ctx.view
            {
                let part = |size: u32, used: u32, all: u32| {
                    let part = f64::from(size) * f64::from(used) / f64::from(all.max(1));
                    pragma_math::scalar::ceil(part as f32)
                };
                let ((w, h), (all_w, all_h)) = (view.scene_size(), view.extent());
                let (w, h) = (part(pass.extent.0, w, all_w), part(pass.extent.1, h, all_h));
                render_pass.set_viewport(0.0, 0.0, w, h, 0.0, 1.0);
            }
            match recorder {
                Recorder::Raster(record) => record(ctx, &mut render_pass),
                _ => Ok(()),
            }
        }
    }
}

/// Texels of [`SceneColor`] without the pre-exposure (DECISIONS.md #111) and opaque.
fn to_nits(pixels: &mut [u8], pre_exposure: f32) {
    use half::f16;
    let most = f16::MAX.to_f32();
    let scale = 1.0 / pre_exposure;
    for texel in pixels.as_chunks_mut::<8>().0 {
        let [r, g, b, alpha] = {
            let [r0, r1, g0, g1, b0, b1, _, _] = *texel;
            let nits = |low, high| {
                let value = f16::from_le_bytes([low, high]).to_f32() * scale;
                f16::from_f32(value.clamp(-most, most))
            };
            [nits(r0, r1), nits(g0, g1), nits(b0, b1), f16::ONE]
        };
        crate::ByteWriter::new(texel).put(&u64::to_le_bytes(
            u64::from(r.to_bits())
                | u64::from(g.to_bits()) << 16
                | u64::from(b.to_bits()) << 32
                | u64::from(alpha.to_bits()) << 48,
        ));
    }
}

/// A view's linear HDR scene before the output transform and surface overlays.
#[derive(Debug)]
pub struct HdrImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Submitted input frame.
    pub frame: u64,
    /// Tightly packed RGBA16Float rows, top first: the light in nits, at most 65,504, whatever the
    /// view's exposure, and an alpha of 1.
    pub pixels: Vec<u8>,
}

/// The finished picture of a surface, from [`Renderer::poll_screenshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Screenshot {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The [`FrameInput::frame`] that it shows.
    pub frame: u64,
    /// Tightly packed rows of RGBA with 8 bits each, sRGB-encoded, top row first, whatever the order in the
    /// window's own texels is. The alpha is that of the surface, 1 where nothing wrote another.
    pub pixels: Vec<u8>,
}

/// How the labels of the passes end that a [`Screenshot`] adds.
const SHOT_PASSES: [&str; 2] = ["/screenshot copy", "/screenshot shown"];

/// A request for a [`Screenshot`].
enum Shot {
    Queued(SurfaceId),
    Reading {
        size: (u32, u32),
        frame: u64,
        /// Whether red and blue have to change places.
        swap: bool,
        readback: pragma_rhi::PendingReadback,
    },
    Failed(RenderError),
}

/// Whether red and blue change places in a [`Screenshot`] of this format; nothing for one that has none.
const fn swapped(format: TextureFormat) -> Option<bool> {
    match format {
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => Some(false),
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb => Some(true),
        _ => None,
    }
}

/// Whether a surface is small enough for a [`Screenshot`], which takes its size in host memory.
fn small_enough(config: &SurfaceConfiguration) -> bool {
    u64::from(config.width).saturating_mul(u64::from(config.height)) <= 7680 * 4320
}

/// Draws the picture of a [`Screenshot`] into its window.
#[derive(Debug, Clone, Copy)]
struct Show {
    layout: BindGroupLayout,
    pipeline_layout: PipelineLayout,
    made: Option<(TextureFormat, RenderPipeline)>,
}

impl Show {
    fn new(device: &mut Device) -> Result<Self, RenderError> {
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("pragma show"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            }],
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("pragma show"),
            bind_group_layouts: &[layout],
        })?;
        Ok(Self {
            layout,
            pipeline_layout,
            made: None,
        })
    }

    fn of(&self, format: TextureFormat) -> Option<(BindGroupLayout, RenderPipeline)> {
        let (_, pipeline) = self.made.filter(|(made, _)| *made == format)?;
        Some((self.layout, pipeline))
    }

    fn pipeline(
        &self,
        device: &mut Device,
        shaders: &ShaderLibrary,
        modules: &mut crate::modules::ShaderModules,
        format: TextureFormat,
    ) -> Result<RenderPipeline, RenderError> {
        let module = modules.acquire(device, shaders, "pragma::show", &[], Some("show"))?;
        Ok(device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("pragma show"),
            layout: self.pipeline_layout,
            vertex: VertexState {
                module,
                entry_point: Some("vs"),
                buffers: &[],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs"),
                targets: &[Some(ColorTargetState::from(format))],
            }),
        })?)
    }
}

enum Capture {
    Queued(ViewIndex),
    Reading {
        size: (u32, u32),
        frame: u64,
        pre_exposure: f32,
        readback: pragma_rhi::PendingReadback,
    },
    Failed(RenderError),
}

struct Compiled {
    recorded: Vec<CommandBuffer>,
    resources: pragma_rhi::pragma_core::graph::Resources,
    physical: Vec<Option<Texture>>,
    graph: RenderGraph,
    commands: pragma_rhi::CommandGraph,
    hit: bool,
}

impl Compiled {
    fn new(graph: RenderGraph) -> Result<Self, RenderError> {
        let mut builder = pragma_rhi::CommandGraph::builder();
        let labels: Vec<_> = graph.builder.passes.iter().map(pass_label).collect();
        let mut deps = vec![Vec::new(); labels.len()];
        for (from, to) in graph.edges() {
            if let Some(list) = deps.get_mut(to)
                && !list.contains(&from)
            {
                list.push(from);
            }
        }
        for (slot, &index) in graph.order_indices().iter().enumerate() {
            let name = labels
                .get(index)
                .ok_or(RenderError::invalid("graph", "missing pass"))?;
            builder.record(
                name,
                |task| {
                    deps.get(index)
                        .into_iter()
                        .flatten()
                        .filter_map(|&i| labels.get(i))
                        .fold(task.reads::<RecordingFrame>(), |t, name| t.after(name))
                },
                move |cx, encoder| {
                    let frame = cx.read::<RecordingFrame>()?;
                    if let Err(error) = guarded(|| frame.record(index, slot, encoder)) {
                        // Preserve the first failure in submission order, even if it finishes last.
                        let mut failure = frame
                            .failure
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if failure.as_ref().is_none_or(|(i, _)| index < *i) {
                            *failure = Some((index, error));
                        }
                    }
                    Ok(())
                },
            );
        }
        let commands = builder.build()?;
        // Pool intervals assume registration order, including unrelated passes sharing storage.
        if !commands.recordings().eq(graph
            .order_indices()
            .iter()
            .filter_map(|&i| labels.get(i).map(String::as_str)))
        {
            return Err(RenderError::invalid(
                "graph",
                "submission order differs from transient lifetimes",
            ));
        }
        Ok(Self {
            recorded: Vec::new(),
            resources: pragma_rhi::pragma_core::graph::Resources::new(),
            physical: vec![None; graph.builder.textures.len()],
            graph,
            commands,
            hit: false,
        })
    }
}

/// Builds the passes of one view, but not those that show it.
struct ViewBuilder<'a> {
    features: &'a [FeatureSlot],
    sink: &'a Sink,
    finish: &'a crate::finish::Finish,
    view: &'a ViewDesc,
    /// Whether it has object ids.
    ids: bool,
}

impl ViewBuilder<'_> {
    /// Calls the features for `stage`, or for `build`: all, or those that do or do not draw into several
    /// samples.
    fn call(
        &self,
        graph: &mut RenderGraphBuilder,
        stage: Option<BuildStage>,
        view: &ViewDesc,
        multisampled: Option<bool>,
    ) -> Result<(), FeatureFailure> {
        for (index, slot) in self.features.iter().enumerate() {
            let feature = &slot.feature;
            let other = |owner| owner != slot.name && !feature.in_captures();
            if slot.quarantine.is_some()
                || multisampled.is_some_and(|which| feature.multisampled() != which)
                || self.view.owner.is_some_and(other)
            {
                continue;
            }
            graph.set_feature(Some(index));
            let _feature = Scope::new(self.sink, slot.name);
            let built = guarded(|| match stage {
                Some(stage) => feature.build_stage(stage, graph, view),
                None => feature.build(graph, view),
            });
            if let Err(error) = built {
                return Err(FeatureFailure {
                    feature: index,
                    pass: None,
                    error,
                });
            }
        }
        graph.set_feature(None);
        Ok(())
    }

    fn build(
        &self,
        graph: &mut RenderGraphBuilder,
        output: crate::GraphTexture,
    ) -> Result<(), FeatureFailure> {
        const NAMES: [&str; 3] = ["scene color", "scene depth", "object ids"];
        const ID_NAMES: [&str; 3] = ["color of ids", "depth of ids", "object ids"];
        let view = self.view;
        let scene = view.internal();
        let scaled = view.scaled();
        // The ids of a view whose picture moves are drawn at the end, where they do not.
        let temporal = view.is_temporal();
        let ids = self.ids && !temporal;
        let part = Part {
            uniform: if view.apart() {
                Uniform::Scene
            } else {
                Uniform::View
            },
            scene: scaled,
            whole: !(scaled && view.partial()),
        };
        graph.set_part(part);
        graph.set_slot::<Output>(output);
        match self.finish.resolve_passes().filter(|_| view.samples() > 1) {
            Some(resolve) => {
                self.multisampled(graph, &scene, &resolve, NAMES, part)?;
                let single = scene.with_samples(1);
                self.call(graph, Some(BuildStage::Transparent), &single, None)?;
                self.call(graph, Some(BuildStage::AfterScene), &single, None)?;
            }
            None => {
                create_targets(graph, NAMES, scene.extent(), 1, ids);
                for stage in BuildStage::SCENE {
                    self.call(graph, Some(stage), &scene, None)?;
                }
            }
        }
        if let Some(rescale) = self.finish.rescale_passes().filter(|_| scaled) {
            graph.set_part(Part {
                uniform: Uniform::Scene,
                ..Part::VIEW
            });
            let scene = Targets::of(graph).color;
            self.call(graph, Some(BuildStage::Upscale), view, None)?;
            let from = Targets::of(graph);
            let ready = is_upscaled(graph, view, scene);
            create_targets(
                graph,
                ["view color", "view depth", "view object ids"],
                view.extent(),
                1,
                ids,
            );
            if ready && let Some(color) = from.color {
                graph.set_slot::<SceneColor>(color);
            } else {
                rescale.color(graph, "scale color", &from);
            }
            rescale.depth(graph, "scale depth", &from);
            rescale.ids(graph, "scale object ids", &from);
        } else if temporal {
            graph.set_part(Part {
                uniform: part.uniform,
                ..Part::VIEW
            });
            self.call(graph, Some(BuildStage::Upscale), view, None)?;
        }
        graph.set_part(Part::VIEW);
        if temporal && self.ids {
            let scene = Targets::of(graph);
            create_targets(graph, ID_NAMES, view.extent(), 1, true);
            self.call(graph, Some(BuildStage::ObjectIds), view, None)?;
            scene.set(graph);
        }
        self.call(graph, None, view, None)
    }

    /// The scene of a view that a feature draws for itself.
    fn capture(&self, graph: &mut RenderGraphBuilder) -> Result<(), FeatureFailure> {
        const NAMES: [&str; 3] = ["capture color", "capture depth", "object ids"];
        graph.set_part(Part::VIEW);
        create_targets(graph, NAMES, self.view.extent(), 1, false);
        for stage in BuildStage::SCENE {
            self.call(graph, Some(stage), self.view, None)?;
        }
        Ok(())
    }

    /// The scene with several samples (DECISIONS.md #130, #133).
    fn multisampled(
        &self,
        graph: &mut RenderGraphBuilder,
        scene: &ViewDesc,
        resolve: &crate::finish::Passes<1>,
        names: [&'static str; 3],
        part: Part,
    ) -> Result<(), FeatureFailure> {
        let size = scene.extent();
        // Depth with one sample, of everything: for `BuildStage::Lighting`, for who cannot draw into the
        // samples, and for all that comes after the scene. Culled when none of them is there.
        let single = scene.with_samples(1);
        create_targets(graph, names, size, 1, self.ids);
        graph.set_needed(Some(std::any::TypeId::of::<crate::SceneDepth>()));
        let depth = self.call(graph, Some(BuildStage::Depth), &single, None);
        graph.set_needed(None);
        depth?;
        self.call(graph, Some(BuildStage::Lighting), &single, None)?;
        let one = Targets::of(graph);
        create_targets(
            graph,
            ["samples color", "samples depth", "samples object ids"],
            size,
            scene.samples(),
            self.ids,
        );
        let samples = Part {
            uniform: Uniform::Samples,
            ..part
        };
        graph.set_part(samples);
        self.call(graph, Some(BuildStage::Depth), scene, Some(true))?;
        self.call(graph, Some(BuildStage::Opaque), scene, Some(true))?;
        let several = Targets::of(graph);
        one.set(graph);
        resolve.samples(graph, size, &several);
        graph.set_part(part);
        self.call(graph, Some(BuildStage::Opaque), &single, Some(false))
    }
}

struct RecordingFrame {
    sink: Sink,
    passes: Vec<crate::graph::PassDecl>,
    views: Vec<ViewDesc>,
    offsets: Vec<[u32; 3]>,
    input: FrameInput,
    table: FrameTable,
    textures: Vec<Option<TextureView>>,
    buffers: Vec<Option<Buffer>>,
    bindings: Vec<Vec<BindGroup>>,
    ring: RingBindings,
    state: crate::graph::StateCounters,
    failure: std::sync::Mutex<Option<(usize, RenderError)>>,
}

impl RecordingFrame {
    fn record(
        &self,
        index: usize,
        slot: usize,
        encoder: &mut CommandEncoder,
    ) -> Result<(), RenderError> {
        let pass = self
            .passes
            .get(index)
            .ok_or(RenderError::invalid("graph", "missing pass"))?;
        let _pass = Scope::new(&self.sink, pass.name);
        let view = pass.view.and_then(|v| self.views.get(v.0 as usize));
        // As the pass was built with it.
        let scene = view.filter(|_| pass.part.scene).map(ViewDesc::internal);
        let ctx = PassContext {
            pass,
            view: scene.as_ref().or(view),
            view_offset: pass
                .view
                .and_then(|v| self.offsets.get(v.0 as usize).copied())
                .and_then(|offsets| offsets.get(pass.part.uniform as usize).copied())
                .unwrap_or(0),
            input: &self.input,
            frame: &self.table,
            textures: &self.textures,
            buffers: &self.buffers,
            bind_groups: self
                .bindings
                .get(slot)
                .ok_or(RenderError::invalid("graph", "missing bindings"))?,
            ring: self.ring,
            state: &self.state,
        };
        record_pass(pass, &ctx, &self.textures, encoder)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::{AssetState, ImageData, ImageFormat, MeshData, RenderTextureDesc, SceneCommands};
    use pragma_math::Vec3;
    use pragma_rhi::pragma_core::jobs::PoolConfig;
    use pragma_rhi::pragma_core::tasks::AsyncConfig;
    use pragma_rhi::{Instance, InstanceDescriptor};

    fn image() -> ImageData {
        ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![255; 4]).unwrap()
    }

    /// The device is lost while the commands of assets are carried out: none of them is lost with it.
    #[test]
    fn asset_commands_outlive_a_device_that_is_lost_among_them() {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let mut renderer =
            Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new()).unwrap();
        let mut input = FrameInput::fixed(0, 0.1);
        let give = |renderer: &mut Renderer, f: &dyn Fn(&mut SceneCommands)| {
            let mut commands = renderer.commands();
            f(&mut commands);
            renderer.apply(commands).unwrap();
        };
        // Changed and made off the frame, both on their way when the device goes.
        let mut commands = renderer.commands();
        let changed = commands.add_texture(image());
        let made = commands.add_texture_async(&executor, || Ok(image()));
        renderer.apply(commands).unwrap();
        renderer.render(&pool, &input).unwrap();
        while renderer.ready_assets() == 0 {
            std::thread::yield_now();
        }
        let mut commands = renderer.commands();
        let first = commands.add_texture(image());
        let mesh = commands.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
        let view = commands.add_render_texture(RenderTextureDesc::new(8, 8));
        commands.remove_texture(changed);
        let last = commands.add_texture(image());
        renderer.apply(commands).unwrap();

        renderer.device.simulate_device_loss();
        input = input.next(0.1).with_ready_assets(renderer.ready_assets());
        // Twice: first at what was made off the frame, then at the first of the commands.
        for _ in 0..2 {
            let mut report = FrameReport::new(1);
            let ended = renderer.extract(&input, &mut report, &mut Fnv::new());
            assert!(ended.unwrap_err().is_device_lost());
            input = input.with_ready_assets(0);
        }
        // What comes later comes after them.
        give(&mut renderer, &|c| c.remove_texture(last));
        renderer.recover(&adapter).unwrap();
        let report = renderer.render(&pool, &input.next(0.1)).unwrap();
        assert_eq!(report.warnings, []);
        let state = |id| renderer.assets().texture_state(id);
        assert_eq!(state(made), Some(AssetState::Ready));
        assert_eq!(state(first), Some(AssetState::Ready));
        assert_eq!(state(view), Some(AssetState::Ready));
        assert_eq!(renderer.assets().mesh_state(mesh), Some(AssetState::Ready));
        assert_eq!((state(changed), state(last)), (None, None));
    }

    /// What did not fit is there once the renderer made room, without the program giving it again.
    #[test]
    fn what_did_not_fit_comes_with_the_room() {
        let instance = Instance::new(&InstanceDescriptor {
            null: pragma_rhi::NullConfig {
                memory_budget: 100 << 20,
                ..Default::default()
            },
            ..InstanceDescriptor::null()
        });
        let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
        let adapter = instance.adapters().remove(0);
        let mut renderer =
            Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new()).unwrap();
        let mut commands = renderer.commands();
        let [first, second] = [0; 2].map(|_| {
            let bytes = vec![255; 3000 * 3000 * 4];
            commands
                .add_texture(ImageData::new(ImageFormat::Rgba8Unorm, 3000, 3000, bytes).unwrap())
        });
        renderer.apply(commands).unwrap();
        let mut input = FrameInput::fixed(0, 0.1);
        let report = renderer.render(&pool, &input).unwrap();
        let failed = |w: &RenderWarning| matches!(w, RenderWarning::AssetFailed { .. });
        assert_eq!(report.warnings.iter().filter(|w| failed(w)).count(), 1);
        let state = |renderer: &Renderer, id| renderer.assets().texture_state(id);
        assert_eq!(state(&renderer, first), Some(AssetState::Ready));
        assert_eq!(state(&renderer, second), Some(AssetState::Failed));
        let mut commands = renderer.commands();
        commands.remove_texture(first);
        renderer.apply(commands).unwrap();
        input = input.next(0.1);
        renderer.render(&pool, &input).unwrap();
        renderer.make_room().unwrap();
        assert_eq!(state(&renderer, second), Some(AssetState::Ready));
        input = input.next(0.1);
        assert_eq!(renderer.render(&pool, &input).unwrap().warnings, []);
    }

    /// The pages of meshes that are gone, and a ring that one frame made large, go at once when memory is short.
    #[test]
    fn making_room_gives_back_what_is_empty() {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
        let mut renderer =
            Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new()).unwrap();
        let mut input = FrameInput::fixed(0, 0.1);
        let mut frame = |renderer: &mut Renderer| {
            input = input.next(0.1);
            renderer.render(&pool, &input).unwrap();
        };
        let used = |renderer: &Renderer| {
            let device = renderer.device();
            device.allocated_bytes().unwrap() - device.upload_stats().allocated
        };
        frame(&mut renderer);
        let before = used(&renderer);
        let count = 30_000u32;
        let corners = (0..count).map(|i| Vec3::new((i % 7) as f32, (i % 5) as f32, i as f32));
        let mesh = MeshData::new(corners.collect(), (0..count).collect()).unwrap();
        let mut commands = renderer.commands();
        let mesh = commands.add_mesh(mesh);
        renderer.apply(commands).unwrap();
        frame(&mut renderer);
        assert!(used(&renderer) > before + (1 << 20));
        let mut commands = renderer.commands();
        commands.remove_mesh(mesh);
        renderer.apply(commands).unwrap();
        frame(&mut renderer);
        let large = 64 << 20;
        for slot in &mut renderer.ring_slots {
            slot.ensure(&mut renderer.device, &renderer.layouts, large)
                .unwrap();
        }
        assert!(used(&renderer) > before + large);
        renderer.make_room().unwrap();
        assert_eq!(used(&renderer), before);
        assert_eq!(renderer.device().upload_stats().allocated, 0);
        frame(&mut renderer);
    }

    /// A recording that is full ends with the frames that it has. The pictures go on.
    #[test]
    fn a_full_recording_ends_and_the_frames_go_on() {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
        let mut renderer =
            Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new()).unwrap();
        renderer
            .add_offscreen_surface(&SurfaceDesc::default())
            .unwrap();
        let mut input = FrameInput::fixed(0, 0.1);
        let mut frame = |renderer: &mut Renderer| {
            input = input.next(0.1);
            renderer.render(&pool, &input).unwrap().warnings
        };
        renderer.start_recording();
        assert_eq!(frame(&mut renderer), []);
        assert_eq!(frame(&mut renderer), []);
        renderer.recording.as_mut().unwrap().fill();
        let told = frame(&mut renderer);
        assert!(
            matches!(
                told[..],
                [RenderWarning::RecordingEnded {
                    frames: 2,
                    error: RenderError::LimitExceeded { .. }
                }]
            ),
            "{told:?}"
        );
        assert_eq!(frame(&mut renderer), []);
        renderer.record_input(b"nobody records").unwrap();
        let recorded = renderer.finish_recording().unwrap();
        assert_eq!(recorded.frames().len(), 2);
        assert!(crate::FrameRecorder::read(&recorded.write().unwrap()).is_ok());
        assert!(renderer.finish_recording().is_none());
    }
}
