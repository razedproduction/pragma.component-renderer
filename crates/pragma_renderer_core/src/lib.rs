//! The foundation of the pragma renderer: the [`Renderer`], the render graph, render features,
//! the frame loop, GPU data, shaders and assets.
//!
//! **M1 render core and editor slices R1–R3 and E4.** Use [`Renderer::render_into`]
//! to reuse caller-owned report storage. The graph uses [`pragma_rhi::CommandGraph::record_into`]
//! and [`pragma_rhi::Device::submit_ref`] from pragma_rhi 1.1.0.
//!
//! - **[`Renderer`]**: the `pragma_rhi` device, several window surfaces, frames in flight;
//!   [`Renderer::render`] turns a [`FrameInput`] into a [`FrameReport`] with a
//!   [`FrameOutcome`] — surface errors skip a frame, never fail it (DECISIONS.md #15).
//! - **The render graph** ([`RenderGraphBuilder`]): raster, compute and transfer passes over
//!   versioned virtual textures and buffers; ordering and lifetimes derived from the versions,
//!   validation with typed [`RenderGraphError`]s, culling of passes nothing consumes, imported
//!   history resources, DOT and Mermaid export (DECISIONS.md #12). Declarations are refreshed
//!   each frame. Cached schedules record in parallel and submit in registration order.
//!   Transient storage is reused across disjoint lifetimes and frames.
//! - **Render features** ([`RenderFeature`]): the extension point; features meet on blackboard
//!   [`Slot`]s ([`SceneColor`], [`SceneDepth`], [`Output`]) and the bind group convention
//!   ([`gpu::group`]), with criticality and quarantine (DECISIONS.md #13, #15).
//! - **Commands** ([`SceneCommands`]): scene and asset changes as plain data with ids reserved
//!   when recorded ([`IdSpace`]), applied at the frame's extract stage (DECISIONS.md #11, #30).
//! - **GPU data**: the bind group convention ([`BindLayouts`]) and the per-frame [`Ring`] bound
//!   with dynamic offsets (DECISIONS.md #17).
//! - **Assets**: [`MeshId`], [`TextureId`], [`MaterialId`]; validated [`MeshData`] and
//!   [`ImageData`]; uploads; fallback textures (architecture §11).
//! - **Shaders** ([`ShaderLibrary`]): Slang modules shipped with the SPIR-V compiled from them
//!   ([`ShaderPackage`]); no compiler at run time. With the cargo feature `hot-reload`,
//!   `Renderer::reload_shader_module` runs a developer's `slangc` (DECISIONS.md #66, #67).
//! - **Views on render textures** ([`RenderTarget::Texture`],
//!   [`SceneCommands::add_render_texture`]): texture assets that views render into before every
//!   surface — the editor's viewport panels (DECISIONS.md #57).
//! - **Object ids and picking**: the [`SceneObjectIds`] target of views that ask for it
//!   ([`ViewDesc::with_object_ids`], [`PrepareContext::object_index`]) and the asynchronous
//!   [`Renderer::pick`], answered in [`FrameReport::picks`] (DECISIONS.md #36, #57).
//! - **Large worlds**: `pragma_math`'s [`LargeTransform`] (`f64` translation), camera-relative uploads and
//!   reversed-Z depth (DECISIONS.md #29).
//!
//! The crate re-exports the [`pragma_rhi`] it is built with (which re-exports its
//! `pragma_core`) and the [`pragma_math`] it uses.
//!
//! ```
//! use pragma_renderer_core::{FrameInput, Renderer, RendererDescriptor, SurfaceDesc};
//! use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
//! use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
//!
//! let instance = Instance::new(&InstanceDescriptor::null());
//! let adapter = instance.adapters().remove(0);
//! let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
//! let surface = instance.create_null_surface(320, 240)?;
//! renderer.add_surface(surface, &SurfaceDesc { width: 320, height: 240, ..SurfaceDesc::default() })?;
//! let pool = ThreadPool::new(PoolConfig::default())?;
//! let mut input = FrameInput::fixed(0, 1.0 / 60.0);
//! for _ in 0..3 {
//!     assert!(renderer.render(&pool, &input)?.presented());
//!     input = input.next(1.0 / 60.0);
//! }
//! renderer.wait_idle()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![forbid(unsafe_code)]

mod assets;
mod capture;
pub mod clusters;
mod color;
mod commands;
mod cull;
mod draw_state;
mod error;
mod exposure;
mod feature;
mod finish;
mod frame;
pub mod gpu;
mod graph;
mod ids;
mod later;
mod memory;
mod mesh_pool;
mod work;
pub use mesh_pool::{VertexPool, VertexRegion};
mod modules;
mod pick;
mod pipeline;
pub use pipeline::{PendingPipeline, PipelineCache, PipelineKey, PipelineStage, PrewarmProgress};
mod quality;
pub use quality::QualityLevel;
mod renderer;
mod replay;
mod runtime;
#[cfg(feature = "hot-reload")]
pub use runtime::ShaderJob;
pub use runtime::{RuntimePipeline, ShaderCode};
mod requirements;
mod resident;
mod resolution;
pub use replay::{FrameRecorder, RecordedFrame, ReplayEvent};
mod shader;
#[cfg(feature = "hot-reload")]
mod slangc;
#[cfg(feature = "hot-reload")]
pub use slangc::SlangCompiler;
mod spatial;
mod uploads;
mod view;

