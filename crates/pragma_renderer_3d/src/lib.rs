//! 3D rendering for the pragma renderer.
//!
//! **Status: editor slices R1 and R3** (roadmap): the 3D scene with its final data formats and a simple
//! renderer behind them.
//!
//! - **The scene** ([`Scene3d`], feature `"3d"`): mesh instances, cameras and lights fed by
//!   [`Scene3dCommands`]; `f64` positions uploaded camera-relative in `f32`, reversed-Z depth with
//!   an infinite far plane (DECISIONS.md #29); a view per active camera; one directional light, any
//!   number of point and spot lights in clusters ([`LightSettings`], DECISIONS.md #86, #87) and a simple lit metallic-roughness material with hemisphere ambient from the sky; a gradient
//!   sky or a clear color behind.
//! - **From light to the screen**: lux, lumens and nits; [`Exposure`] by EV100 or a [`PhysicalCamera`]; a tone
//!   curve for each camera ([`Camera::tonemapping`]); exponential height [`Fog`] (DECISIONS.md #111 to #114).
//! - **Levels of detail**: a mesh with coarser levels
//!   ([`MeshData::with_lods`](pragma_renderer_core::MeshData::with_lods)) is drawn by its size in each
//!   view, with a dithered cross-fade ([`LodSettings`], DECISIONS.md #92 to #95).
//! - **Extension points** (DECISIONS.md #96 to #106, guide in `docs/extensions.md`): light for each pixel
//!   ([`LightingInput`]), geometry that is no mesh ([`SceneGeometry`]), material types ([`MaterialType`]),
//!   and what the scene has ([`SceneData`], [`VisibleObjects`]).
//! - **Debug drawing** ([`DebugLines`], feature `"debug"`): lines, arrows, boxes, spheres,
//!   circles and capsules from [`DebugCommands`], depth-tested or over the scene, and an infinite
//!   [`Grid`] as a debug shape — what the engine's `DebugDraw` draws through.
//!
//! - **Picking and outlines** (R3, DECISIONS.md #57): [`MeshInstance::object`] is drawn into the
//!   object-id target of cameras with [`Camera::object_ids`] (and of picked views);
//!   [`DebugView::ObjectIds`] shows it in false colors; [`SelectionOutline`] (feature
//!   `"outline"`) outlines groups of objects set with [`OutlineCommands`].
//!
//! - **Holes and transparency** ([`MaterialDesc::alpha`](pragma_renderer_core::MaterialDesc::alpha),
//!   DECISIONS.md #169), and **shadows** of the sun, of point and of spot lights with a budget
//!   ([`ShadowSettings`], DECISIONS.md #170, #171): off until a light asks for them.
//!
//! The rest of M5 replaces the internals without changing this API (`docs/architecture.md` §6).
//!
//! ```
//! use pragma_renderer_3d::{Camera, DebugCommands, DebugLines, Grid, MeshInstance, Scene3d, Scene3dCommands};
//! use pragma_renderer_core::pragma_math::{DVec3, Vec3};
//! use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
//! use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
//! use pragma_renderer_core::{
//!     FrameInput, LargeTransform, MaterialDesc, MeshData, RenderTarget, Renderer,
//!     RendererDescriptor, SurfaceDesc,
//! };
//!
//! let instance = Instance::new(&InstanceDescriptor::null());
//! let adapter = instance.adapters().remove(0);
//! let features: Vec<Box<dyn pragma_renderer_core::RenderFeature>> =
//!     vec![Box::new(Scene3d::new()), Box::new(DebugLines::new())];
//! let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
//! let window = renderer.add_surface(
//!     instance.create_null_surface(64, 64)?,
//!     &SurfaceDesc { width: 64, height: 64, ..SurfaceDesc::default() },
//! )?;
//!
//! let mut commands = renderer.commands();
//! let mesh = commands.add_mesh(MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2])?);
//! let material = commands.add_material(MaterialDesc::default());
//! commands.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
//! let _camera = commands.spawn_camera(Camera {
//!     position: DVec3::new(0.0, 0.0, 3.0),
//!     ..Camera::new(RenderTarget::Surface(window))
//! });
//! commands.debug_grid(Grid::default());
//! renderer.apply(commands)?;
//!
//! let pool = ThreadPool::new(PoolConfig::default().with_workers(1))?;
//! let report = renderer.render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))?;
//! assert!(report.presented());
//! assert_eq!((report.counters.views, report.counters.draws, report.counters.instances), (1, 1, 1));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![forbid(unsafe_code)]

use pragma_renderer_core::ShaderPackage;

mod ambient_occlusion;
mod atmosphere;
mod batch;
mod data;
mod debug;
mod extras;
mod forward;
mod geometry;
mod groups;
mod heavens;
mod impostors;
mod inputs;
mod lights;
mod lod;
mod material;
mod material_type;
mod material_types;
mod morphs;
mod motion;
mod night;
mod night_sky;
mod object;
mod outline;
mod patterns;
mod pipelines;
mod probes;
mod quality;
mod registry;
mod rich;
mod scene;
mod shadow_fit;
mod shadows;
mod sky_tables;
mod soft_sun;
#[cfg(test)]
#[path = "../../pragma_renderer_core/tests/support/spirv.rs"]
#[allow(clippy::arithmetic_side_effects)]
mod spirv;
mod stars;
mod surroundings;
mod visibility;

pub use ambient_occlusion::{AmbientOcclusion, AmbientOcclusionQuality, AmbientOcclusionSettings};
pub use atmosphere::Atmosphere;
pub use data::{SCENE_DATA_VERSION, SceneData, SceneLayouts, SceneView};
pub use debug::{DebugCommands, DebugDraw, DebugLines, DebugShape, Grid};
pub use forward::{DepthPrepass, Scene3d};
pub use geometry::{GeometryFeature, GeometryPass, GeometryPassKind, SceneGeometry};
pub use groups::{GroupInstance, InstanceGroup, InstanceGroupId};
pub use heavens::{Heavens, SkyPlace, SkyTime};
pub use impostors::ImpostorSettings;
pub use inputs::LightingInput;
pub use lights::LightSettings;
pub use lod::LodSettings;
pub use material_type::{
    MaterialProgram, MaterialShading, MaterialType, MaterialTypeError, MaterialTypeId,
    MaterialTypeState, MaterialTypeStates, MaterialVariant,
};
pub use night::{MilkyWay, Moon, NightSky, Stars};
pub use object::DrawObject;
pub use outline::{
    MAX_OUTLINE_WIDTH, OUTLINE_GROUPS, Outline, OutlineCommand, OutlineCommands, SelectionOutline,
};
pub use patterns::{LightPattern, PatternSettings};
pub use probes::{ProbeId, ProbeRefresh, ProbeSettings, ReflectionProbe};
pub use quality::{DrawnQuality, PbrSettings, PbrTier, QualityMode, QualityState, QualityStates};
pub use scene::{
    Background, Camera, CameraId, Command3d, DebugView, DirectionalLight, Environment, Exposure,
    Fog, FogColor, Light, LightId, MaterialTypeCommand, MeshInstance, MeshInstanceId,
    PhysicalCamera, PointLight, Projection, Scene3dCommands, Sky, SpotLight, StarsCommand,
    Surroundings, SurroundingsImage,
};
pub use shadows::ShadowSettings;
pub use stars::{Star, StarCatalogue, generated_milky_way};
pub use surroundings::SurroundingsSettings;
pub use visibility::{CullSettings, VisibleInView, VisibleObjects};

/// The shader modules of the 3D path. `pragma::scene3d`, `pragma::draw3d` and `pragma::lights` are for other shaders
/// to import: add this package next to an own one that does (`docs/shaders.md`).
///
/// ```
/// use pragma_renderer_core::ShaderLibrary;
///
/// let mut library = ShaderLibrary::new();
/// library.add_package(&pragma_renderer_3d::SHADERS)?;
/// assert!(library.dependencies("pragma::lit").any(|name| name == "pragma::draw3d"));
/// # Ok::<(), pragma_renderer_core::ShaderError>(())
/// ```
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// The renderer core this crate is built on.
pub use pragma_renderer_core;