pub use assets::{
    AlphaMode, AssetChanges, AssetError, AssetState, Assets, GpuMesh, GpuMeshLod, GpuMorphs,
    GpuTexture, ImageData, ImageFormat, MaterialDesc, MaterialEntry, MaterialLayers, MeshData,
    MeshLod, MorphTarget, RENDER_TEXTURE_FORMAT, ReloadAsset, RenderTextureDesc, Retention,
    TextureFilter, TextureSampler, TextureWrap,
};
pub use color::LinearRgba;
pub use commands::SceneCommands;
pub use cull::{
    CullCounts, FrameVolume, ImpostorCounts, LightCounts, LocalVolume, LodCounts, RenderLayers,
    ShadowCounts, ViewVolume,
};
pub use draw_state::DrawState;
pub use error::RenderError;
pub use exposure::{AutoExposure, ExposureCurve};
pub use feature::{
    BuildStage, Criticality, ExtractContext, InitContext, OffscreenView, OverlayTarget,
    PrepareContext, RenderFeature,
};
pub use finish::AntiAliasingState;
pub use frame::{
    FrameCounters, FrameInput, FrameOutcome, FrameReport, MAX_WARNINGS, ProfileScope, ProfileSink,
    RenderSettings, RenderWarning, SettingNeeds, SettingsState, SkipReason, SurfaceOutcome,
};
pub use gpu::{
    BindLayouts, ByteWriter, DRAW_WINDOW, FrameTable, OBJECT_SIZE, Ring, RingAlloc, RingUse,
};
pub use graph::{
    BufferDesc, ColorLoad, ComputePassBuilder, DepthLoad, GraphBindGroup, GraphBinding,
    GraphBuffer, GraphTexture, ImportedTexture, LastExposure, Output, PassContext, PassKind,
    RasterPass, RenderGraph, RenderGraphBuilder, RenderGraphError, SceneBloom, SceneColor,
    SceneDepth, SceneMotion, SceneNormals, SceneObjectIds, Slot, SurroundingLight, TextureDesc,
    TransferPass, ViewExposure,
};
pub use ids::{IdSpace, IdTable, MaterialId, MeshId, ObjectId, RawId, SurfaceId, TextureId};
pub use memory::{SpareMemory, spare_memory};
pub use pick::{OBJECT_ID_FORMAT, PickRequest, PickResult};
/// The transform of every positioned object (DECISIONS.md #29): `pragma_math`'s.
pub use pragma_math::LargeTransform;
pub use renderer::{
    BindingBudget, DISPLAY_BLEND, HdrImage, OFFSCREEN_FORMAT, Renderer, RendererDescriptor,
    SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, SCENE_MOTION_FORMAT, SCENE_NORMALS_FORMAT, Screenshot,
    SurfaceDesc,
};
pub use requirements::{DeviceRequirements, ReducedLimit};
pub use resident::{ResidentBuffer, ResidentPart, ResidentSync};
pub use resolution::{
    DynamicResolution, DynamicResolutionSettings, RenderResolution, ResolutionScale,
};
pub use shader::{
    SHADERS, SLANG_VERSION, ShaderDef, ShaderDiagnostic, ShaderError, ShaderLibrary, ShaderPackage,
    ShaderSeverity, ShaderVariant,
};
pub use spatial::{
    CELL_SIZE, Cell, Listed, MAX_FRAME_DEPTH, Places, SpatialFrame, SpatialFrameId, cell_centre,
};
pub use view::{AntiAliasing, RenderTarget, Tonemapping, VIEW_UNIFORM_SIZE, ViewDesc, ViewIndex};
pub use work::{WorkCounts, WorkSettings};

/// The `pragma_rhi` this crate is built with; `pragma_rhi::pragma_core` is the matching
/// `pragma_core`. Naming them through this re-export keeps the versions equal.
///
/// ```
/// use pragma_renderer_core::pragma_rhi::{Backend, Instance, InstanceDescriptor};
///
/// let instance = Instance::new(&InstanceDescriptor::null());
/// assert!(instance.adapters().iter().any(|adapter| adapter.info().backend == Backend::Null));
/// ```
pub use pragma_rhi;

/// The `pragma_math` this crate is built with: positions, rotations and projections in the
/// renderer's API are its types.
///
/// ```
/// use pragma_renderer_core::pragma_math::{DVec3, Quat};
///
/// let up = Quat::IDENTITY * pragma_renderer_core::pragma_math::Vec3::Y;
/// assert_eq!(up.y, 1.0);
/// assert_eq!(DVec3::ZERO.x, 0.0);
/// ```
pub use pragma_math;
