//! The 3D path: the scene tables, views from cameras, the lit opaque pass and the sky.

use std::collections::HashMap;
use std::f32::consts::FRAC_PI_2;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pragma_math::{Affine3, DIsometry3, DVec3, Mat4, Quat, Vec3, scalar};
use pragma_renderer_core::clusters::SceneLights;
use pragma_renderer_core::pragma_rhi::pragma_core::tasks::Executor;
use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindingResource, Buffer,
    BufferBinding, BufferDescriptor, BufferUsages, Device, DeviceFeatures, Limits, RenderPass,
    RhiError,
};
use pragma_renderer_core::{
    AntiAliasing, BuildStage, ByteWriter, ColorLoad, Criticality, DepthLoad, DrawState,
    ExtractContext, GpuMesh, GraphBindGroup, GraphBinding, GraphTexture, IdTable, InitContext,
    LinearRgba, MaterialId, MeshId, ObjectId, PassContext, PrepareContext, QualityLevel,
    RasterPass, RenderError, RenderFeature, RenderGraphBuilder, RenderResolution, RenderSettings,
    RingUse, SCENE_NORMALS_FORMAT, SceneColor, SceneDepth, SceneMotion, SceneNormals,
    SceneObjectIds, SettingNeeds, TextureDesc, ViewDesc, ViewIndex,
};

use crate::QualityMode;
use crate::ambient_occlusion::AmbientOcclusionSettings;
use crate::atmosphere::{Aerial, Atmosphere, Daylight};
use crate::batch::{Batch, BatchTable, Casting, Key};
use crate::data::{
    Draw, LAMPS_AT, SCENE_SIZE, SCENE_STRIDE, SceneData, SceneLayouts, SceneSlot, ViewDraws,
};
use crate::extras::{Extra, ExtraOf, Extras, Lighting, MaterialValue, NormalsCut, When};
use crate::geometry::{GeometryPassKind, Meshes, PassShape, draw_geometry};
use crate::groups::{GroupCommand, Groups, InstanceGroupId, Lost, Parts};
use crate::impostors::{ImpostorSettings, Impostors};
use crate::inputs::{
    InputBindings, LightingInput, Plain, Rich, RichBindings, ShadowAtlas, ShadowBindings,
    SoftShadow, SurroundingsBindings, ViewInputs,
};
use crate::lights::{Clusters, LightSettings, Lights};
use crate::lod::LodSettings;
use crate::material::{Cut, MaterialLayouts, Materials, Shaded};
use crate::material_type::{MapPipelines, MaterialType, MaterialTypeId, MaterialTypeStates};
use crate::material_types::{MaterialTypes, Passes};
use crate::morphs::{Drawn, MorphCommand, Morphs};
use crate::motion::{Motion, Now, ViewMotion};
use crate::night::{Moonlight, NightSky, brighter, matters, over_horizon};
use crate::night_sky::{NightDrawer, NightParams, stars_seen};
use crate::object::{DrawObject, distance_limit, frame_box, posed_bounds, sphere};
use crate::patterns::{PatternSettings, Patterns};
use crate::pipelines::{DEPTH_BIT, Pipelines, WIRE_BINDING, WIRE_PLACE, debug_index, pass_bit};
use crate::probes::{ProbeId, ProbeSettings, Probes, eye};
use crate::quality::{
    BuiltPasses, DrawnQuality, MODES, Mode, Modes, PassWindow, PbrSettings, PbrTier, QualityStates,
};
use crate::rich::RichViews;
use crate::scene::PaletteCommand;
use crate::scene::{
    Background, Camera, CameraId, Command3d, DebugView, DirectionalLight, Environment, Exposure,
    Fog, FogColor, LightId, MaterialTypeCommand, MeshInstance, MeshInstanceId, StarsCommand,
    Surroundings,
};
use crate::shadows::{ShadowSettings, ShadowWork, Shadows, Views};
use crate::sky_tables::{AirParams, SkyTable, SkyTables};
use crate::soft_sun::SoftSun;
use crate::stars::StarCatalogue;
use crate::surroundings::{SurroundingsMaps, SurroundingsSettings, ground_of};
use crate::visibility::{CullSettings, Item, Owner, Query, Shared, VisibleObjects};

/// Whether opaque objects draw their depth alone first, so that only what is seen is lit. A setting:
/// [`Renderer::apply_settings`](pragma_renderer_core::Renderer::apply_settings). The picture is the
/// same either way.
///
/// It draws every triangle twice to light each pixel once: worth it where many surfaces are behind
/// each other and lighting is expensive, a loss where triangles are small and many.
///
/// ```
/// use pragma_renderer_3d::DepthPrepass;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // For measurements.
/// settings.set(DepthPrepass::Off);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum DepthPrepass {
    /// In the views whose pixels cost the most: those that point or spot lights reach, those with
    /// shadows, and all in the light of [`Surroundings`](crate::Surroundings). The first lamp that
    /// comes into view turns it on.
    #[default]
    Auto,
    /// Objects are lit as they are drawn, roughly from front to back.
    Off,
    /// A pass for the depth comes before, in every view.
    On,
}

/// An id to give back when the frame's commands are through: every kind has its own.
#[derive(Debug, Clone, Copy)]
enum Despawned {
    Mesh(MeshInstanceId),
    Group(InstanceGroupId),
    Camera(CameraId),
    Light(LightId),
    Probe(ProbeId),
}

/// The built-in 3D path as a render feature (`"3d"`, essential): the scene of mesh instances,
/// cameras and lights fed by [`Scene3dCommands`](crate::Scene3dCommands); a view per active
/// camera; a lit opaque pass into [`SceneColor`] and [`SceneDepth`] (reversed-Z) with the sky
/// behind it.
///
/// The slice's internals (editor slice R1): one directional light, point and spot lights in clusters
/// ([`LightSettings`]), the simple lit material, instanced batches sorted by textures and mesh. The scene format — `f64` positions, spatial
/// frames, reversed-Z depth — is the final one (DECISIONS.md #29, #73). Objects stay on the device:
/// a frame costs what changed in it. Each view draws only what it can see ([`CullSettings`]), and
/// [`VisibleObjects`] says what that was.
///
/// ```
/// use pragma_renderer_3d::Scene3d;
/// use pragma_renderer_core::{Renderer, RendererDescriptor};
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let renderer = Renderer::new(&adapter, &RendererDescriptor::default(), vec![Box::new(Scene3d::new())])?;
/// assert_eq!(renderer.features().collect::<Vec<_>>(), [("3d", false)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct Scene3d {
    palettes: HashMap<MeshInstanceId, Vec<Affine3>>,
    pending_palette: Vec<Affine3>,
    instances: IdTable<MeshInstanceId, Entry>,
    groups: Groups,
    morphs: Morphs,
    /// The pictures of meshes that are far away, and whether the batches were filled again.
    impostors: Impostors,
    refilled: bool,
    /// Whether this frame writes vertices of shapes.
    morphing: bool,
    cameras: IdTable<CameraId, Camera>,
    lights: Lights,
    environment: Environment,
    pipelines: Option<Pipelines>,
    /// By the revision of the mesh, and where its vertices are.
    wires: HashMap<(u64, u64, Option<Buffer>), Wire>,
    materials: Materials,
    slots: Vec<SceneSlot>,
    /// This frame's views.
    views: Vec<ViewEntry>,
    draws: DrawList,
    batches: BatchTable,
    /// Shared with the frame table between frames, and held here alone while it changes.
    visible: Option<Arc<Shared>>,
    /// Kept for their memory.
    queries: Vec<(CameraId, Query)>,
    scene_bytes: Vec<u8>,
    /// The tables of the views with shadows, one after the other.
    shadow_tables: Vec<u8>,
    changed_meshes: Vec<MeshId>,
    types: MaterialTypes,
    passes: Arc<BuiltPasses>,
    window: PassWindow,
    modes: Modes,
    extras: Extras,
    maps: MapPipelines,
    with_inputs: bool,
    inputs: Option<InputBindings>,
    shadows: Shadows,
    surroundings: SurroundingsMaps,
    probes: Probes,
    patterns: Patterns,
    /// Whether lights have some.
    patterned: bool,
    rich: RichViews,
    /// This frame's tables of the probes, a view after the other, and what the views read them with.
    probe_tables: Vec<u8>,
    enriching: Option<RichBindings>,
    motion: Motion,
    /// Somebody asked for the motion of a view in the last frame that was built.
    asked_motion: AtomicBool,
    /// The light of the atmosphere, and what it was found for.
    day: Option<(DayOf, Daylight)>,
    sky_tables: SkyTables,
    /// Given with [`Scene3dCommands::set_stars`](crate::Scene3dCommands::set_stars).
    stars: Option<Arc<StarCatalogue>>,
    night: NightDrawer,
    /// Whether this frame makes a part of them.
    gathers: bool,
    /// This frame's, for the views.
    surrounding: Option<SurroundingsBindings>,
    /// This frame's shadow passes, and what the views read them with.
    shadow_work: ShadowWork,
    receivers: Option<ShadowBindings>,
    soft_sun: SoftSun,
    /// Which settings of shadows each camera goes without, bits of `IGNORED`; and those of this frame.
    /// Commands for the environment and for the sun that are not finite.
    broken: (u32, u32),
    ignored: [Vec<(CameraId, u8)>; 2],
    /// The bytes of a table without cascades.
    soft_table: Vec<u8>,
    /// Somebody asked for normals in the last frame that was built, and there are pipelines for them now.
    asked_normals: AtomicBool,
    has_normals: bool,
    /// A view had inputs that this scene does not read.
    unread_inputs: AtomicBool,
    /// This frame's scene buffer, and those that were too small.
    scene: Option<SceneSlot>,
    old_scenes: Vec<Buffer>,
    despawned: Vec<Despawned>,
    /// Cameras whose views are forgotten.
    gone_cameras: Vec<CameraId>,
}

/// A mesh instance and what of it is on the device.
#[derive(Debug)]
struct Entry {
    instance: MeshInstance,
    draw: DrawObject,
    /// The material it holds, while it is drawn.
    material: Option<MaterialId>,
    /// What it is drawn with and the index of that batch, while it is drawn.
    batch: Option<(Key, u32)>,
    state: State,
    /// The joints of its palette, while it is drawn.
    joints: u32,
    /// Where they are in this frame's ring, while a view shows it.
    first_joint: u32,
    /// The revision of the mesh that visibility knows.
    mesh: u64,
    /// Whether it waits in [`DrawList::dirty`].
    dirty: bool,
    /// Whether it waits in [`DrawList::posed`].
    posed: bool,
    /// Whether it is in [`DrawList::aside`].
    aside: bool,
}

impl Entry {
    /// Before a command changes it.
    fn note(&self, id: MeshInstanceId, motion: &mut Motion) {
        if self.batch.is_some() {
            motion.moves(id, &self.instance.transform, self.instance.frame);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Drawn,
    /// Not visible.
    Hidden,
    /// Its mesh or material does not exist yet, or no more.
    Waiting,
    /// Its palette is missing or too short.
    NoPalette,
    /// It breaks a rule or a limit.
    Refused,
}

/// Which objects are drawn. Changed objects are found through `dirty`, so that a frame costs what
/// changed.
#[derive(Debug, Default)]
struct DrawList {
    dirty: Vec<MeshInstanceId>,
    /// Drawn instances with another pose.
    posed: Vec<MeshInstanceId>,
    /// What despawned instances held.
    gone: Vec<Entry>,
    /// Instances to write, by material and mesh.
    changed: Vec<((MaterialId, MeshId), MeshInstanceId)>,
    /// Drawn instances with a palette, and their joints.
    skinned: Vec<(MeshInstanceId, u32)>,
    /// `skinned` misses some or has some too many.
    skins_changed: bool,
    /// The joints of all drawn instances.
    joints: u64,
    /// Visible instances that are not drawn; they are looked at again when something changed.
    aside: Vec<MeshInstanceId>,
    /// The first reason for a refusal.
    refusal: Option<RenderError>,
    /// An instance that was drawn left its place after the refused ones were looked at.
    freed: bool,
    /// Materials that are gone or have other textures.
    moved: Vec<MaterialId>,
    /// The batches do not fit the assets.
    stale: bool,
    seen: Option<Seen>,
}

/// What may change whether an object can be drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    meshes: u64,
    materials: u64,
    frames: u64,
    vacancies: u64,
}

impl DrawList {
    /// While nothing is prepared: forgets what came and went without ever being on the device.
    fn tidy(&mut self, instances: &IdTable<MeshInstanceId, Entry>) {
        self.dirty.retain(|id| instances.contains(*id));
        self.posed.retain(|id| instances.contains(*id));
        self.gone.retain(|entry| {
            entry.draw.slot().is_some() || entry.material.is_some() || entry.batch.is_some()
        });
    }

    fn touch(&mut self, id: MeshInstanceId, entry: &mut Entry) {
        if !std::mem::replace(&mut entry.dirty, true) {
            self.dirty.push(id);
        }
    }

    /// Notes that a drawn instance has another palette.
    fn pose(&mut self, id: MeshInstanceId, entry: &mut Entry) {
        if entry.batch.is_some() && !std::mem::replace(&mut entry.posed, true) {
            self.posed.push(id);
        }
    }
}

/// What the wireframe needs of a mesh.
#[derive(Debug, Clone, Copy)]
struct Wire {
    group: BindGroup,
    place: Buffer,
    used: bool,
}

/// A view of this frame.
#[derive(Debug, Clone, Copy)]
struct ViewEntry {
    index: ViewIndex,
    /// The camera asks for a resolution out of its limits.
    stretched: bool,
    /// Where its scene uniform is.
    offset: u32,
    camera: CameraId,
    /// Where visibility keeps what it sees.
    state: usize,
    sky: bool,
    /// The display clear color.
    clear: LinearRgba,
    mode: DebugView,
    /// It shows something transparent.
    blends: bool,
    /// Whether its depth is drawn first.
    prepass: bool,
    fog: Option<ViewFog>,
    air: Option<Aerial>,
    /// [`ViewDesc::pre_exposure`].
    pre_exposure: f32,
    /// What the camera wants to be drawn in, and what it is drawn in.
    wanted: Mode,
    drawn: Mode,
    /// Whether it wants [`PbrTier::High`].
    high: bool,
    /// The most lights in a cluster of it.
    lights: u32,
    /// The bytes of its table of shadows in `Scene3d::shadow_tables`, if it has one.
    shadows: Option<(usize, usize)>,
    /// Whether the shadows of the sun get softer with the distance, and where its table without cascades is then.
    softens: bool,
    soft: Option<u64>,
    /// Where its table has the cells of its list.
    first_row: u32,
    /// How it gets its motion, in views that want it.
    motion: Option<ViewMotion>,
    /// How many stars it shows, the brightest first.
    stars: u32,
    /// Whether its ids are drawn at the end.
    late_ids: bool,
    /// Whether it shows patterns of lights or probes, or is [`PbrTier::High`]; and whether it shows probes.
    rich: bool,
    probes: bool,
    /// What a probe sees.
    capture: bool,
    /// What it wants with the settings that wait for their pipelines.
    next: Option<Next>,
}

/// A view with settings that wait for their pipelines (DECISIONS.md #207).
#[derive(Debug, Clone, Copy)]
struct Next {
    mode: Mode,
    high: bool,
    temporal: bool,
}

/// What the light of an atmosphere depends on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct DayOf {
    air: Option<Atmosphere>,
    /// Without its night: stars that turn change nothing here.
    environment: Environment,
    /// Above the air.
    sun: Option<DirectionalLight>,
    /// The Moon, and how large it is.
    moon: Option<(Moonlight, f32)>,
    /// Above the sea, in metres.
    height: f32,
}

impl DayOf {
    fn light(&self) -> Daylight {
        let Some(air) = &self.air else {
            // Without air they set as they go below the horizon, where there is a moon to take over.
            let size = Atmosphere::default().sun_size;
            let sun = self.sun.map(|sun| over_horizon(sun, size));
            let moon = self.moon.map(|(moon, size)| over_horizon(moon.light, size));
            return Daylight {
                environment: self.environment,
                sun: brighter(sun, moon),
                around: Vec3::ZERO,
            };
        };
        let mut day = air.daylight(&self.environment, self.sun.as_ref(), self.height);
        if let Some((moon, _)) = &self.moon
            && matters(moon, self.sun.as_ref())
        {
            air.with_moon(&mut day, &self.environment, &moon.light, self.height);
        }
        day
    }
}

/// The [`Fog`] of a view.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ViewFog {
    /// Up in the world, times the falloff.
    axis: Vec3,
    /// The logarithm of the density at the camera.
    density: f32,
    /// In nits.
    color: LinearRgba,
    start: f32,
}

impl ViewFog {
    /// The fog for a camera at `height` metres above the place where it has its density, `up` being
    /// the fog's own axis in the world.
    fn new(fog: &Fog, sky: LinearRgba, up: Vec3, height: f64) -> Self {
        let density = scalar::ln(f64::from(fog.density)) - f64::from(fog.falloff) * height;
        Self {
            axis: up * fog.falloff,
            // Outside of what `exp` can give in either direction, but finite for the shader.
            density: density.clamp(-1.0e9, 1.0e9) as f32,
            color: match fog.color {
                FogColor::Horizon => sky,
                FogColor::Nits(color) => color,
            },
            start: fog.start,
        }
    }
}

impl Scene3d {
    /// An empty scene.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of mesh instances, cameras and lights.
    #[must_use]
    pub const fn counts(&self) -> (usize, usize, usize) {
        (self.instances.len(), self.cameras.len(), self.lights.len())
    }

    /// The number of instance groups and of the instances in all of them.
    #[must_use]
    pub fn group_counts(&self) -> (usize, usize) {
        (self.groups.len(), self.groups.instances())
    }

    /// The scene with textures for [`LightingInput`](crate::LightingInput), which other features set.
    /// The pipelines for it are twice as many for the lit pass; views in which nothing is set are
    /// drawn as without.
    ///
    /// ```
    /// use pragma_renderer_3d::Scene3d;
    ///
    /// let scene = Scene3d::new().with_lighting_inputs();
    /// ```
    #[must_use]
    pub const fn with_lighting_inputs(mut self) -> Self {
        self.with_inputs = true;
        self
    }

    /// Adds a type of materials, before the scene goes to the renderer. Its pipelines are registered
    /// there and compiled by [`Renderer::prewarm`](pragma_renderer_core::Renderer::prewarm); until
    /// then its materials are drawn as built in, with the values of their
    /// [`MaterialDesc`](pragma_renderer_core::MaterialDesc).
    ///
    /// A type whose shader is missing or stale stays that way, and the frames warn of it.
    pub fn add_material_type(&mut self, kind: MaterialType) -> MaterialTypeId {
        let id = self.types.add(kind);
        if let Some(order) = self.types.order(id) {
            // Only fails without memory: then its materials have no maps.
            let _ = self.materials.set_kind(order, kind.maps);
        }
        id
    }

    /// The scene with threads to compile material types on that come while the program runs
    /// ([`Scene3dCommands::add_material_type`](crate::Scene3dCommands::add_material_type)), and what quality
    /// tiers, multisampling and another resolution need ([`PbrSettings`]): without them every view has
    /// the default quality, and the frames warn of it.
    ///
    /// ```
    /// use pragma_renderer_3d::Scene3d;
    /// use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
    /// use pragma_renderer_core::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
    ///
    /// let pool = ThreadPool::new(PoolConfig::default().with_workers(1))?;
    /// let executor = Executor::new(&pool, AsyncConfig::default())?;
    /// let scene = Scene3d::new().with_executor(&executor);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_executor(mut self, executor: &Executor) -> Self {
        self.types.set_executor(executor);
        self
    }

    /// The scene with a compiler for types from Slang text
    /// ([`MaterialProgram::from_slang`](crate::MaterialProgram::from_slang), cargo feature `hot-reload`).
    /// It runs on the threads of [`with_executor`](Self::with_executor).
    #[cfg(feature = "hot-reload")]
    #[must_use]
    pub fn with_shader_compiler(mut self, compiler: &pragma_renderer_core::SlangCompiler) -> Self {
        self.types.set_compiler(compiler);
        self
    }

    /// The scene buffer of `slot`, grown to hold `views` uniforms.
    fn scene_slot(
        &mut self,
        device: &mut Device,
        slot: usize,
        views: usize,
        layout: BindGroupLayout,
    ) -> Result<SceneSlot, RenderError> {
        // A bind group with lighting inputs may still refer to one, until the graph forgets it.
        self.old_scenes
            .retain(|&buffer| device.destroy_buffer(buffer).is_err());
        while self.slots.len() <= slot {
            let made = make_scene_slot(device, layout, 4)?;
            self.slots.push(made);
        }
        let current = *self
            .slots
            .get(slot)
            .ok_or(RenderError::out_of_memory(slot))?;
        let needed = views as u64;
        if needed <= current.views {
            return Ok(current);
        }
        let grown = make_scene_slot(device, layout, needed.max(current.views.saturating_mul(2)))?;
        let _ = device.destroy_bind_group(current.group);
        self.old_scenes.push(current.buffer);
        if let Some(entry) = self.slots.get_mut(slot) {
            *entry = grown;
        }
        Ok(grown)
    }

    /// Finds again whether `id` can be drawn: it goes to `changed`, or it leaves the draws.
    fn look_at(&mut self, cx: &mut PrepareContext<'_>, visible: &mut Shared, id: MeshInstanceId) {
        let Some(entry) = self.instances.get_mut(id) else {
            return;
        };
        entry.dirty = false;
        let instance = &entry.instance;
        let assets = cx.assets();
        let state = match assets.mesh(instance.mesh) {
            _ if !instance.visible => State::Hidden,
            Some(mesh) if assets.material(instance.material).is_some() => {
                let joints = mesh.required_joints as usize;
                if joints > 0 && self.palettes.get(&id).is_none_or(|p| p.len() < joints) {
                    State::NoPalette
                } else {
                    State::Drawn
                }
            }
            _ => State::Waiting,
        };
        entry.state = state;
        if state == State::Drawn {
            self.draws
                .changed
                .push(((instance.material, instance.mesh), id));
        } else {
            self.put_aside(cx, visible, id);
        }
    }

    /// Grows when an object, a material or a list has a free place again.
    fn vacancies(&self, cx: &PrepareContext<'_>) -> u64 {
        cx.vacancies().wrapping_add(self.materials.removals())
    }

    /// What `id` is drawn with and its joints, while it is drawn.
    fn held(&self, id: MeshInstanceId) -> Option<(Key, u32)> {
        let entry = self.instances.get(id)?;
        entry.batch.map(|(key, _)| (key, entry.joints))
    }

    /// Tries again to draw what the device had no room for.
    fn look_at_refused(&mut self, cx: &mut PrepareContext<'_>, visible: &mut Shared) {
        let mut aside = std::mem::take(&mut self.draws.aside);
        for &id in &aside {
            if let Some(entry) = self.instances.get_mut(id)
                && entry.state == State::Refused
            {
                self.look_at(cx, visible, id);
            }
        }
        // `aside` got nothing meanwhile: they are all in it already.
        std::mem::swap(&mut self.draws.aside, &mut aside);
        self.draws.refusal = None;
    }

    /// Takes `id` out of the draws and frees what it has on the device.
    fn put_aside(&mut self, cx: &mut PrepareContext<'_>, visible: &mut Shared, id: MeshInstanceId) {
        let Some(entry) = self.instances.get_mut(id) else {
            return;
        };
        lift(
            cx,
            &mut self.draws,
            &mut self.materials,
            &mut self.batches,
            visible,
            entry,
        );
        if entry.state != State::Hidden && !std::mem::replace(&mut entry.aside, true) {
            self.draws.aside.push(id);
        }
    }

    /// Writes `id`, which can be drawn, and puts it where the views look for it.
    fn put_down(&mut self, cx: &mut PrepareContext<'_>, visible: &mut Shared, id: MeshInstanceId) {
        let Some(entry) = self.instances.get_mut(id) else {
            return;
        };
        let Some(mesh) = cx.assets().mesh(entry.instance.mesh).copied() else {
            return;
        };
        let reach = cx.assets().morph_bounds(entry.instance.mesh);
        let shaped = self.morphs.shape(id, &mesh, reach).map(|(mesh, _)| mesh);
        let morph = shaped.is_some().then_some(id);
        let mesh = shaped.unwrap_or(mesh);
        let material = entry.instance.material;
        let joints = self
            .draws
            .joints
            .saturating_sub(entry.joints.into())
            .saturating_add(mesh.required_joints.into());
        // Half of what a binding reaches: lists and tables are there as well.
        let room = cx.device().limits().max_storage_buffer_binding_size / 2;
        let written = if mesh.required_joints > 0 && joints.saturating_mul(64) > room {
            Err(RenderError::limit_exceeded(
                "joint palettes",
                joints.saturating_mul(64),
                room,
            ))
        } else {
            self.materials.hold(cx, material).and_then(|slot| {
                // The object has one hold, on the material it is written with.
                if let Some(old) = entry.material.replace(material) {
                    self.materials.release(cx, old);
                }
                entry.draw.write(cx, &entry.instance, &mesh, slot)
            })
        };
        let (kind, textures, cut) = match written.map(|_| self.materials.set(material)) {
            Ok(Some(of)) => of,
            Ok(None) => return,
            Err(error) => {
                entry.state = State::Refused;
                self.draws.refusal.get_or_insert(error);
                self.put_aside(cx, visible, id);
                return;
            }
        };
        let key = Key {
            cut,
            kind,
            pipeline: (mesh.required_joints != 0, !mesh.compact),
            textures,
            mesh: entry.instance.mesh,
            morph,
            impostor: Key::pictured(&mesh, material, kind, cut),
            shadows: Casting {
                casts: entry.instance.cast_shadows,
                receives: entry.instance.receive_shadows,
                still: entry.instance.is_static,
            },
        };
        self.draws.skins_changed |=
            (joints, mesh.required_joints) != (self.draws.joints, entry.joints);
        (self.draws.joints, entry.joints) = (joints, mesh.required_joints);
        if entry.batch.is_none_or(|(old, _)| old != key) {
            let held = self.batches.hold(key);
            if let Some((_, old)) = entry.batch.take() {
                self.batches.release(old);
            }
            // A batch may be new.
            self.draws.stale = true;
            match held {
                Ok(index) => entry.batch = Some((key, index)),
                Err(error) => {
                    entry.state = State::Refused;
                    self.draws.refusal.get_or_insert(error);
                    self.put_aside(cx, visible, id);
                    return;
                }
            }
        }
        self.show(cx, visible, id);
    }

    /// Tells visibility where the drawn instance `id` is and how large.
    fn show(&mut self, cx: &mut PrepareContext<'_>, visible: &mut Shared, id: MeshInstanceId) {
        let Some(entry) = self.instances.get_mut(id) else {
            return;
        };
        entry.posed = false;
        let instance = &entry.instance;
        let (Some((key, batch)), Some(listed), Some(mesh)) = (
            entry.batch,
            entry.draw.listed(),
            cx.assets().mesh(instance.mesh),
        ) else {
            return;
        };
        let Some((_, origin)) = cx.cell_place(listed.cell) else {
            return;
        };
        let reach = cx.assets().morph_bounds(instance.mesh);
        let (bounds, grown) = match self.morphs.shape(id, mesh, reach) {
            Some((shaped, grown)) => (shaped.bounds, grown),
            None => (mesh.bounds, (Vec3::ZERO, Vec3::ZERO)),
        };
        let bounds = if mesh.required_joints == 0 {
            bounds
        } else {
            let palette = self.palettes.get(&id).map_or(&[][..], Vec::as_slice);
            posed_bounds(cx.assets().joint_bounds(instance.mesh), palette, grown)
        };
        let (centre, half, radius) = frame_box(&instance.transform, origin, bounds);
        let item = Item {
            centre,
            half,
            radius,
            limit: distance_limit(instance.draw_distance),
            always: instance.always_draw,
            layers: instance.layers,
            slot: listed.slot,
            batch,
            sphere: (key.impostor.is_some() || !mesh.lods().is_empty())
                .then(|| sphere(&instance.transform, bounds)),
        };
        if std::mem::replace(&mut entry.mesh, mesh.revision) != mesh.revision {
            visible.renew(listed.slot);
        }
        let put = visible.put(cx, Owner::Mesh(id), listed.cell, None, &item);
        let holed = key
            .cut
            .holed()
            .then_some(entry.material)
            .flatten()
            .and_then(|material| self.materials.slot(material));
        visible.set_casts(listed.slot, key.casts().is_some(), holed);
        if let Err(error) = put {
            entry.state = State::Refused;
            self.draws.refusal.get_or_insert(error);
            self.put_aside(cx, visible, id);
        }
    }

    /// Brings the objects on the device, the batches and visibility up to date.
    fn sync_objects(
        &mut self,
        cx: &mut PrepareContext<'_>,
        visible: &mut Shared,
        layouts: MaterialLayouts,
        batches: &mut Vec<Option<Batch>>,
    ) -> Result<(), RenderError> {
        let mut gone = std::mem::take(&mut self.draws.gone);
        for mut entry in gone.drain(..) {
            lift(
                cx,
                &mut self.draws,
                &mut self.materials,
                &mut self.batches,
                visible,
                &mut entry,
            );
        }
        self.draws.gone = gone;
        self.with_groups(visible, |groups, parts| groups.bury(cx, parts));
        let mut moved = std::mem::take(&mut self.draws.moved);
        let refreshed = self.materials.refresh(cx, &mut moved);
        if !moved.is_empty() {
            for (id, entry) in self.instances.iter_mut() {
                if entry.material.is_some_and(|m| moved.contains(&m)) {
                    self.draws.touch(id, entry);
                }
            }
            self.groups.renew(|group| moved.contains(&group.material));
            moved.clear();
        }
        self.draws.moved = moved;
        refreshed?;
        match self.materials.refusal() {
            Some((count, error @ RenderError::LimitExceeded { .. })) => {
                cx.skipped("material shading", count, error.clone());
            }
            Some((_, error)) => return Err(error.clone()),
            None => {}
        }
        let changes = cx.assets().changes();
        // After the materials: a type that is taken away leaves room for an object.
        let now = Seen {
            meshes: changes.meshes,
            materials: changes.materials,
            frames: cx.frames_revision(),
            vacancies: self.vacancies(cx),
        };
        let seen = self.draws.seen;
        if seen.is_none_or(|seen| seen.meshes != now.meshes) {
            // A batch whose mesh is another one or gone.
            let mut other = std::mem::take(&mut self.changed_meshes);
            other.extend(batches.iter().flatten().filter_map(|batch| {
                let mesh = cx.assets().mesh(batch.key.mesh);
                mesh.is_none_or(|mesh| mesh.revision != batch.gpu.revision)
                    .then_some(batch.key.mesh)
            }));
            if !other.is_empty() {
                self.draws.stale = true;
                for (id, entry) in self.instances.iter_mut() {
                    if entry
                        .batch
                        .is_some_and(|(key, _)| other.contains(&key.mesh))
                    {
                        self.draws.touch(id, entry);
                    }
                }
                self.groups.renew(|group| other.contains(&group.mesh));
                other.clear();
            }
            self.changed_meshes = other;
        }
        // Only what is in the frames that came or went (DECISIONS.md #82). What waits for a frame
        // is in `aside`, below.
        if seen.is_none_or(|seen| seen.frames != now.frames) {
            self.groups.renew(|group| group.frame.is_some());
            match seen.and_then(|seen| cx.frames_changed(seen.frames)) {
                Some(frames) => {
                    for id in frames.iter().flat_map(|&frame| visible.set.in_frame(frame)) {
                        if let Some(entry) = self.instances.get_mut(id) {
                            self.draws.touch(id, entry);
                        }
                    }
                }
                None => {
                    for (id, entry) in self.instances.iter_mut() {
                        if entry.instance.frame.is_some() {
                            self.draws.touch(id, entry);
                        }
                    }
                }
            }
        }
        if seen != Some(now) {
            let mut aside = std::mem::take(&mut self.draws.aside);
            for id in aside.drain(..) {
                if let Some(entry) = self.instances.get_mut(id) {
                    entry.aside = false;
                    if !matches!(entry.state, State::Drawn | State::Hidden) {
                        self.draws.touch(id, entry);
                    }
                }
            }
            self.draws.aside = aside;
            self.draws.refusal = None;
            self.groups.wake();
        }

        let mut dirty = std::mem::take(&mut self.draws.dirty);
        for id in dirty.drain(..) {
            self.look_at(cx, visible, id);
        }
        self.draws.dirty = dirty;
        // Those that left the draws just now, or late in the last frame, made room.
        if std::mem::take(&mut self.draws.freed) || self.vacancies(cx) != now.vacancies {
            self.look_at_refused(cx, visible);
        }
        // What is drawn together gets slots close in memory, and object indices do not depend on the
        // order of the commands.
        let mut changed = std::mem::take(&mut self.draws.changed);
        changed.sort_unstable();
        for (_, id) in changed.drain(..) {
            let (held, before) = (self.held(id), self.vacancies(cx));
            self.put_down(cx, visible, id);
            // Only one that was drawn makes room: others fail again and again.
            self.draws.freed |=
                held.is_some() && (self.held(id), self.vacancies(cx)) != (held, before);
        }
        self.draws.changed = changed;
        // The slots given back here are no reason to look again: what was refused had taken them in
        // vain. Those of a drawn instance are, which `freed` says.
        self.draws.seen = Some(Seen {
            vacancies: self.vacancies(cx),
            ..now
        });
        let mut posed = std::mem::take(&mut self.draws.posed);
        for id in posed.drain(..) {
            if self.instances.get(id).is_some_and(|entry| entry.posed) {
                self.show(cx, visible, id);
            }
        }
        self.draws.posed = posed;
        self.with_groups(visible, |groups, parts| groups.sync(cx, parts));
        let regrouped = self.materials.sync(cx, layouts)?;
        self.materials.report(cx);
        if std::mem::take(&mut self.draws.stale) || regrouped {
            self.batches.fill(cx, &self.materials, batches);
            let meshes = batches.iter().map(Option::as_ref);
            visible.lods.fill(meshes.map(|b| {
                b.map(|b| {
                    (
                        b.gpu.lods(),
                        b.gpu.impostor.filter(|_| b.key.impostor.is_some()),
                    )
                })
            }));
            self.refilled = true;
            let mapped = batches.iter().flatten();
            let mapped = mapped.filter(|b| b.key.kind == 0 && b.maps.is_some());
            self.modes.use_for(batches.iter().flatten().map(|b| {
                let fades = b.leveled();
                (b.gpu.compact, b.skinned(), fades, b.maps.is_some())
            }));
            self.maps
                .use_for(mapped.map(|b| (b.gpu.compact, b.skinned())));
            if !self.types.is_empty() {
                let used = batches.iter().flatten();
                self.types.use_for(used.map(|b| {
                    let fades = b.leveled();
                    (b.key.kind, b.gpu.compact, b.skinned(), fades)
                }));
            }
        }
        if std::mem::take(&mut self.draws.skins_changed) {
            self.draws.skinned.clear();
            for (id, entry) in self.instances.iter() {
                if entry.joints > 0 {
                    self.draws.skinned.push((id, entry.joints));
                }
            }
        }
        self.report_skipped(cx);
        Ok(())
    }

    fn with_groups(&mut self, visible: &mut Shared, f: impl FnOnce(&mut Groups, &mut Parts<'_>)) {
        let mut parts = Parts {
            materials: &mut self.materials,
            batches: &mut self.batches,
            visible,
            stale: &mut self.draws.stale,
        };
        f(&mut self.groups, &mut parts);
    }

    /// Warns of visible instances that are not drawn for a reason of their own.
    fn report_skipped(&mut self, cx: &mut PrepareContext<'_>) {
        let (mut missing, mut refused) = (0u32, 0u32);
        let instances = &mut self.instances;
        self.draws.aside.retain(|&id| {
            let Some(entry) = instances.get_mut(id) else {
                return false;
            };
            match entry.state {
                State::NoPalette => missing = missing.saturating_add(1),
                State::Refused => refused = refused.saturating_add(1),
                State::Waiting => {}
                State::Drawn | State::Hidden => entry.aside = false,
            }
            entry.aside
        });
        if missing != 0 {
            cx.warn(format!(
                "{missing} mesh instances skipped for missing or short joint palettes"
            ));
        }
        if let Some(error) = &self.draws.refusal {
            cx.skipped("mesh instance", refused, error.clone());
        }
    }

    /// Writes the palettes of the objects that a view draws, which name them.
    fn write_palettes(
        &mut self,
        cx: &mut PrepareContext<'_>,
        visible: &Shared,
    ) -> Result<(), RenderError> {
        let (skinned, instances) = (&self.draws.skinned, &mut self.instances);
        fn shown<'a>(
            skinned: &'a [(MeshInstanceId, u32)],
            instances: &'a IdTable<MeshInstanceId, Entry>,
            visible: &'a Shared,
        ) -> impl Iterator<Item = (MeshInstanceId, u32)> + 'a {
            skinned.iter().copied().filter(|&(id, _)| {
                let slot = instances.get(id).and_then(|entry| entry.draw.slot());
                slot.is_some_and(|slot| visible.drawn(slot))
            })
        }
        let joints = shown(skinned, instances, visible)
            .fold(0u64, |sum, (_, joints)| sum.saturating_add(joints.into()));
        if joints == 0 {
            return Ok(());
        }
        let size = u32::try_from(joints.saturating_mul(64)).unwrap_or(u32::MAX);
        let (alloc, bytes) = cx.ring().alloc(size, RingUse::Table)?;
        let mut writer = ByteWriter::new(bytes);
        for (id, joints) in shown(skinned, instances, visible) {
            let palette = self.palettes.get(&id).map_or(&[][..], Vec::as_slice);
            for matrix in palette.iter().take(joints as usize) {
                writer.mat4(matrix.to_mat4());
            }
        }
        // In matrices; more than 0, which means none, because the list of objects comes first.
        let mut first = alloc.offset / 64;
        for &(id, joints) in skinned {
            let entry = instances.get_mut(id);
            let slot = entry.and_then(|entry| Some((entry.draw.slot()?, entry)));
            if let Some((_, entry)) = slot.filter(|(slot, _)| visible.drawn(*slot)) {
                entry.draw.set_joints(cx, first);
                entry.first_joint = first;
                first = first.saturating_add(joints);
            }
        }
        Ok(())
    }

    /// Gives the instances with a shape their vertices, once it is known which of them are drawn.
    fn write_shapes(
        &mut self,
        cx: &mut PrepareContext<'_>,
        visible: &Shared,
        frame: &mut SceneData,
    ) -> Result<(), RenderError> {
        let (instances, motion) = (&self.instances, &mut self.motion);
        let refused = self.morphs.plan(
            cx,
            &mut frame.batches,
            (visible, motion.watches()),
            |cx, id| {
                let entry = instances.get(id)?;
                let (key, batch) = entry.batch?;
                key.morph?;
                Some(Drawn {
                    batch,
                    mesh: *cx.assets().mesh(key.mesh)?,
                    shown: visible.drawn(entry.draw.slot()?),
                })
            },
            |id| {
                if let Some(entry) = instances.get(id) {
                    motion.shapes(id, &entry.instance.transform, entry.instance.frame);
                }
            },
            &mut frame.morphing,
        )?;
        for &id in refused {
            if let Some(entry) = self.instances.get_mut(id) {
                self.draws.touch(id, entry);
                self.draws.stale = true;
            }
        }
        self.morphing = frame.morphing.has_work();
        Ok(())
    }

    /// The bind groups for the vertices of every batch while a view is a wireframe.
    fn sync_wires(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
        batches: &mut [Option<Batch>],
    ) -> Result<(), RenderError> {
        let shown = self
            .views
            .iter()
            .any(|view| view.mode == DebugView::Wireframe);
        if !shown && self.wires.is_empty() {
            return Ok(());
        }
        for wire in self.wires.values_mut() {
            wire.used = false;
        }
        for batch in batches.iter_mut().flatten() {
            batch.wire = None;
            if !shown {
                continue;
            }
            let mesh = &batch.gpu;
            // Shapes have others than their mesh.
            let own = batch.key.morph.map(|_| mesh.vertices);
            let place = (mesh.revision, mesh.vertex_offset, own);
            let wire = match self.wires.entry(place) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(make_wire(cx.device(), layout, mesh)?)
                }
            };
            wire.used = true;
            batch.wire = Some(wire.group);
        }
        self.wires.retain(|_, wire| {
            if !wire.used {
                let _ = cx.device().destroy_bind_group(wire.group);
                let _ = cx.device().destroy_buffer(wire.place);
            }
            wire.used
        });
        Ok(())
    }

    /// Writes the lists of lights and the scene uniform of every view, and says which views have
    /// lights.
    fn write_scenes(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
        draws: &mut [ViewDraws],
    ) -> Result<SceneSlot, RenderError> {
        let slot = cx.frame().slot;
        // The tables without cascades are after the others.
        let count = self.views.len();
        let tables = if self.views.iter().any(|view| view.softens) {
            count.saturating_mul(2)
        } else {
            count
        };
        let slot = self.scene_slot(cx.device(), slot, tables, layout)?;
        let (sun, suns) = self.sun();
        let environment = *self.environment();
        if suns > 1 {
            cx.warn(format!(
                "{suns} directional lights: only the first one shines"
            ));
        }
        let prepass = cx.settings().get().copied().unwrap_or_default();
        let surrounded = self.surrounding.is_some();
        let mut shown = cx.table().take::<SceneLights>();
        let mut bytes = std::mem::take(&mut self.scene_bytes);
        bytes.clear();
        for (i, (view, draws)) in self.views.iter_mut().zip(draws.iter_mut()).enumerate() {
            let clusters = match self.lights.write(cx, view.index, i) {
                Ok(clusters) => clusters,
                Err(error @ RenderError::LimitExceeded { .. }) => {
                    cx.skipped("lights of a view", 1, error);
                    None
                }
                Err(error) => return Err(error),
            };
            if let Some(clusters) = &clusters {
                let [columns, rows, slices, _] = clusters.grid;
                (draws.lights, draws.clusters) = (clusters.lists[2], [columns, rows, slices]);
            }
            if shown.asked() {
                let turn = cx.views().get(view.index.0 as usize);
                let turn = turn.map_or(Quat::IDENTITY, |view| view.rotation().conjugate());
                let rgb = |c: LinearRgba| Vec3::new(c.r, c.g, c.b);
                let sky = &environment.sky;
                shown.add(view.index, |out| {
                    if let Some(sun) = &sun {
                        let towards = -sun.direction.normalize_or(Vec3::NEG_Y);
                        let light = rgb(sun.color.scaled(sun.illuminance));
                        out.sun = [turn.mul_vec3(towards), light];
                    }
                    out.up = turn.mul_vec3(Vec3::Y);
                    out.sky = [rgb(sky.zenith), rgb(ground_of(&environment, sun.as_ref()))];
                    self.lights.show(i, clusters.as_ref(), out);
                });
            }
            view.prepass = match prepass {
                DepthPrepass::Auto => draws.lights != 0 || view.shadows.is_some() || surrounded,
                DepthPrepass::Off => false,
                DepthPrepass::On => true,
            };
            // Only the lamps that there are.
            let lamps = self.lights.near_bytes(i);
            bytes.clear();
            bytes.resize((LAMPS_AT as usize).saturating_add(lamps), 0);
            let clusters = clusters.unwrap_or_default();
            write_scene(&mut bytes, sun.as_ref(), &environment, view, &clusters);
            if let Some(rows) = bytes.get_mut(LAMPS_AT as usize..) {
                self.lights.write_near(i, view.pre_exposure, rows);
            }
            let start = (i as u64).saturating_mul(SCENE_STRIDE);
            cx.device().write_buffer(slot.buffer, start, &bytes)?;
            let counters = cx.counters();
            counters.upload_bytes = counters.upload_bytes.saturating_add(bytes.len() as u64);
            cx.capture(&bytes);
        }
        shown.finish();
        cx.table().put(shown);
        self.scene_bytes = bytes;
        let mut softened = std::mem::take(&mut self.soft_table);
        for (view, draws) in self.views.iter_mut().zip(draws.iter()) {
            view.soft = None;
            let table = view
                .shadows
                .and_then(|(from, to)| self.shadow_tables.get(from..to));
            if let Some(table) = table {
                let place = slot.of_view(draws.scene_offset);
                cx.device().write_buffer(place.buffer, place.table, table)?;
                let counters = cx.counters();
                counters.upload_bytes = counters.upload_bytes.saturating_add(table.len() as u64);
                cx.capture(table);
                if view.softens {
                    without_cascades(table, &mut softened);
                    let after = (count as u32).saturating_mul(SCENE_STRIDE as u32);
                    let place = slot.of_view(draws.scene_offset.saturating_add(after));
                    cx.device()
                        .write_buffer(place.buffer, place.table, &softened)?;
                    let counters = cx.counters();
                    counters.upload_bytes =
                        counters.upload_bytes.saturating_add(softened.len() as u64);
                    cx.capture(&softened);
                    view.soft = Some(place.table);
                }
            }
        }
        self.soft_table = softened;
        Ok(slot)
    }

    /// Says what each view is drawn in, and gets the pipelines for that.
    fn choose_modes(
        &mut self,
        cx: &mut PrepareContext<'_>,
        passes: &[Passes; MODES],
        with_inputs: bool,
        frame: &mut SceneData,
    ) {
        let mut states = cx.table().take::<QualityStates>();
        states.cameras.clear();
        let mut drawn = [false; MODES];
        for view in self.views.iter_mut().filter(|view| !view.capture) {
            let desc = cx.views().get(view.index.0 as usize);
            let (samples, scene_size) =
                desc.map_or((1, (0, 0)), |desc| (desc.samples(), desc.scene_size()));
            // What is drawn with alpha in the mode may have to be compiled still.
            let wanted = if self.extras.waits_for(view.wanted) {
                Mode::DEFAULT
            } else {
                view.wanted
            };
            view.drawn = self.modes.drawn(wanted, samples);
            if view.drawn.samples() != samples {
                cx.use_one_sample(view.index);
            }
            // Those that take no samples are of the view, and there from the first frame on.
            let of = cx.views().get(view.index.0 as usize);
            let smooths = of
                .filter(|_| view.drawn.samples() == 1)
                .map(ViewDesc::anti_aliasing)
                // Not one with samples that has none yet.
                .filter(|mode| mode.samples() == 1);
            let drawn_quality = DrawnQuality {
                mode: QualityMode {
                    anti_aliasing: smooths.unwrap_or(view.drawn.public().anti_aliasing),
                    ..view.drawn.public()
                },
                scene_size,
            };
            // Without what `settle` says of `High`.
            states.cameras.push((view.camera, drawn_quality));
            if view.drawn != Mode::DEFAULT {
                cx.capture(&[view.drawn.index() as u8]);
                if let Some(drawn) = drawn.get_mut(view.drawn.index()) {
                    *drawn = true;
                }
            }
        }
        for (mode, pipelines) in Mode::ALL.into_iter().zip(&mut frame.modes) {
            if drawn.get(mode.index()) == Some(&true) {
                self.modes
                    .resolve(mode, &self.types, with_inputs, pipelines);
            }
        }
        self.modes.report(passes, &mut states);
        cx.table().put(states);
    }

    /// Notes which views have everything of [`PbrTier::High`].
    fn report_high(&self, cx: &mut PrepareContext<'_>, frame: &SceneData) {
        if !frame.views.iter().any(|view| view.high) {
            return;
        }
        let mut states = cx.table().take::<QualityStates>();
        for ((_, drawn), view) in states.cameras.iter_mut().zip(&frame.views) {
            let coarse =
                self.extras.is_coarse(view.mode) || self.extras.is_coarse(view.mode.single());
            if view.high && !coarse {
                drawn.mode.tier = PbrTier::High;
            }
        }
        cx.table().put(states);
    }

    /// Says which settings of the shadows a camera goes without, once (DECISIONS.md #242).
    fn tell_ignored(&mut self, cx: &mut PrepareContext<'_>) {
        let settings = ShadowSettings::of(cx.settings());
        let sun = self.sun().0.is_some_and(|sun| sun.shadows);
        let soft = settings.softens() && sun;
        let wide = settings.enabled && settings.wide_lamps && self.lights.lamps().next().is_some();
        let [told, now] = &mut self.ignored;
        now.clear();
        for view in &self.views {
            if view.capture {
                continue;
            }
            let shown = view.mode == DebugView::None;
            // What the camera will have, not what it has while pipelines are on their way.
            let low = view.wanted.is_low();
            let temporal = cx
                .views()
                .get(view.index.0 as usize)
                .is_some_and(ViewDesc::is_temporal);
            let without = [
                shown && soft && !self.soft_sun.is_possible(),
                shown && soft && low,
                shown && soft && !temporal,
                shown && wide && low,
                view.stretched,
            ];
            let mut bits = 0u8;
            for (at, _) in without.iter().enumerate().filter(|(_, without)| **without) {
                bits |= 1 << at;
            }
            if bits == 0 {
                continue;
            }
            let before = told.iter().find(|(camera, _)| *camera == view.camera);
            let before = before.map_or(0, |(_, bits)| *bits);
            for (at, (setting, needs)) in IGNORED.into_iter().enumerate() {
                if bits & !before & 1 << at != 0 {
                    cx.setting_ignored(setting, ObjectId::raw(view.camera), needs);
                }
            }
            now.push((view.camera, bits));
        }
        self.ignored.swap(0, 1);
    }

    /// Whether somebody wants the normals of the scene: who asked in the last frame, as features come after
    /// this one, and the ambient occlusion of the settings.
    fn wants_normals(&mut self, cx: &PrepareContext<'_>) -> bool {
        std::mem::take(self.asked_normals.get_mut())
            || AmbientOcclusionSettings::of(cx.settings()).is_on()
            || ShadowSettings::of(cx.settings()).softens()
    }

    /// The light of the surroundings of this frame, and the image behind the views that show it.
    fn find_surroundings(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        frame: &mut SceneData,
    ) -> Result<(), RenderError> {
        let _scope = cx.profile("surroundings");
        let (sun, _) = self.sun();
        let environment = *self.environment();
        frame.gathering.clear();
        // Only for who sees it.
        let wanted = self.views.iter().any(|entry| entry.sky)
            || environment.surroundings == Surroundings::Sky;
        let air = self.day.as_ref().filter(|_| wanted);
        let air = air.and_then(|(of, day)| {
            let air = of.air.as_ref()?;
            Some(AirParams::new(air, day, of.sun.as_ref(), of.height))
        });
        let by_night = self.night().is_some();
        let mut table =
            self.sky_tables
                .prepare(cx, &pipelines.scene, air, by_night, &mut frame.gathering)?;
        let night = self.find_night(cx, pipelines, (air, &mut table), frame)?;
        let layouts = &pipelines.scene;
        let mut lit = self.probes.is_wanted() || self.patterned;
        if lit && layouts.scene_with_patterns.is_none() {
            let reason = "the device has too few bindings for a shader with them";
            cx.skipped(
                "light pattern",
                1,
                RenderError::invalid("light patterns", reason),
            );
            lit = false;
        }
        let made = self.surroundings.prepare(
            cx,
            layouts,
            &environment,
            sun.as_ref(),
            table,
            lit,
            &mut frame.gathering,
        )?;
        self.night.end(cx, &mut frame.gathering);
        self.surrounding = made.filter(|(_, real)| *real).map(|(made, _)| made);
        frame.surroundings = self.surrounding;
        self.enrich(cx, layouts, made, lit)?;
        frame.rich = self.enriching;
        self.gathers = !frame.gathering.steps.is_empty();
        if frame.gathering.behind.is_some() {
            let mut shown = [[false; 2]; 2];
            for entry in self.views.iter().filter(|entry| entry.sky) {
                let view = cx.views().get(entry.index.0 as usize);
                let ids = view.is_some_and(|view| cx.may_have_object_ids(view));
                let row = if entry.drawn.samples() > 1 { 1 } else { 0 };
                if let Some(shown) = shown
                    .get_mut(row)
                    .and_then(|row| row.get_mut(usize::from(ids)))
                {
                    *shown = true;
                }
            }
            let (module, out) = (pipelines.no_module(), &mut frame.gathering);
            if night {
                self.night.show(cx, module, shown, out)?;
            } else if out.air {
                self.sky_tables.show(cx, module, shown, out)?;
            } else {
                self.surroundings.show(cx, module, shown, out)?;
            }
        }
        Ok(())
    }

    /// What the views with probes, patterns of lights or [`PbrTier::High`] read. `made`: the surroundings, or black
    /// ones; `lit`: there are probes or patterns.
    fn enrich(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: &SceneLayouts,
        made: Option<(SurroundingsBindings, bool)>,
        lit: bool,
    ) -> Result<(), RenderError> {
        self.enriching = None;
        let real = made.is_some_and(|(_, real)| real);
        // Something to mirror.
        let fine = real || made.is_some() && self.probes.is_wanted();
        let mut any = false;
        for view in &mut self.views {
            view.high &= fine && !view.drawn.is_low();
            let shows = lit && view.mode == DebugView::None && !view.drawn.is_low();
            view.rich = view.high || shows && made.is_some();
            view.probes = shows && made.is_some() && self.probes.is_wanted();
            any |= view.rich;
        }
        let Some((surroundings, real)) = made.filter(|_| any) else {
            return Ok(());
        };
        if layouts.scene_with_patterns.is_none() {
            cx.warn(
                "PbrTier::High is drawn as Medium: the device has too few bindings for its shader",
            );
        } else {
            self.probe_tables.clear();
            let pattern = self.patterns.size();
            for (view, (_, query)) in self.views.iter().zip(&self.queries) {
                let of = (real, view.capture);
                let origin = query.view.origin();
                self.probes
                    .write_table(&mut self.probe_tables, origin, of, pattern);
            }
            let maps = (self.probes.maps(), self.patterns.view());
            let tables = &self.probe_tables;
            self.enriching = self
                .rich
                .bindings(cx, layouts, surroundings, maps, tables)?;
        }
        if self.enriching.is_none() {
            for view in &mut self.views {
                (view.high, view.rich, view.probes) = (false, false, false);
            }
        }
        Ok(())
    }

    /// The environment as it lights the scene, with the colors of its atmosphere.
    fn environment(&self) -> &Environment {
        self.day
            .as_ref()
            .map_or(&self.environment, |(_, day)| &day.environment)
    }

    /// The directional light as it arrives, and how many there are.
    fn sun(&self) -> (Option<DirectionalLight>, usize) {
        let (sun, suns) = self.lights.directional();
        match &self.day {
            Some((_, day)) => (day.sun, suns),
            None => (sun, suns),
        }
    }

    /// The night sky of this frame, if it can have one.
    fn night(&self) -> Option<&NightSky> {
        // An image has a sky of its own.
        let image = matches!(self.environment.surroundings, Surroundings::Image(_));
        self.environment.night.as_ref().filter(|_| !image)
    }

    /// Makes what a night sky needs of this frame, and says whether the views show one. `table` then has the
    /// light of the Moon too.
    fn find_night(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        (air, table): (Option<AirParams>, &mut Option<SkyTable>),
        frame: &mut SceneData,
    ) -> Result<bool, RenderError> {
        let seen = self.views.iter().any(|entry| entry.sky);
        let around = self.environment.surroundings == Surroundings::Sky;
        // Without an atmosphere the surroundings know nothing of it.
        let night = self.night().filter(|_| seen || around && air.is_some());
        let night = night.copied();
        if !self.night.begin(cx, night.is_some()) {
            return Ok(false);
        }
        let Some(night) = night else {
            return Ok(false);
        };
        let steps = frame.gathering.steps.len();
        match self.make_night(cx, pipelines, &night, (air, table), (seen, around), frame) {
            Ok(shown) => Ok(shown),
            Err(error) => {
                frame.gathering.steps.truncate(steps);
                frame.gathering.whole = None;
                self.night.refuse(cx, error)?;
                Ok(false)
            }
        }
    }

    fn make_night(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        night: &NightSky,
        (air, table): (Option<AirParams>, &mut Option<SkyTable>),
        (seen, around): (bool, bool),
        frame: &mut SceneData,
    ) -> Result<bool, RenderError> {
        let out = &mut frame.gathering;
        // As the sun of the day has it: above the air.
        let (sun, _) = self.lights.directional();
        let moon = match &self.day {
            Some((of, _)) => of.moon.map(|(moon, _)| moon),
            None => None,
        };
        // The tables may have been refused.
        let kit = table.and_then(|_| self.sky_tables.kit());
        let mut lights = false;
        let mut with_moon = *table;
        if let (Some(kit), Some(air), Some(sky), Some(moon)) = (kit, air, *table, &moon) {
            lights = matters(moon, sun.as_ref());
            let mut light = moon.light;
            if !lights {
                // Always the same by day, so that nothing is made.
                (light.illuminance, light.direction) = (0.0, Vec3::NEG_Y);
            }
            let made = (sky, around);
            let made = self
                .night
                .light_air(cx, kit, air.lit_by(&light), made, out)?;
            with_moon = Some(made);
        }
        if !seen {
            *table = with_moon;
            return Ok(false);
        }
        let sky = self.environment().sky;
        let dark = sky.zenith.luminance().min(sky.horizon.luminance()).max(0.0);
        let to_sun = sun.map_or(Vec3::Y, |sun| -sun.direction.normalize_or(Vec3::NEG_Y));
        let lit = (moon.as_ref(), lights);
        let params = NightParams::new(night, kit.is_some(), lit, to_sun, dark);
        let stars = self.night.catalogue(self.stars.as_ref());
        let mut most = 0;
        for entry in self
            .views
            .iter_mut()
            .filter(|entry| entry.sky && !entry.capture)
        {
            let Some(view) = cx.views().get(entry.index.0 as usize) else {
                continue;
            };
            let (projection, (width, height)) = (view.projection(), view.scene_size());
            // With parallel rays all pixels look at one place.
            if projection.w_axis.w == 0.0 {
                let pixels = width as f32 * height as f32;
                let zoom = (projection.x_axis.x * projection.y_axis.y).abs();
                let solid = 4.0 / (pixels * zoom).max(f32::MIN_POSITIVE);
                entry.stars = stars_seen(&stars, night, solid, dark);
                most = most.max(entry.stars);
            }
        }
        let behind = self
            .night
            .behind(cx, &pipelines.scene, (night, params), kit, stars);
        let made = match behind {
            Ok(group) if most > 0 => {
                let points = self.night.points(cx, pipelines.no_module(), group);
                points.map(|points| (group, points))
            }
            Ok(group) => Ok((group, None)),
            Err(error) => Err(error),
        };
        match made {
            Ok((group, points)) => {
                out.stars = points;
                (out.behind, out.air) = (Some(group), true);
                *table = with_moon;
                Ok(true)
            }
            Err(error) => {
                for entry in &mut self.views {
                    entry.stars = 0;
                }
                Err(error)
            }
        }
    }

    /// Finds the light of the atmosphere, for the first active camera: all of them share one sky.
    fn find_daylight(&mut self, cx: &mut PrepareContext<'_>) {
        if let Some(Err(error)) = self.environment.night.map(|night| night.validate()) {
            cx.skipped("night sky", 1, error);
            self.environment.night = None;
        }
        let air = self.environment.atmosphere;
        let air = match air.map(|air| air.validate()) {
            Some(Err(error)) => {
                cx.skipped("atmosphere", 1, error);
                None
            }
            _ => air,
        };
        let sun = self.lights.directional().0;
        let moon = self.night().and_then(|night| night.moon);
        let moon = moon.map(|moon| {
            // It shines by the light of the Sun.
            let dark = DirectionalLight {
                illuminance: 0.0,
                ..DirectionalLight::default()
            };
            (moon.under(sun.as_ref().unwrap_or(&dark)), moon.size)
        });
        if air.is_none() && moon.is_none() {
            self.day = None;
            return;
        }
        let mut cameras = self.cameras.iter().filter(|(_, camera)| camera.active);
        let place = cameras.find_map(|(_, camera)| {
            cx.target_size(camera.target)?;
            match camera.frame {
                None => Some(camera.position),
                frame => Some(cx.frame_pose(frame)?.transform_point3(camera.position)),
            }
        });
        let height = |air: Atmosphere| {
            Atmosphere::step(air.height(place.map_or(air.sea_level, |place| place.y)))
        };
        let of = DayOf {
            air,
            environment: Environment {
                night: None,
                ..self.environment
            },
            sun,
            moon,
            height: air.map_or(0.0, height),
        };
        if self.day.as_ref().is_none_or(|(made, _)| *made != of) {
            let _scope = cx.profile("daylight");
            self.day = Some((of, of.light()));
        }
    }

    /// Goes on with the probes, and adds the view of the one that is caught in this frame: after those of the
    /// cameras.
    fn look_around(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        (settings, lod): (&CullSettings, LodSettings),
        fog: Option<(Fog, DIsometry3)>,
    ) -> Result<(), RenderError> {
        let first = self.queries.first().map(|(_, query)| query.view);
        let (rich, surroundings) = (&mut self.rich, &self.surroundings);
        let kit = |cx: &mut PrepareContext<'_>| {
            let cube = surroundings.cube_steps();
            Ok(rich.kit(cx, &pipelines.scene)?.zip(cube))
        };
        let camera = first.map(|view| view.origin());
        // What a frozen camera sees is not what is around a probe.
        let catches = camera.is_some() && settings.freeze.is_none();
        let refusal = pipelines.scene.scene_with_probes.is_none().then(|| {
            let needed = DeviceFeatures::CUBE_ARRAY_TEXTURES;
            if cx.device().features().contains(needed) {
                let reason = "the device has too few bindings for a shader with them";
                RenderError::invalid("reflection probes", reason)
            } else {
                RhiError::UnsupportedFeatures(needed).into()
            }
        });
        self.probes.begin(cx, kit, refusal, (camera, catches))?;
        let (Some(shot), Some(first)) = (self.probes.shot().copied(), first) else {
            return Ok(());
        };
        let projection = Mat4::perspective_infinite_reverse_rh(FRAC_PI_2, 1.0, shot.near);
        let desc = ViewDesc::new(first.target(), shot.origin, shot.rotation, projection)
            .with_exposure(1.0)
            .with_layers(shot.layers)
            .with_clear(LinearRgba::BLACK);
        let Some(index) = cx.add_capture(desc, (shot.size, shot.size)) else {
            return Ok(());
        };
        let Some(view) = cx.views().get(index.0 as usize).copied() else {
            return Ok(());
        };
        let query = Query {
            view,
            layers: shot.layers,
            limit: shot.distance,
            min_size: settings.min_screen_size,
            enabled: settings.enabled,
            lod,
            pictures: true,
        };
        self.queries.push((eye(), query));
        let fog = fog.map(|(fog, pose)| {
            let up = pose.rotation * DVec3::Y;
            let place = (shot.origin - pose.translation).dot(up);
            let horizon = self.environment().sky.horizon;
            ViewFog::new(&fog, horizon, up.as_vec3(), place - fog.height)
        });
        let air = self.day.as_ref().and_then(|(of, day)| {
            let air = of.air?;
            air.aerial(day, air.height(shot.origin.y))
        });
        let before = (self.views.len() as u64).saturating_mul(SCENE_STRIDE);
        self.views.push(ViewEntry {
            stretched: false,
            index,
            offset: u32::try_from(before).unwrap_or(0),
            camera: eye(),
            state: 0,
            sky: true,
            clear: LinearRgba::BLACK,
            mode: DebugView::None,
            blends: false,
            prepass: false,
            fog,
            air,
            pre_exposure: view.pre_exposure(),
            wanted: Mode::DEFAULT,
            drawn: Mode::DEFAULT,
            high: false,
            lights: u32::MAX,
            shadows: None,
            softens: false,
            soft: None,
            first_row: 0,
            motion: None,
            stars: 0,
            late_ids: false,
            rich: false,
            probes: false,
            capture: true,
            next: None,
        });
        Ok(())
    }

    /// Adds the work of the probes in this frame.
    fn fill_probes(
        &mut self,
        cx: &mut PrepareContext<'_>,
        frame: &mut SceneData,
    ) -> Result<(), RenderError> {
        if let (Some(kit), Some(cube)) = (self.rich.made(), self.surroundings.cube_steps()) {
            let waits = || {
                let mut all = self.instances.iter();
                self.groups.waits() || all.any(|(_, entry)| matches!(entry.state, State::Waiting))
            };
            let there = self.probes.shot().is_some()
                && !self.extras.is_coarse(Mode::DEFAULT)
                && !self.extras.waits_for(Mode::DEFAULT)
                && self.shadows.settled()
                && self.surroundings.settled()
                && !waits();
            self.patterns.work(cx, &kit, &mut frame.gathering)?;
            self.probes
                .work(cx, &kit, &cube, there, &mut frame.gathering)?;
        }
        self.gathers = !frame.gathering.steps.is_empty();
        Ok(())
    }

    /// Says which pipelines for alpha the views draw with, and will.
    fn need_extras(
        &mut self,
        cx: &PrepareContext<'_>,
        frame: &SceneData,
        ahead: Option<&Ahead>,
    ) -> Result<(), RenderError> {
        self.has_normals = self.wants_normals(cx);
        let normals = self.has_normals;
        let surrounded = frame.surroundings.is_some();
        if frame
            .batches
            .iter()
            .flatten()
            .all(|batch| batch.key.cut == Cut::None && batch.impostor.is_none())
            && frame.views.iter().all(|view| !view.shadows)
            && !surrounded
            && frame.rich.is_none()
            && !normals
            && self
                .views
                .iter()
                .all(|view| MaterialValue::of(view.mode).is_none())
            && ahead.is_none_or(Ahead::is_plain)
        {
            return Ok(());
        }
        let inputs = self.inputs.is_some();
        for (view, entry) in frame.views.iter().zip(&self.views) {
            let desc = cx.views().get(view.view.0 as usize);
            let wants_ids = desc.is_some_and(|view| cx.may_have_object_ids(view));
            let ids = wants_ids && desc.is_some_and(|view| !view.is_temporal());
            let now = Look {
                mode: entry.drawn,
                when: When::Now,
                shadows: view.shadows,
                surrounded,
                rich: view.rich,
                fine: (view.high, view.probes, view.rich),
                ids,
            };
            let soon = Look {
                mode: entry.wanted,
                when: When::Soon,
                ..now
            };
            let later = ahead.zip(entry.next).map(|(ahead, next)| {
                let around = ahead.surrounded || ahead.probes || ahead.patterns;
                let low = next.mode.is_low() || entry.mode != DebugView::None;
                let shows = !low && (ahead.probes || ahead.patterns);
                let high = next.high && !low && (ahead.surrounded || ahead.probes);
                Look {
                    mode: next.mode,
                    when: When::Later,
                    shadows: view.shadows || ahead.shadows,
                    surrounded: ahead.surrounded,
                    rich: around && (high || shows),
                    fine: (high, shows && ahead.probes, around && (high || shows)),
                    ids: wants_ids && !next.temporal,
                }
            });
            let looks = [
                Some(now),
                (entry.wanted != entry.drawn).then_some(soon),
                later,
            ];
            for draw in frame.draws(view).chain(frame.blended(view)) {
                let (look, layout) = (draw.look(), draw.layout());
                if view.shadows && entry.mode == DebugView::Shadows {
                    let of = ExtraOf {
                        mode: Mode::DEFAULT,
                        layout,
                        extra: Extra::ShadowLight,
                    };
                    self.extras.need((0, false), of, When::Now)?;
                }
                if let Some(value) = MaterialValue::of(entry.mode) {
                    let of = ExtraOf {
                        mode: Mode::DEFAULT,
                        layout,
                        extra: Extra::Value(value),
                    };
                    self.extras.need((0, look.1), of, When::Now)?;
                }
                let later_normals = ahead.is_some_and(|ahead| ahead.occlusion || ahead.soft_sun);
                if (normals || later_normals) && !matches!(draw.cut(), Cut::Blend { .. }) {
                    let cut = match draw.cut() {
                        Cut::Mask => NormalsCut::Mask,
                        _ if draw.fading => NormalsCut::Fade,
                        _ => NormalsCut::None,
                    };
                    let of = ExtraOf {
                        mode: Mode::DEFAULT,
                        layout,
                        extra: Extra::Normals { cut },
                    };
                    let when = if normals { When::Now } else { When::Later };
                    self.extras.need(look, of, when)?;
                }
                for look in looks.iter().flatten() {
                    need_look(&mut self.extras, &draw, look, inputs)?;
                }
            }
        }
        Ok(())
    }

    /// Starts what settings take that wait for their pipelines, and holds them until it is there.
    fn prepare_ahead(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        frame: &SceneData,
        ahead: &Ahead,
        passes: &[Passes; MODES],
    ) -> Result<(), RenderError> {
        let mut waits = self.extras.is_unprepared();
        let (mut temporal, mut ids) = (false, false);
        for entry in &self.views {
            let Some(next) = entry.next else {
                continue;
            };
            waits |= !self.modes.settled(next.mode) || !self.types.settled(next.mode, passes);
            let view = cx.views().get(entry.index.0 as usize);
            let has_ids = view.is_some_and(|view| cx.may_have_object_ids(view));
            temporal |= next.temporal;
            ids |= next.temporal && has_ids;
            if entry.sky && (frame.gathering.behind.is_some() || ahead.surroundings) {
                let (samples, has_ids) = (next.mode.samples(), has_ids && !next.temporal);
                let module = pipelines.no_module();
                if self.night().is_some() {
                    self.night
                        .prepare_background(cx, module, samples, has_ids)?;
                } else if self.day.is_some() && frame.gathering.air {
                    self.sky_tables
                        .prepare_background(cx, module, samples, has_ids)?;
                } else if matches!(self.environment.surroundings, Surroundings::Image(_)) {
                    self.surroundings
                        .prepare_background(cx, module, samples, has_ids)?;
                }
            }
        }
        if waits {
            cx.hold_settings();
        }
        if temporal {
            let draws = frame.views.iter();
            let draws = draws.flat_map(|view| frame.draws(view).chain(frame.blended(view)));
            self.motion
                .prepare(cx, pipelines, self.types.sides(), draws, ids)?;
        }
        if ahead.shadows {
            self.shadows.prepare(cx, pipelines, &frame.batches)?;
        }
        if ahead.surroundings || ahead.rich {
            cx.prepare_settings(self.surroundings.keys())?;
        }
        if ahead.rich {
            cx.prepare_settings(self.rich.keys())?;
        }
        if ahead.impostors
            && frame
                .batches
                .iter()
                .flatten()
                .any(|b| b.key.impostor.is_some())
        {
            cx.prepare_settings(self.impostors.keys())?;
        }
        Ok(())
    }

    /// What the views that are smoothed over time need, and those whose motion somebody asked for.
    fn find_motion(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        visible: &Shared,
        frame: &mut SceneData,
    ) -> Result<(), RenderError> {
        let asked = std::mem::take(self.asked_motion.get_mut());
        let turn = self.night().map(|night| night.turn);
        self.motion.turns(turn);
        let (instances, groups) = (&self.instances, &self.groups);
        self.motion
            .begin_views(&mut frame.late, |owner| match owner {
                Owner::Mesh(id) => instances.get(id).and_then(|entry| entry.draw.slot()),
                Owner::Group(id, at) => groups.slot(id, at),
            })?;
        let mut any = false;
        for entry in &mut self.views {
            let Some(view) = cx.views().get(entry.index.0 as usize).copied() else {
                continue;
            };
            entry.late_ids = view.is_temporal() && cx.may_have_object_ids(&view);
            // With several samples there is no depth that a mesh could find itself in again.
            if entry.capture
                || !(view.is_temporal() || asked && view.samples() == 1 && !view.is_overlay())
            {
                any |= entry.late_ids;
                continue;
            }
            any = true;
            self.motion.watch_next(cx);
            let last = cx.last_view(&view).copied();
            let (Some(last), Some(state)) = (last, visible.view(entry.state)) else {
                continue;
            };
            if !self.motion.watches() {
                continue;
            }
            let (batches, posed) = (&frame.batches, frame.posed);
            let opaque = |at: u32| {
                let batch = batches.get(at as usize).and_then(Option::as_ref);
                batch.is_some_and(|batch| {
                    !matches!(batch.key.cut, Cut::Blend { .. }) && (posed || !batch.skinned())
                })
            };
            entry.motion = Some(self.motion.view(
                cx,
                &view,
                &last,
                state,
                entry.first_row,
                entry.blends,
                &mut frame.late,
                opaque,
                |cx, slot| {
                    let entry = match visible.owner_of(slot)? {
                        Owner::Mesh(id) => instances.get(id)?,
                        Owner::Group(id, at) => return groups.now(cx, id, at),
                    };
                    let mesh = cx.assets().mesh(entry.instance.mesh)?;
                    Some(Now {
                        transform: entry.instance.transform,
                        frame: entry.instance.frame,
                        bounds: mesh.bounds,
                        compact: mesh.compact,
                        skinned: mesh.required_joints != 0,
                        first_joint: entry.first_joint,
                    })
                },
            )?);
        }
        if any {
            let sides = self.types.sides();
            let views = self.views.iter().map(|view| (view.motion, view.late_ids));
            self.motion.end_views(cx, pipelines, frame, sides, views)?;
        }
        Ok(())
    }

    fn prepare_views(
        &mut self,
        cx: &mut PrepareContext<'_>,
        visible: &mut Shared,
    ) -> Result<(), RenderError> {
        let pipelines = self
            .pipelines
            .ok_or(RenderError::invalid("3d feature", "not initialized"))?
            .current(cx);
        if std::mem::take(self.unread_inputs.get_mut()) {
            cx.warn(if self.with_inputs {
                "lighting inputs are not used: the device has too few bindings for them"
            } else {
                "lighting inputs are not used: the scene was made without `with_lighting_inputs`"
            });
        }
        // A view per active camera, in id order.
        self.views.clear();
        self.queries.clear();
        for camera in self.gone_cameras.drain(..) {
            visible.forget(camera);
        }
        let mut frame = cx.table().take::<SceneData>();
        frame.views.clear();
        frame.runs.clear();
        frame.blended.clear();
        let settings = cx
            .settings()
            .get::<CullSettings>()
            .copied()
            .unwrap_or_default();
        let lod = cx
            .settings()
            .get::<LodSettings>()
            .copied()
            .unwrap_or_default();
        if let (None, Some(executor)) = (self.types.executor(), cx.executor()) {
            self.types.set_executor(executor);
        }
        let quality = Quality::of(cx, false, self.types.executor())?;
        let ahead = Ahead::of(self, cx)?;
        let (mut lost, mut gone) = (0u32, 0u32);
        let mut bent = None;
        let mut no_exposure = 0u32;
        self.find_daylight(cx);
        // Where its height is measured, and which way is up. `None`: there is no fog.
        let fog = self.environment.fog.filter(|fog| fog.density != 0.0);
        let fog = match fog.map(|fog| (fog.is_valid(), fog, cx.frame_pose(fog.frame))) {
            None => None,
            Some((true, fog, Some(pose))) => Some((fog, pose)),
            Some((valid, ..)) => {
                let reason = if valid {
                    RenderError::invalid("spatial frame", "removed, in a circle or nested too deep")
                } else {
                    RenderError::invalid("fog", "not finite, or less than 0")
                };
                cx.skipped("fog", 1, reason);
                None
            }
        };
        for (id, camera) in self.cameras.iter().filter(|(_, camera)| camera.active) {
            let Some((w, h)) = cx.target_size(camera.target) else {
                gone = gone.saturating_add(u32::from(!cx.has_target(camera.target)));
                continue;
            };
            if let Err(error) = camera.projection.validate() {
                let (count, _) = bent.get_or_insert((0u32, error));
                *count = count.saturating_add(1);
                continue;
            }
            let aspect_px = camera.viewport.map_or((w as f32, h as f32), |r| {
                (
                    (r.max.x - r.min.x) * w as f32,
                    (r.max.y - r.min.y) * h as f32,
                )
            });
            let aspect = if aspect_px.1 > 0.0 {
                aspect_px.0 / aspect_px.1
            } else {
                1.0
            };
            let mut exposure = camera.exposure_factor();
            if !(0.0..f32::INFINITY).contains(&exposure) {
                no_exposure = no_exposure.saturating_add(1);
                exposure = Exposure::default().factor();
            }
            let mut position = camera.position;
            let mut rotation = camera.rotation.normalize_or(pragma_math::Quat::IDENTITY);
            if camera.frame.is_some() {
                let Some(pose) = cx.frame_pose(camera.frame) else {
                    lost = lost.saturating_add(1);
                    continue;
                };
                position = pose.transform_point3(position);
                rotation = (pose.rotation * rotation.as_dquat()).as_quat();
            }
            let mut desc = ViewDesc::new(
                camera.target,
                position,
                rotation,
                camera.projection.matrix(aspect),
            )
            .with_exposure(exposure)
            .with_auto_exposure(match camera.exposure {
                Exposure::Auto(auto) => Some(auto),
                _ => None,
            })
            .with_identity(identity(id), camera.cuts)
            .with_tonemapping(camera.tonemapping)
            .with_order(camera.order)
            .with_layers(camera.layers)
            .with_object_ids(camera.object_ids || camera.debug_view == DebugView::ObjectIds);
            if let Some(viewport) = camera.viewport {
                desc = desc.with_viewport(viewport);
            }
            if let Some(frame) = camera.frame {
                desc = desc.with_place(frame, camera.position);
            }
            let (sky, clear) = match camera.background {
                Background::Sky => (true, LinearRgba::BLACK),
                Background::Color(color) => {
                    let color = color.scaled(1.0 / exposure.max(f32::MIN_POSITIVE));
                    // Shown as given: not for the tone curve (DECISIONS.md #113).
                    let LinearRgba { r, g, b, .. } = color.scaled(desc.pre_exposure());
                    (false, LinearRgba::new(r, g, b, 0.0))
                }
            };
            let mut desc = desc.with_clear(clear);
            let (wanted, samples, smooths) =
                quality.of_camera(cx, camera, self.types.executor())?;
            desc = desc.with_samples(samples).with_anti_aliasing(smooths);
            let resolution = camera.resolution.unwrap_or(quality.resolution);
            let stretched = resolution.validate().is_err();
            let resolution = resolution.within_limits();
            if resolution != RenderResolution::Native {
                cx.scaling_ready(self.types.executor())?;
                desc = desc.with_resolution(resolution);
            }
            let next = match &ahead {
                Some(ahead) => Some(ahead.quality.next(cx, camera, self.types.executor())?),
                None => None,
            };
            let tier = camera.tier.unwrap_or(quality.tier);
            let low = tier == PbrTier::Low;
            let fog = fog.filter(|_| camera.fog).map(|(fog, pose)| {
                let up = pose.rotation * DVec3::Y;
                let place = if fog.frame == camera.frame {
                    // However far the frame is from the world's origin.
                    camera.position.y
                } else {
                    (position - pose.translation).dot(up)
                };
                let horizon = self.environment().sky.horizon;
                ViewFog::new(&fog, horizon, up.as_vec3(), place - fog.height)
            });
            let air = self.day.as_ref().filter(|_| camera.fog);
            let air = air.and_then(|(of, day)| {
                let air = of.air?;
                air.aerial(day, air.height(position.y))
            });
            if let Some(index) = cx.add_view(desc) {
                // With its size.
                if let Some(view) = cx.views().get(index.0 as usize) {
                    self.queries.push((
                        id,
                        Query {
                            view: *view,
                            layers: camera.layers,
                            limit: distance_limit(camera.draw_distance),
                            min_size: settings.min_screen_size,
                            enabled: settings.enabled,
                            lod,
                            // The other views draw over the depth of the meshes.
                            pictures: matches!(
                                camera.debug_view,
                                DebugView::None | DebugView::ObjectIds
                            ),
                        },
                    ));
                }
                let before = (self.views.len() as u64).saturating_mul(SCENE_STRIDE);
                self.views.push(ViewEntry {
                    stretched,
                    index,
                    offset: u32::try_from(before).unwrap_or(0),
                    camera: id,
                    state: 0,
                    sky,
                    clear,
                    mode: camera.debug_view,
                    blends: false,
                    prepass: false,
                    fog,
                    air,
                    pre_exposure: desc.pre_exposure(),
                    wanted,
                    drawn: Mode::DEFAULT,
                    high: tier == PbrTier::High && camera.debug_view == DebugView::None,
                    lights: if low { quality.low_lights } else { u32::MAX },
                    shadows: None,
                    softens: false,
                    soft: None,
                    first_row: 0,
                    motion: None,
                    stars: 0,
                    late_ids: false,
                    rich: false,
                    probes: false,
                    capture: false,
                    next,
                });
            }
        }
        self.look_around(cx, &pipelines, (&settings, lod), fog)?;
        cx.skipped(
            "camera",
            lost,
            RenderError::invalid("spatial frame", "removed, in a circle or nested too deep"),
        );
        if let Some((count, error)) = bent {
            cx.skipped("camera", count, error);
        }
        cx.skipped(
            "camera",
            gone,
            RenderError::invalid("render target", "removed"),
        );
        if no_exposure > 0 {
            cx.warn(format!(
                "{no_exposure} cameras have an exposure that is not finite and positive: the default is used"
            ));
        }

        let seen = self.window.update(&self.passes);
        let mut active = [false; MODES];
        for view in &self.views {
            if let Some(active) = active.get_mut(view.wanted.index()) {
                *active = true;
            }
        }
        let mut next = [false; MODES];
        for mode in self.views.iter().filter_map(|view| Some(view.next?.mode)) {
            if let Some(next) = next.get_mut(mode.index()) {
                *next = true;
            }
        }
        let mut prepared = quality.prepared;
        if let Some(ahead) = &ahead {
            for (prepared, ahead) in prepared.iter_mut().zip(ahead.quality.prepared) {
                *prepared |= ahead;
            }
        }
        let next = (next, ahead.as_ref().is_some_and(|ahead| ahead.occlusion));
        let lamps = self.lights.has_lamps();
        let with_inputs = pipelines.inputs.is_some();
        let mut passes = Modes::passes(seen, active, prepared, next, with_inputs, lamps);
        if !self.types.is_empty() {
            let debug = self.views.iter().filter_map(|view| debug_index(view.mode));
            if let Some(passes) = passes.first_mut() {
                passes.debug = debug.fold(0, |all, view| {
                    all | 1u8.checked_shl(view as u32).unwrap_or(0)
                });
            }
            self.types
                .advance(cx, &pipelines, &mut self.materials, &passes)?;
        }
        self.sync_objects(cx, visible, pipelines.materials, &mut frame.batches)?;
        let refilled = std::mem::take(&mut self.refilled);
        self.impostors
            .sync(cx, &mut frame.batches, &mut visible.lods, refilled)?;
        self.modes
            .advance(cx, &pipelines, &self.types, &passes, prepared)?;
        self.choose_modes(cx, &passes, with_inputs, &mut frame);
        // What no view can be without, before the maps of shadows take what memory there is.
        let last = (cx.device().frames_in_flight() as usize).saturating_sub(1);
        let _ = self.scene_slot(cx.device(), last, 0, pipelines.scene.scene)?;
        let lighting = LightSettings::of(cx.settings());
        {
            let _scope = cx.profile("lights");
            self.lights.sync(cx, &lighting);
            let rich = &mut self.rich;
            let kit = |cx: &mut PrepareContext<'_>| rich.kit(cx, &pipelines.scene);
            // Shaders that are in use stay so: others would first have to be made.
            self.patterned |= self.patterns.begin(cx, kit, &mut self.lights)?;
            self.patterned &= PatternSettings::of(cx.settings()).enabled;
        }
        {
            let _scope = cx.profile("culling");
            visible.begin_views();
            visible.freeze(settings.freeze, &self.queries);
            for (view, (_, query)) in self.views.iter_mut().zip(&self.queries) {
                view.state = visible.ask(view.camera, view.index, query)?;
            }
            let (sun, _) = self.sun();
            let views = Views {
                views: &self.queries,
                sun: sun.as_ref(),
                lod,
                shot: self.probes.shot().map(|shot| (shot.origin, shot.distance)),
            };
            self.shadows
                .plan(cx, &mut self.lights, &pipelines.scene, visible, &views)?;
            visible.update(cx, self.batches.order())?;
        }
        let made_of = (&frame.batches[..], &self.materials);
        self.impostors.plan(cx, visible, made_of, &pipelines)?;
        self.write_shapes(cx, visible, &mut frame)?;
        {
            let _scope = cx.profile("shadows");
            let show = self.views.iter();
            let show = show
                .filter(|view| view.mode == DebugView::ShadowAtlas)
                .count();
            self.shadows.draw(
                cx,
                &mut self.lights,
                &pipelines,
                (visible, &self.materials),
                &frame.batches,
                show != 0,
                &mut frame.shadows,
            )?;
            self.shadow_tables.clear();
            let pattern = |batch: &Batch| {
                matches!(batch.key.cut, Cut::Blend { shadow: true, .. }) && batch.casts().is_some()
            };
            let patterns = frame.batches.iter().flatten().any(pattern);
            let number = cx.input().frame();
            for (view, (_, query)) in self.views.iter_mut().zip(&self.queries) {
                let origin = query.view.origin();
                let from = self.shadow_tables.len();
                let step = if patterns && query.view.is_temporal() {
                    pattern_step(number, view.wanted.public().tier)
                } else {
                    [0.0; 2]
                };
                let table = &mut self.shadow_tables;
                let has = self.shadows.write_table(table, view.camera, origin, step);
                view.shadows = has.then_some((from, self.shadow_tables.len()));
            }
            let softens = ShadowSettings::of(cx.settings()).softens() && self.sun().0.is_some();
            let coming = ahead.as_ref().is_some_and(|ahead| ahead.soft_sun);
            self.soft_sun.prepare(cx, softens, coming)?;
            self.tell_ignored(cx);
            for view in &mut self.views {
                // Its noise is for views that are smoothed over time.
                let of = cx.views().get(view.index.0 as usize);
                view.softens = softens
                    && self.soft_sun.is_ready()
                    && view.shadows.is_some()
                    && !view.drawn.is_low()
                    && of.is_some_and(ViewDesc::is_temporal);
                if view.softens {
                    cx.ask::<SceneDepth>(view.index);
                    cx.ask::<SceneNormals>(view.index);
                }
            }
            self.shadow_work = ShadowWork::of(&frame.shadows);
            self.receivers = self.shadows.receivers();
            frame.receivers = self.receivers;
        }
        {
            let _scope = cx.profile("lights");
            let seen = self.queries.iter().zip(&self.views);
            let seen = seen.map(|((_, q), view)| (q.view, q.layers, view.lights));
            let shown = cx
                .table()
                .get::<SceneLights>()
                .is_some_and(SceneLights::asked);
            let probes = self.probes.shown();
            self.lights.look(cx, &lighting, shown, probes, seen)?;
        }
        self.find_surroundings(cx, &pipelines, &mut frame)?;
        let blend = |batch: &Batch| matches!(batch.key.cut, Cut::Blend { .. });
        let any_blend = frame.batches.iter().flatten().any(blend);
        for entry in &mut self.views {
            let mut draws = ViewDraws {
                view: entry.index,
                mode: entry.drawn,
                scene_offset: entry.offset,
                // The fog changes what is behind the scene, so a clear color has to be drawn.
                sky: entry.sky || entry.fog.is_some(),
                lights: 0,
                clusters: [0; 3],
                list: 0,
                listed: 0,
                runs: (0, 0),
                blended: (0, 0),
                blended_list: 0,
                shadows: entry.shadows.is_some(),
                image: false,
                high: entry.high,
                rich: entry.rich,
                probes: entry.probes,
            };
            if draws.high {
                cx.capture(b"high");
            }
            draws.image = entry.sky && frame.gathering.behind.is_some();
            if any_blend {
                visible.sort_over(entry.state, |at| {
                    let batch = frame.batches.get(at as usize);
                    batch.and_then(Option::as_ref).is_some_and(blend)
                })?;
            }
            if let Some(state) = visible.view(entry.state) {
                cx.counters().culling.add(state.counts());
                cx.counters().lods.add(state.lods());
                for word in state.fades() {
                    cx.capture(&word.to_le_bytes());
                }
                let first_row = cx.add_cells(entry.index, &state.cells)?;
                entry.first_row = first_row;
                match cx.ring().write_list(&state.list, first_row) {
                    Ok(list) => {
                        draws.list = list.start;
                        draws.listed = list.end.saturating_sub(list.start);
                        draws.runs.0 = frame.runs.len();
                        frame.runs.extend_from_slice(&state.runs);
                        draws.runs.1 = frame.runs.len();
                    }
                    Err(error @ RenderError::LimitExceeded { .. }) => {
                        cx.skipped("mesh instance", state.counts().drawn, error);
                    }
                    Err(error) => return Err(error),
                }
                if any_blend && !state.over_list.is_empty() && draws.runs.0 != draws.runs.1 {
                    match cx.ring().write_list(&state.over_list, first_row) {
                        Ok(list) => {
                            entry.blends = true;
                            draws.blended_list = list.start;
                            draws.blended.0 = frame.blended.len();
                            frame.blended.extend_from_slice(&state.over_runs);
                            draws.blended.1 = frame.blended.len();
                            for [word, _] in &state.over_list {
                                cx.capture(&word.to_le_bytes());
                            }
                        }
                        Err(error @ RenderError::LimitExceeded { .. }) => {
                            let lost = u32::try_from(state.over_list.len()).unwrap_or(u32::MAX);
                            cx.skipped("transparent mesh instance", lost, error);
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
            frame.views.push(draws);
        }
        self.need_extras(cx, &frame, ahead.as_ref())?;
        let scene = self.write_scenes(cx, pipelines.scene.scene, &mut frame.views)?;
        frame.posed = match self.write_palettes(cx, visible) {
            Ok(()) => true,
            Err(error @ RenderError::LimitExceeded { .. }) => {
                let skinned = u32::try_from(self.draws.skinned.len()).unwrap_or(u32::MAX);
                cx.skipped("skinned mesh instance", skinned, error);
                false
            }
            Err(error) => return Err(error),
        };
        self.find_motion(cx, &pipelines, visible, &mut frame)?;
        self.sync_wires(cx, pipelines.wire_layout, &mut frame.batches)?;
        let (mut draws, mut drawn, mut triangles, mut halves) = (0u32, 0u32, 0u64, 0u64);
        for view in &frame.views {
            for draw in frame.draws(view).chain(frame.blended(view)) {
                let (batch, instances) = (draw.batch, draw.instances.clone());
                let count = instances.end.saturating_sub(instances.start);
                draws = draws.saturating_add(1);
                drawn = drawn.saturating_add(count);
                let of = |range: std::ops::Range<u32>| {
                    let indices = range.end.saturating_sub(range.start);
                    u64::from(indices / 3).saturating_mul(count.into())
                };
                triangles = triangles.saturating_add(of(batch.indices(draw.level)));
                // An object that fades is drawn twice, and would be drawn once.
                let share = of(batch.gpu.index_range());
                let share = if draw.fading {
                    share
                } else {
                    share.saturating_mul(2)
                };
                halves = halves.saturating_add(share);
                let mut key = [0u8; 24];
                let mut w = ByteWriter::new(&mut key);
                w.put(&batch.key.textures.bits().to_le_bytes());
                w.put(&batch.key.mesh.raw().to_bits().to_le_bytes());
                w.u32(instances.start);
                w.u32(count);
                cx.capture(&key);
                if batch.leveled() {
                    cx.capture(&[draw.level, u8::from(draw.fading)]);
                }
                match batch.key.cut {
                    Cut::None => {}
                    Cut::Mask => cx.capture(&[1]),
                    Cut::Blend { unlit, shadow } => {
                        cx.capture(&[2, u8::from(unlit)]);
                        if shadow {
                            cx.capture(&[3]);
                        }
                    }
                }
                if batch.key.kind != 0 {
                    cx.capture(&batch.key.kind.to_le_bytes());
                    if let Some((id, revision)) = self.types.drawn_version(batch.key.kind) {
                        cx.capture(&id.to_le_bytes());
                        cx.capture(&revision.to_le_bytes());
                    }
                }
            }
        }
        let counters = cx.counters();
        counters.draws = counters.draws.saturating_add(draws);
        counters.instances = counters.instances.saturating_add(drawn);
        counters.triangles = counters.triangles.saturating_add(triangles);
        counters.lod_triangles_saved = counters
            .lod_triangles_saved
            .saturating_add((halves / 2).saturating_sub(triangles));
        self.extras
            .settle(cx, &pipelines, &mut self.types, &mut frame.extras)?;
        if let Some(ahead) = &ahead {
            self.prepare_ahead(cx, &pipelines, &frame, ahead, &passes)?;
        }
        self.report_high(cx, &frame);
        self.fill_probes(cx, &mut frame)?;
        let stand_in = pipelines.sky;
        if !self.types.is_empty() {
            self.types
                .resolve(cx, stand_in, with_inputs, &mut frame.types);
            let mut states = cx.table().take::<MaterialTypeStates>();
            self.types.report(&mut states);
            cx.table().put(states);
        }
        let normals = self.views.iter().any(|v| v.mode == DebugView::Normals);
        let shown = &mut frame.map_normals;
        self.maps
            .resolve(cx, stand_in, normals, &mut frame.maps, shown)?;
        frame.passes = Arc::clone(&self.passes);
        self.scene = Some(scene);
        frame.pipelines = Some(pipelines);
        frame.scene = Some(scene);
        frame.inputs = self.inputs;
        cx.table().put(frame);
        Ok(())
    }
}

/// The quality settings of a frame.
struct Quality {
    tier: PbrTier,
    low_lights: u32,
    prepared: [bool; MODES],
    anti_aliasing: AntiAliasing,
    resolution: RenderResolution,
}

/// How a view draws, now or later.
#[derive(Debug, Clone, Copy)]
struct Look {
    mode: Mode,
    when: When,
    shadows: bool,
    surrounded: bool,
    rich: bool,
    /// See [`Draw::fine_for`].
    fine: (bool, bool, bool),
    ids: bool,
}

/// Says which pipelines for alpha one draw takes in one of the ways that its view is drawn.
fn need_look(
    extras: &mut Extras,
    draw: &Draw<'_>,
    look: &Look,
    inputs: bool,
) -> Result<(), RenderError> {
    let (mode, when, ids) = (look.mode, look.when, look.ids);
    let (surrounded, source) = (look.surrounded, draw.look());
    let receives = look.shadows && draw.batch.key.shadows.receives;
    let (high, probes, rich) = look.fine;
    let fine = draw
        .fine_for(high, probes, rich)
        .filter(|_| when != When::Soon);
    let mut need = |mode: Mode, extra: Extra| {
        let of = ExtraOf {
            mode,
            layout: draw.layout(),
            extra,
        };
        let around = extra.lighting() == Lighting::Surroundings;
        let finer = fine.filter(|_| around).and_then(|fine| extra.with(fine));
        let finer = finer.map(|extra| ExtraOf { extra, ..of });
        match (finer, when) {
            (None, _) if around && !surrounded => Ok(()),
            // What is drawn without it is there already, or takes its place if there is none.
            (Some(finer), When::Later) => extras.need(source, finer, when),
            (None, When::Later) => extras.need(source, of, when),
            // What it is drawn with until then is asked for by itself.
            (Some(finer), _) if !surrounded => extras.need_bare(source, finer),
            // What it is drawn with until then is found with it.
            (Some(finer), _) => extras.need_surrounded(source, finer, receives, When::Soon),
            (None, _) if around => extras.need_surrounded(source, of, receives, when),
            (None, _) => extras.need(source, of, when),
        }
    };
    // What has the surroundings has the shadows in it.
    let shadows = receives && !surrounded;
    let fade = draw.fading;
    if look.rich && !surrounded {
        let lighting = Lighting::Surroundings;
        match draw.cut() {
            Cut::None => need(mode, Extra::Surrounded { fade, ids })?,
            Cut::Mask => need(mode, Extra::Masked { lighting, ids })?,
            Cut::Blend { unlit: false, .. } => need(mode.single(), Extra::BlendedSurrounded)?,
            Cut::Blend { .. } => {}
        }
    }
    match draw.cut() {
        Cut::None if surrounded => need(mode, Extra::Surrounded { fade, ids })?,
        Cut::None if shadows => need(mode, Extra::Shadowed { fade, ids })?,
        Cut::None => {}
        Cut::Mask => {
            need(mode, Extra::MaskedDepth)?;
            // The depth with one sample that lighting inputs read.
            if inputs && mode.samples() > 1 {
                need(Mode::DEFAULT, Extra::MaskedDepth)?;
            }
            let lighting = [Lighting::Plain, Lighting::Inputs];
            for lighting in lighting.into_iter().take(if inputs { 2 } else { 1 }) {
                need(mode, Extra::Masked { lighting, ids })?;
            }
            if surrounded {
                let lighting = Lighting::Surroundings;
                need(mode, Extra::Masked { lighting, ids })?;
            }
            if shadows {
                let lighting = Lighting::Shadows;
                need(mode, Extra::Masked { lighting, ids })?;
            }
        }
        Cut::Blend { unlit, .. } => {
            let mode = mode.single();
            let without = Extra::Blended {
                shadows: false,
                unlit,
            };
            need(mode, without)?;
            if surrounded && !unlit {
                need(mode, Extra::BlendedSurrounded)?;
            }
            if shadows && !unlit {
                need(mode, Extra::Blended { shadows, unlit })?;
            }
            if ids {
                need(mode, Extra::BlendedIds)?;
            }
        }
    }
    Ok(())
}

/// What `Scene3d::tell_ignored` can say.
const IGNORED: [(&str, SettingNeeds); 5] = [
    ("ShadowSettings::soft_sun", SettingNeeds::Bindings),
    ("ShadowSettings::soft_sun", SettingNeeds::HigherTier),
    ("ShadowSettings::soft_sun", SettingNeeds::Temporal),
    ("ShadowSettings::wide_lamps", SettingNeeds::HigherTier),
    ("Camera::resolution", SettingNeeds::Range),
];

/// The table of shadows `table` for surfaces that get the shadow of the sun in another way: the number of cascades is in
/// its first number, below that of `WIDE_LAMPS` in `shadows.slang`.
fn without_cascades(table: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(table);
    if let Some(first) = out.first_chunk_mut::<4>() {
        let wide = if f32::from_le_bytes(*first) >= 8.0 {
            8.0f32
        } else {
            0.0
        };
        *first = wide.to_le_bytes();
    }
}

/// What settings that wait for their pipelines make of the scene (DECISIONS.md #207).
struct Ahead {
    quality: Quality,
    /// They turn shadows on, and something casts some.
    shadows: bool,
    /// Whether the scene will have the light of its surroundings, and whether that is new.
    surrounded: bool,
    surroundings: bool,
    /// Whether it will show patterns of lights and probes, and whether one of them is new.
    patterns: bool,
    probes: bool,
    rich: bool,
    /// They turn ambient occlusion on.
    occlusion: bool,
    /// The shadows of the sun get softer with the distance.
    soft_sun: bool,
    impostors: bool,
}

impl Ahead {
    /// Whether nothing in it takes a shader that a scene without all of this does not have.
    const fn is_plain(&self) -> bool {
        !(self.shadows
            || self.surrounded
            || self.patterns
            || self.probes
            || self.occlusion
            || self.soft_sun)
    }

    fn of(scene: &Scene3d, cx: &mut PrepareContext<'_>) -> Result<Option<Self>, RenderError> {
        let Some(new) = cx.coming_settings() else {
            return Ok(None);
        };
        let now = cx.settings();
        let lights = &scene.lights;
        let casts = scene.sun().0.is_some_and(|sun| sun.shadows) || lights.lamps().next().is_some();
        let shadows = ShadowSettings::of(new).enabled && !ShadowSettings::of(now).enabled && casts;
        let surrounded = SurroundingsSettings::of(new).enabled
            && scene.environment.surroundings != Surroundings::None;
        let patterns = PatternSettings::of(new).enabled && lights.patterns().next().is_some();
        let probes = ProbeSettings::of(new).enabled && !scene.probes.is_empty();
        let rich = patterns && !PatternSettings::of(now).enabled
            || probes && !ProbeSettings::of(now).enabled;
        let ahead = Self {
            shadows,
            surrounded,
            surroundings: surrounded && !SurroundingsSettings::of(now).enabled,
            patterns,
            probes,
            rich,
            occlusion: AmbientOcclusionSettings::of(new).is_on(),
            soft_sun: ShadowSettings::of(new).softens(),
            impostors: ImpostorSettings::of(new).enabled && !ImpostorSettings::of(now).enabled,
            quality: Quality::of(cx, true, scene.types.executor())?,
        };
        Ok(Some(ahead))
    }
}

impl Quality {
    /// Of the settings of this frame, or of those that are `coming`.
    fn of(
        cx: &mut PrepareContext<'_>,
        coming: bool,
        executor: Option<&Executor>,
    ) -> Result<Self, RenderError> {
        let settings = cx.settings();
        let settings = cx.coming_settings().filter(|_| coming).unwrap_or(settings);
        let pbr = settings.get::<PbrSettings>();
        let mut quality = Self {
            tier: pbr.map_or(PbrTier::Medium, |pbr| pbr.tier),
            low_lights: pbr.map_or(16, |pbr| pbr.low_lights_per_cluster),
            prepared: [false; MODES],
            anti_aliasing: settings.get().copied().unwrap_or_default(),
            resolution: settings.get().copied().unwrap_or_default(),
        };
        // By number, as the settings cannot be borrowed over the calls below.
        let mut asked = [[false; 3]; 2];
        for mode in pbr.into_iter().flat_map(|pbr| &pbr.prepare) {
            let tier = usize::from(mode.tier != PbrTier::Low);
            let samples = match mode.anti_aliasing {
                AntiAliasing::Msaa4 => 2,
                AntiAliasing::Msaa2 => 1,
                _ => 0,
            };
            if let Some(asked) = asked.get_mut(tier).and_then(|tier| tier.get_mut(samples)) {
                *asked = true;
            }
        }
        for (tier, samples) in [PbrTier::Low, PbrTier::Medium].into_iter().zip(asked) {
            let modes = [AntiAliasing::Off, AntiAliasing::Msaa2, AntiAliasing::Msaa4];
            for (mode, _) in modes.into_iter().zip(samples).filter(|(_, asked)| *asked) {
                let state = cx.anti_aliasing(mode, executor)?;
                let at = Mode::new(tier, state.mode.samples()).index();
                if let Some(prepared) = quality.prepared.get_mut(at) {
                    *prepared = at != Mode::DEFAULT.index();
                }
            }
        }
        if quality.resolution != RenderResolution::Native {
            cx.scaling_ready(executor)?;
        }
        Ok(quality)
    }

    /// What the view of `camera` will be.
    fn next(
        &self,
        cx: &mut PrepareContext<'_>,
        camera: &Camera,
        executor: Option<&Executor>,
    ) -> Result<Next, RenderError> {
        let (mode, _, smooths) = self.of_camera(cx, camera, executor)?;
        let shaded = camera.debug_view == DebugView::None;
        Ok(Next {
            mode,
            high: shaded && camera.tier.unwrap_or(self.tier) == PbrTier::High,
            temporal: smooths == AntiAliasing::Temporal,
        })
    }

    /// The mode that `camera` wants, as the device has it, and the samples that it can have by now.
    fn of_camera(
        &self,
        cx: &mut PrepareContext<'_>,
        camera: &Camera,
        executor: Option<&Executor>,
    ) -> Result<(Mode, u32, AntiAliasing), RenderError> {
        // These views draw over the scene with pipelines for one sample.
        if camera.debug_view != DebugView::None {
            return Ok((Mode::DEFAULT, 1, AntiAliasing::Off));
        }
        let wanted = camera.anti_aliasing.unwrap_or(self.anti_aliasing);
        let state = cx.anti_aliasing(wanted, executor)?;
        let tier = camera.tier.unwrap_or(self.tier);
        let mode = Mode::new(tier, state.mode.samples());
        Ok((mode, state.samples(), state.mode))
    }
}

/// How far a view that is smoothed over time looks beside the place in the shadow maps in a frame, in texels: over
/// the frames it sees every point of the pattern of what is transparent (DECISIONS.md #188). The filter of `Low`
/// sees fewer of them at once.
fn pattern_step(frame: u64, tier: PbrTier) -> [f32; 2] {
    let bit = |at: u32| f32::from(u8::from(frame >> at & 1 == 1));
    let (a, b) = (bit(0), bit(1));
    // Two frames after another are at opposite corners.
    let x = a * 2.0 - 1.0;
    let y = if a == b { 1.0 } else { -1.0 };
    match tier {
        PbrTier::Low => [x + bit(2) - 0.5, y + bit(3) - 0.5],
        PbrTier::Medium | PbrTier::High => [x, y],
    }
}

fn make_wire(
    device: &mut Device,
    layout: BindGroupLayout,
    mesh: &GpuMesh,
) -> Result<Wire, RenderError> {
    let place = device.create_buffer(&BufferDescriptor {
        label: Some("wire mesh"),
        size: 16,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    })?;
    let mut bytes = [0; 16];
    ByteWriter::new(&mut bytes).u32(mesh.base_vertex.unsigned_abs());
    let binding = |binding, buffer| BindGroupEntry {
        binding,
        resource: BindingResource::Buffer(BufferBinding {
            buffer,
            offset: 0,
            size: None,
        }),
    };
    let group = device.write_buffer(place, 0, &bytes).and_then(|()| {
        device.create_bind_group(
            layout,
            &BindGroupDescriptor {
                label: Some("wire mesh"),
                entries: &[
                    binding(WIRE_BINDING, mesh.vertices),
                    binding(WIRE_PLACE, place),
                ],
            },
        )
    });
    match group {
        Ok(group) => Ok(Wire {
            group,
            place,
            used: true,
        }),
        Err(error) => {
            let _ = device.destroy_buffer(place);
            Err(error.into())
        }
    }
}

/// Frees what `entry` has on the device; it is no longer drawn.
fn lift(
    cx: &mut PrepareContext<'_>,
    draws: &mut DrawList,
    materials: &mut Materials,
    batches: &mut BatchTable,
    visible: &mut Shared,
    entry: &mut Entry,
) {
    if let Some(slot) = entry.draw.slot() {
        visible.remove(slot);
    }
    entry.draw.release(cx);
    draws.joints = draws.joints.saturating_sub(entry.joints.into());
    draws.skins_changed |= entry.joints != 0;
    entry.joints = 0;
    entry.posed = false;
    if let Some(material) = entry.material.take() {
        materials.release(cx, material);
    }
    if let Some((_, batch)) = entry.batch.take() {
        batches.release(batch);
    }
}

fn make_scene_slot(
    device: &mut Device,
    layout: BindGroupLayout,
    views: u64,
) -> Result<SceneSlot, RenderError> {
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("3d scene"),
        size: SceneSlot::size(views.max(1)),
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    })?;
    let group = device.create_bind_group(
        layout,
        &BindGroupDescriptor {
            label: Some("3d scene"),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer,
                    offset: 0,
                    size: NonZeroU64::new(SCENE_SIZE),
                }),
            }],
        },
    );
    match group {
        Ok(group) => Ok(SceneSlot {
            buffer,
            group,
            views,
        }),
        Err(err) => {
            let _ = device.destroy_buffer(buffer);
            Err(err.into())
        }
    }
}

impl Scene3d {
    /// Takes over a command. Counts in `stale` what is about something that is gone.
    fn take(
        &mut self,
        command: Command3d,
        stale: &mut u32,
        no_type: &mut u32,
    ) -> Result<(), RenderError> {
        match command {
            Command3d::Mesh(id, instance) => {
                if let Some(entry) = self.instances.get_mut(id) {
                    entry.note(id, &mut self.motion);
                    entry.instance = instance;
                    self.draws.touch(id, entry);
                } else if !self.instances.admits(id) {
                    *stale = stale.saturating_add(1);
                } else {
                    self.instances.insert(
                        id,
                        Entry {
                            instance,
                            draw: DrawObject::new(),
                            material: None,
                            batch: None,
                            state: State::Hidden,
                            joints: 0,
                            first_joint: 0,
                            mesh: 0,
                            dirty: true,
                            posed: false,
                            aside: false,
                        },
                    )?;
                    self.draws.dirty.push(id);
                }
            }
            Command3d::MeshTransform(id, transform) => match self.instances.get_mut(id) {
                Some(entry) => {
                    entry.note(id, &mut self.motion);
                    entry.instance.transform = transform;
                    self.draws.touch(id, entry);
                }
                None => *stale = stale.saturating_add(1),
            },
            Command3d::DespawnMesh(id) => {
                self.palettes.remove(&id);
                self.morphs.remove(id);
                if let Some(entry) = self.instances.remove(id) {
                    self.draws.gone.push(entry);
                    self.despawned.push(Despawned::Mesh(id));
                } else {
                    *stale = stale.saturating_add(1);
                }
            }
            Command3d::Camera(id, camera) => {
                if self.cameras.admits(id) {
                    self.cameras.insert(id, camera)?;
                } else {
                    *stale = stale.saturating_add(1);
                }
            }
            Command3d::DespawnCamera(id) => {
                if self.cameras.remove(id).is_some() {
                    self.gone_cameras.push(id);
                    self.despawned.push(Despawned::Camera(id));
                } else {
                    *stale = stale.saturating_add(1);
                }
            }
            Command3d::Light(id, crate::Light::Directional(sun)) if !sun.is_finite() => {
                // What it was goes on.
                self.broken.1 = self.broken.1.saturating_add(1);
                let known = self.lights.admits(id);
                *stale = stale.saturating_add(u32::from(!known));
            }
            Command3d::Light(id, light) => {
                let known = self.lights.set(id, light)?;
                *stale = stale.saturating_add(u32::from(!known));
            }
            Command3d::DespawnLight(id) => {
                if self.lights.remove(id) {
                    self.despawned.push(Despawned::Light(id));
                } else {
                    *stale = stale.saturating_add(1);
                }
            }
            Command3d::Probe(id, probe) => {
                let known = self.probes.set(id, probe)?;
                *stale = stale.saturating_add(u32::from(!known));
            }
            Command3d::CaptureProbe(id) => {
                *stale = stale.saturating_add(u32::from(!self.probes.again(id)));
            }
            Command3d::DespawnProbe(id) => {
                if self.probes.remove(id) {
                    self.despawned.push(Despawned::Probe(id));
                } else {
                    *stale = stale.saturating_add(1);
                }
            }
            Command3d::Environment(environment) => {
                let last = self.environment;
                self.environment = environment;
                let sky = &environment.sky;
                let colors = [sky.zenith, sky.horizon, sky.ground];
                if !colors.iter().all(|color| color.is_finite()) {
                    self.environment.sky = last.sky;
                    self.broken.0 = self.broken.0.saturating_add(1);
                }
                if !environment.ground.is_none_or(|ground| ground.is_finite()) {
                    self.environment.ground = last.ground;
                    self.broken.0 = self.broken.0.saturating_add(1);
                }
            }
            Command3d::MaterialShading(material, shading) => {
                let known = shading.and_then(|shading| {
                    let order = self.types.order(shading.kind)?;
                    Some(Shaded { order, shading })
                });
                if known.is_none() && shading.is_some() {
                    *no_type = no_type.saturating_add(1);
                }
                self.materials.shade(material, known)?;
            }
        }
        Ok(())
    }
}

impl RenderFeature for Scene3d {
    fn name(&self) -> &'static str {
        "3d"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn multisampled(&self) -> bool {
        true
    }

    fn make_room(&mut self, device: &mut Device) {
        self.shadows.make_room(device);
        self.impostors.give_back(device);
        self.receivers = None;
        self.surroundings.ask_again();
        self.sky_tables.ask_again();
        self.night.ask_again();
        self.probes.ask_again();
        self.patterns.ask_again();
        self.rich.ask_again();
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        let pipelines = Pipelines::new(cx, self.with_inputs)?;
        self.inputs = match pipelines.scene.scene_with_inputs {
            Some(layout) if self.with_inputs => {
                let plain = Plain::of(cx.assets());
                Some(InputBindings::new(cx.device(), layout, plain)?)
            }
            _ => None,
        };
        self.types.init(cx, &pipelines);
        self.maps.init(cx, &pipelines)?;
        self.modes.reset();
        self.extras.init(cx, &pipelines, self.inputs.is_some())?;
        self.shadows.init(cx, &pipelines)?;
        let module = pipelines.no_module();
        self.surroundings.init(cx, &pipelines.scene, module)?;
        self.sky_tables.init(cx, &pipelines.scene, module)?;
        self.night.init(cx, &pipelines.scene, module)?;
        self.surrounding = None;
        self.probes.reset();
        self.patterns.reset();
        self.patterned = false;
        self.rich.init(cx, &pipelines.scene)?;
        self.enriching = None;
        self.receivers = None;
        self.soft_sun.init(cx, &pipelines.scene)?;
        self.ignored.iter_mut().for_each(Vec::clear);
        self.shadow_work = ShadowWork::default();
        self.motion.reset();
        self.morphs.init(cx)?;
        self.impostors.init(cx, &pipelines)?;
        self.morphing = false;
        self.pipelines = Some(pipelines);
        self.scene = None;
        self.old_scenes.clear();
        self.wires.clear();
        self.materials.invalidate();
        self.slots.clear();
        self.draws.seen = None;
        self.draws.stale = true;
        Ok(())
    }

    fn validate_settings(&self, settings: &RenderSettings) -> Result<(), RenderError> {
        LightSettings::of(settings).validate()?;
        ShadowSettings::of(settings).validate()?;
        SurroundingsSettings::of(settings).validate()?;
        ProbeSettings::of(settings).validate()?;
        PatternSettings::of(settings).validate()?;
        AmbientOcclusionSettings::of(settings).validate()?;
        if let Some(quality) = settings.get::<PbrSettings>() {
            quality.validate()?;
        }
        if let Some(lod) = settings.get::<LodSettings>() {
            lod.validate()?;
        }
        match settings.get::<CullSettings>() {
            // A NaN is not at least 0.
            Some(cull) if !(0.0..f32::INFINITY).contains(&cull.min_screen_size) => {
                Err(RenderError::invalid(
                    "cull settings",
                    "min_screen_size is not finite and positive",
                ))
            }
            _ => Ok(()),
        }
    }

    fn quality(&self, level: QualityLevel, limits: &Limits, settings: &mut RenderSettings) {
        crate::quality::set_level(level, limits, settings);
    }

    fn memory_change(&self, settings: &RenderSettings) -> i64 {
        self.shadows.memory_change(&ShadowSettings::of(settings))
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let (mut stale, mut no_type) = (0u32, 0u32);
        self.despawned.clear();
        self.motion.begin_frame();
        let (ids, mut stale_types, mut untyped) = (cx.ids().clone(), 0u32, 0u32);
        // A command that fails is no reason to lose the others: the first error is told at the end.
        let mut result = Ok(());
        for command in cx.commands::<MaterialTypeCommand>() {
            let materials = &mut self.materials;
            match self.types.command(command, materials, &ids, &mut untyped) {
                Ok(true) => {}
                Ok(false) => stale_types = stale_types.saturating_add(1),
                Err(error) => result = result.and(Err(error)),
            }
        }
        cx.stale_ids(MaterialTypeId::KIND, stale_types);
        if untyped != 0 {
            cx.warn(format!(
                "{untyped} materials had a material type that was removed: they are drawn as built in"
            ));
        }
        for StarsCommand(stars) in cx.commands::<StarsCommand>() {
            self.stars = stars;
        }
        for command in cx.commands::<Command3d>() {
            result = result.and(self.take(command, &mut stale, &mut no_type));
        }
        let mut lost = Lost::default();
        for command in cx.commands::<GroupCommand>() {
            match self.groups.command(command, &mut self.motion, &mut lost) {
                Ok(Some(id)) => self.despawned.push(Despawned::Group(id)),
                Ok(None) => {}
                Err(error) => result = result.and(Err(error)),
            }
        }
        stale = stale.saturating_add(lost.stale);
        let (environments, suns) = std::mem::take(&mut self.broken);
        let error = |what| RenderError::invalid(what, "not finite: the last one stays");
        cx.skipped("environment", environments, error("sky or ground"));
        cx.skipped("light", suns, error("directional light"));
        if lost.beyond != 0 {
            cx.warn(format!(
                "{} ranges of instances begin beyond the end of their group: they are left out",
                lost.beyond
            ));
        }
        for id in self.despawned.drain(..) {
            match id {
                Despawned::Mesh(id) => cx.ids().release(id),
                Despawned::Group(id) => cx.ids().release(id),
                Despawned::Camera(id) => cx.ids().release(id),
                Despawned::Light(id) => cx.ids().release(id),
                Despawned::Probe(id) => cx.ids().release(id),
            }
        }
        let mut pending = None;
        for command in cx.commands::<PaletteCommand>() {
            match command {
                PaletteCommand::Begin(id, count) => {
                    pending = None;
                    if self.instances.get(id).is_some() {
                        self.pending_palette.clear();
                        match self.pending_palette.try_reserve(count) {
                            Ok(()) => pending = Some((id, count)),
                            Err(_) => result = result.and(Err(RenderError::out_of_memory(count))),
                        }
                    } else {
                        stale = stale.saturating_add(1);
                    }
                }
                PaletteCommand::Joint(matrix) => {
                    if let Some((id, count)) = pending {
                        self.pending_palette.push(matrix);
                        if self.pending_palette.len() == count {
                            // Publish only a complete update. Reuse the old storage on the next one.
                            std::mem::swap(
                                self.palettes.entry(id).or_default(),
                                &mut self.pending_palette,
                            );
                            // A longer or shorter one may be enough now, or no more.
                            let same_len = self.palettes.get(&id).map(Vec::len)
                                == Some(self.pending_palette.len());
                            if let Some(entry) = self.instances.get_mut(id) {
                                if entry.batch.is_some() && same_len {
                                    let MeshInstance {
                                        transform, frame, ..
                                    } = &entry.instance;
                                    let old = &self.pending_palette;
                                    self.motion.poses(id, transform, *frame, old);
                                }
                                match entry.state {
                                    State::Hidden => {}
                                    // Its bounds follow the pose.
                                    State::Drawn if same_len => self.draws.pose(id, entry),
                                    _ => self.draws.touch(id, entry),
                                }
                            }
                            pending = None;
                        }
                    }
                }
            }
        }
        for command in cx.commands::<MorphCommand>() {
            let instances = &mut self.instances;
            let known = |id| instances.contains(id);
            match self.morphs.command(command, known, &mut stale) {
                Ok(Some(id)) => {
                    if let Some(entry) = instances.get_mut(id)
                        && entry.batch.is_some()
                    {
                        self.draws.touch(id, entry);
                    }
                }
                Ok(None) => {}
                Err(error) => result = result.and(Err(error)),
            }
        }
        stale = stale.saturating_add(self.materials.settle(cx.assets()));
        cx.stale_ids("3d object", stale);
        if no_type != 0 {
            cx.warn(format!(
                "{no_type} materials got a material type that this scene does not have"
            ));
        }
        if !cx.is_active() {
            self.draws.tidy(&self.instances);
            self.lights.tidy();
            self.groups.tidy();
        }
        result
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        // The table's share goes first, so that this one is the only one and changes in place.
        drop(cx.table().remove::<VisibleObjects>());
        let mut visible = std::mem::take(&mut self.visible).unwrap_or_default();
        let result = self.prepare_views(cx, Arc::make_mut(&mut visible));
        if result.is_err() {
            // The batches went with the frame.
            self.draws.stale = true;
        }
        cx.table().insert(VisibleObjects(Arc::clone(&visible)));
        self.visible = Some(visible);
        result
    }

    fn build_frame(&self, graph: &mut RenderGraphBuilder) -> Result<(), RenderError> {
        if self.morphing {
            Morphs::build(graph);
        }
        if self.gathers {
            SurroundingsMaps::build(graph);
        }
        self.impostors.build(graph);
        self.shadows.build(graph, &self.shadow_work);
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let Some(entry) = self.views.iter().find(|entry| entry.index == view.index()) else {
            return Ok(());
        };
        match stage {
            // With several samples that who asked gets a depth of its own, with one.
            BuildStage::Depth
                if (graph.asked::<SceneDepth>() || graph.asked::<SceneNormals>())
                    && view.samples() == 1
                    || entry.prepass =>
            {
                let single = |mode: Mode| {
                    if view.samples() == mode.samples() {
                        mode
                    } else {
                        Mode::DEFAULT
                    }
                };
                self.passes.note(
                    (single(entry.drawn), DEPTH_BIT),
                    (single(entry.wanted), DEPTH_BIT),
                );
                let normals = view.samples() == 1 && graph.asked::<SceneNormals>();
                if normals {
                    self.asked_normals.store(true, Ordering::Relaxed);
                }
                depth_prepass(graph, entry.index, view, normals && self.has_normals)
            }
            BuildStage::Opaque => self.opaque(graph, entry, view),
            BuildStage::Transparent if debug_index(entry.mode).is_none() => {
                if entry.stars > 0 {
                    stars(graph, entry)?;
                }
                if entry.blends {
                    self.transparent(graph, entry)?;
                }
                Ok(())
            }
            BuildStage::AfterScene if entry.capture => match self.rich.made() {
                Some(kit) => self.probes.build(kit, graph),
                None => Ok(()),
            },
            BuildStage::AfterScene => {
                if graph.asked::<SceneMotion>() {
                    self.asked_motion.store(true, Ordering::Relaxed);
                }
                match entry.motion {
                    Some(motion) => self.motion.build(graph, view, motion),
                    None => Ok(()),
                }
            }
            BuildStage::ObjectIds if entry.late_ids => Motion::build_ids(graph, entry.index),
            _ => Ok(()),
        }
    }

    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let Some(entry) = self.views.iter().find(|entry| entry.index == view.index()) else {
            return Ok(());
        };
        if let Some(at) = debug_index(entry.mode) {
            debug_mesh(graph, entry, at)?;
        }
        match entry.mode {
            DebugView::Shadows => self.show_shadows(graph, entry)?,
            DebugView::ShadowAtlas => self.shadows.show(graph)?,
            mode => {
                if let Some(value) = MaterialValue::of(mode) {
                    show_values(graph, entry, value)?;
                }
            }
        }
        if entry.mode == DebugView::ObjectIds
            && let Some(pipelines) = self.pipelines
            && let Some(ids) = graph.written_slot::<SceneObjectIds>()
        {
            // The object-id debug view replaces the lit image (DECISIONS.md #36).
            let color = graph.slot::<SceneColor>()?;
            let mut pass = graph.raster_pass("object id view");
            let group =
                pass.bind_group(pipelines.id_view_layout, &[(0, GraphBinding::Texture(ids))]);
            let color = pass.write_color(color, ColorLoad::Load);
            pass.record(move |ctx, rp| {
                let (view_group, view_offset) = ctx.view_bind_group();
                rp.set_pipeline(ctx.data::<SceneData>()?.pipelines()?.id_view);
                rp.set_bind_group(0, view_group, &[view_offset]);
                rp.set_bind_group(1, ctx.bind_group(group)?, &[]);
                rp.draw(0..3, 0..1);
                Ok(())
            });
            graph.set_slot::<SceneColor>(color);
        }
        Ok(())
    }
}

/// The stars of a view, before what lets light through.
fn stars(graph: &mut RenderGraphBuilder, entry: &ViewEntry) -> Result<(), RenderError> {
    let (index, count) = (entry.index, entry.stars.saturating_mul(6));
    let color = graph.slot::<SceneColor>()?;
    let depth = graph.slot::<SceneDepth>()?;
    let mut pass = graph.raster_pass("stars");
    let color = pass.write_color(color, ColorLoad::Load);
    pass.read_depth(depth);
    pass.record(move |ctx, rp| {
        let scene = ctx.data::<SceneData>()?;
        let view = scene.require(index)?;
        let Some(points) = scene.gathering.stars else {
            return Ok(());
        };
        let mut state = DrawState::new(ctx);
        state.pipeline(rp, points.pipeline);
        let (group, offset) = ctx.view_bind_group();
        state.bind_group(rp, 0, group, &[offset]);
        let (group, offset) = view.bind_group();
        state.bind_group(rp, 1, group, &[offset]);
        state.bind_group(rp, 2, points.group, &[]);
        rp.draw(0..count, 0..1);
        Ok(())
    });
    graph.set_slot::<SceneColor>(color);
    Ok(())
}

impl Scene3d {
    /// The lit meshes and the sky behind them.
    fn opaque(
        &self,
        graph: &mut RenderGraphBuilder,
        entry: &ViewEntry,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let (index, samples) = (entry.index, view.samples());
        let color = graph.slot::<SceneColor>()?;
        let depth = graph.slot::<SceneDepth>()?;
        // The object-id target, when the view has one: a second color target of the pass.
        let ids = graph.slot::<SceneObjectIds>().ok();
        let load = if graph.is_readable(depth) {
            DepthLoad::Load
        } else {
            DepthLoad::Clear(0.0)
        };
        let inputs = ViewInputs::find(graph);
        let surrounding = self.surrounding.zip(self.scene);
        if inputs.is_some() && self.inputs.is_none() && surrounding.is_none() {
            self.unread_inputs.store(true, Ordering::Relaxed);
        }
        let wants_inputs = inputs.is_some() && self.inputs.is_some();
        let all_inputs = inputs;
        // They come when their pipelines are there.
        let inputs = inputs.filter(|_| self.modes.has_inputs(entry.drawn));
        let atlas = graph.written_slot::<ShadowAtlas>();
        let soft = self.soften_sun(graph, entry, view, atlas);
        let mut pass = graph.raster_pass("opaque");
        let enriching = self.enriching.filter(|_| entry.rich).zip(self.scene);
        let rich = enriching.map(|(bindings, scene)| {
            let atlas = atlas.filter(|_| entry.shadows.is_some());
            let scene = (scene.of_view(entry.offset), entry.offset);
            bindings.bind(
                &mut pass,
                scene,
                all_inputs.as_ref(),
                (atlas, soft),
                entry.probes,
            )
        });
        let surroundings = surrounding.map(|(bindings, scene)| {
            let atlas = atlas.filter(|_| entry.shadows.is_some());
            bindings.bind(
                &mut pass,
                scene.of_view(entry.offset),
                all_inputs.as_ref(),
                atlas,
                soft,
            )
        });
        let shadows = self.bind_shadows(&mut pass, entry, inputs.as_ref(), (atlas, soft));
        let inputs = match (inputs, self.inputs, self.scene) {
            (Some(inputs), Some(bindings), Some(scene)) => {
                Some(bindings.bind(&mut pass, scene.buffer, &inputs))
            }
            _ => None,
        };
        let color = pass.write_color(color, ColorLoad::Clear(view.sample_color(entry.clear)));
        let ids = ids.map(|ids| pass.write_color(ids, ColorLoad::Clear(LinearRgba::TRANSPARENT)));
        let depth = pass.write_depth(depth, load);
        let with_ids = ids.is_some();
        let built = pass_bit(inputs.is_some(), with_ids);
        let wanted = pass_bit(wants_inputs, with_ids);
        self.passes
            .note((entry.drawn, built), (entry.wanted, wanted));
        pass.record(move |ctx, rp| {
            let scene = ctx.data::<SceneData>()?;
            let view = scene.require(index)?;
            let shape = PassShape {
                kind: GeometryPassKind::Color,
                object_ids: with_ids,
                inputs,
                shadows,
                surroundings,
                rich,
                normals: false,
                samples,
            };
            let mut state = draw_geometry::<Meshes>(scene, ctx, rp, view, shape)?;
            if view.draws.sky {
                let pipelines = scene.pipelines()?;
                let other = scene.mode(view.draws.mode).filter(|_| samples != 1);
                let [without, with] = other
                    .map_or([Some(pipelines.sky), Some(pipelines.sky_ids)], |other| {
                        other.sky
                    });
                let sky = if with_ids { with } else { without };
                let row = if samples == 1 { 0 } else { 1 };
                let image = scene.gathering.background.get(row);
                let image = image.and_then(|row| *row.get(usize::from(with_ids))?);
                let image = image.filter(|_| view.draws.image);
                let image = image.zip(surroundings).zip(scene.gathering.behind);
                let air = scene.gathering.behind.filter(|_| scene.gathering.air);
                let background = scene.gathering.background.get(row);
                let background = background.and_then(|row| *row.get(usize::from(with_ids))?);
                if let Some((pipeline, behind)) = background.zip(air).filter(|_| view.draws.image) {
                    state.pipeline(rp, pipeline);
                    let (group, offset) = view.bind_group();
                    state.bind_group(rp, 1, group, &[offset]);
                    state.bind_group(rp, 2, behind, &[]);
                    rp.draw(0..3, 0..1);
                    return Ok(());
                }
                if let Some(((pipeline, [group, _]), behind)) = image {
                    state.pipeline(rp, pipeline);
                    let group = ctx.bind_group(group)?;
                    state.bind_group(rp, 1, group, &[view.draws.scene_offset]);
                    state.bind_group(rp, 2, behind, &[]);
                    rp.draw(0..3, 0..1);
                    return Ok(());
                }
                state.pipeline(
                    rp,
                    sky.ok_or_else(RenderError::missing_frame_data::<SceneData>)?,
                );
                // Its layout has no inputs.
                let (group, offset) = view.bind_group();
                state.bind_group(rp, 1, group, &[offset]);
                rp.draw(0..3, 0..1);
            }
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        graph.set_slot::<SceneDepth>(depth);
        if let Some(ids) = ids {
            graph.set_slot::<SceneObjectIds>(ids);
        }
        Ok(())
    }

    /// Group 1 with the shadows of a view, if it has some.
    fn bind_shadows(
        &self,
        pass: &mut RasterPass<'_>,
        entry: &ViewEntry,
        inputs: Option<&ViewInputs>,
        (atlas, soft): (Option<GraphTexture>, Option<SoftShadow>),
    ) -> Option<GraphBindGroup> {
        let atlas = atlas.filter(|_| entry.shadows.is_some())?;
        let (receivers, scene) = (self.receivers?, self.scene?);
        let (scene, inputs) = SoftShadow::receive(soft, scene.of_view(entry.offset), inputs);
        Some(receivers.bind(pass, scene, inputs.as_ref(), atlas))
    }

    /// The pass for `ShadowSettings::soft_sun`, where the view has it.
    fn soften_sun(
        &self,
        graph: &mut RenderGraphBuilder,
        entry: &ViewEntry,
        view: &ViewDesc,
        atlas: Option<GraphTexture>,
    ) -> Option<SoftShadow> {
        let (table, atlas) = (entry.soft?, atlas?);
        let (receivers, scene) = (self.receivers?, self.scene?);
        let scene = (scene.of_view(entry.offset), entry.offset);
        let before = LightingInput::SunShadow.get(graph);
        let light = self
            .soft_sun
            .build(graph, view, &receivers, scene, atlas, before)?;
        Some(SoftShadow { light, table })
    }

    /// Draws the meshes again with the shadows that fall on them.
    fn show_shadows(
        &self,
        graph: &mut RenderGraphBuilder,
        entry: &ViewEntry,
    ) -> Result<(), RenderError> {
        let index = entry.index;
        let color = graph.slot::<SceneColor>()?;
        let depth = graph.slot::<SceneDepth>()?;
        let atlas = graph.written_slot::<ShadowAtlas>();
        let mut pass = graph.raster_pass("shadow view");
        let Some(shadows) = self.bind_shadows(&mut pass, entry, None, (atlas, None)) else {
            return Ok(());
        };
        let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        pass.read_depth(depth);
        pass.record(move |ctx, rp| {
            let scene = ctx.data::<SceneData>()?;
            let view = scene.require(index)?;
            let mut state = DrawState::new(ctx);
            let (group, offset) = ctx.view_bind_group();
            state.bind_group(rp, 0, group, &[offset]);
            let group = ctx.bind_group(shadows)?;
            state.bind_group(rp, 1, group, &[view.draws.scene_offset]);
            state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
            for draw in scene.draws(&view.draws) {
                let (layout, extra) = (draw.layout(), Extra::ShadowLight);
                let own = scene.extras.own((0, false), Mode::DEFAULT, layout, extra);
                if let Some((pipeline, _)) = own {
                    state.pipeline(rp, pipeline);
                    state.bind_group(rp, 2, draw.batch.group, &[]);
                    draw.draw(rp, &mut state);
                }
            }
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        Ok(())
    }

    /// Draws what lets light through over everything else, the farthest first, and then the ids of what is
    /// rather there than not: only the color is blended, and devices need not have different blending for
    /// two targets.
    fn transparent(
        &self,
        graph: &mut RenderGraphBuilder,
        entry: &ViewEntry,
    ) -> Result<(), RenderError> {
        let (index, mode) = (entry.index, entry.drawn.single());
        let draw_all = move |ctx: &PassContext<'_>,
                             rp: &mut RenderPass<'_>,
                             ids: bool,
                             shadows: Option<GraphBindGroup>,
                             surroundings: Option<[GraphBindGroup; 2]>,
                             rich: Rich<[GraphBindGroup; 2]>| {
            let scene = ctx.data::<SceneData>()?;
            let view = scene.require(index)?;
            let mut state = DrawState::new(ctx);
            let (group, offset) = ctx.view_bind_group();
            state.bind_group(rp, 0, group, &[offset]);
            let (lit, offset) = view.bind_group();
            let shadowed = match shadows {
                Some(shadows) => Some(ctx.bind_group(shadows)?),
                None => None,
            };
            let both = |groups: Option<[GraphBindGroup; 2]>| match groups {
                Some([taking, other]) => {
                    Ok(Some([ctx.bind_group(taking)?, ctx.bind_group(other)?]))
                }
                None => Ok::<_, RenderError>(None),
            };
            let surrounded = both(surroundings)?;
            let rich = match rich {
                Some((patterns, probes)) => both(Some(patterns))?.zip(Some(both(probes)?)),
                None => None,
            };
            state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
            for draw in scene.blended(&view.draws) {
                let Cut::Blend { unlit, .. } = draw.batch.key.cut else {
                    continue;
                };
                if !unlit && (surrounded.is_some() || rich.is_some()) {
                    let extra = Extra::BlendedSurrounded;
                    let groups = (surrounded, rich);
                    let own = scene.surrounded(&draw, (&view.draws, mode), extra, groups);
                    if let Some((pipeline, maps, [taking, other])) = own {
                        let own = draw.batch.maps.filter(|_| maps);
                        let takes = draw.batch.key.shadows.receives;
                        state.pipeline(rp, pipeline);
                        state.bind_group(rp, 1, if takes { taking } else { other }, &[offset]);
                        state.bind_group(rp, 2, own.unwrap_or(draw.batch.group), &[]);
                        draw.draw(rp, &mut state);
                        continue;
                    }
                }
                let receives = shadowed.filter(|_| draw.batch.key.shadows.receives && !unlit);
                if let Some(shadowed) = receives {
                    let extra = Extra::Blended {
                        shadows: true,
                        unlit,
                    };
                    let own = scene.extras.own(draw.look(), mode, draw.layout(), extra);
                    if let Some((pipeline, maps)) = own {
                        let own = draw.batch.maps.filter(|_| maps);
                        state.pipeline(rp, pipeline);
                        state.bind_group(rp, 1, shadowed, &[offset]);
                        state.bind_group(rp, 2, own.unwrap_or(draw.batch.group), &[]);
                        draw.draw(rp, &mut state);
                        continue;
                    }
                }
                state.bind_group(rp, 1, lit, &[offset]);
                let extra = if ids {
                    Extra::BlendedIds
                } else {
                    Extra::Blended {
                        shadows: false,
                        unlit,
                    }
                };
                let found = scene.extras.pick(draw.look(), mode, draw.layout(), extra);
                let Some((pipeline, maps)) = found else {
                    continue;
                };
                let own = draw.batch.maps.filter(|_| maps);
                state.pipeline(rp, pipeline);
                state.bind_group(rp, 2, own.unwrap_or(draw.batch.group), &[]);
                draw.draw(rp, &mut state);
            }
            Ok(())
        };
        let depth = graph.slot::<SceneDepth>()?;
        let color = graph.slot::<SceneColor>()?;
        let atlas = graph.written_slot::<ShadowAtlas>();
        let mut pass = graph.raster_pass("transparent");
        let shadows = self.bind_shadows(&mut pass, entry, None, (atlas, None));
        let surroundings = self.surrounding.zip(self.scene).map(|(bindings, scene)| {
            let atlas = atlas.filter(|_| entry.shadows.is_some());
            bindings.bind(&mut pass, scene.of_view(entry.offset), None, atlas, None)
        });
        let enriching = self.enriching.filter(|_| entry.rich).zip(self.scene);
        let rich = enriching.map(|(bindings, scene)| {
            let atlas = atlas.filter(|_| entry.shadows.is_some());
            let scene = (scene.of_view(entry.offset), entry.offset);
            bindings.bind(&mut pass, scene, None, (atlas, None), entry.probes)
        });
        let color = pass.write_color(color, ColorLoad::Load);
        pass.read_depth(depth);
        pass.record(move |ctx, rp| draw_all(ctx, rp, false, shadows, surroundings, rich));
        graph.set_slot::<SceneColor>(color);
        if let Ok(ids) = graph.slot::<SceneObjectIds>() {
            let mut pass = graph.raster_pass("transparent ids");
            let ids = pass.write_color(ids, ColorLoad::Load);
            pass.read_depth(depth);
            pass.record(move |ctx, rp| draw_all(ctx, rp, true, None, None, None));
            graph.set_slot::<SceneObjectIds>(ids);
        }
        Ok(())
    }
}

/// Draws the meshes again with a diagnostic color, where their depth is.
fn debug_mesh(
    graph: &mut RenderGraphBuilder,
    entry: &ViewEntry,
    at: usize,
) -> Result<(), RenderError> {
    let (index, wire) = (entry.index, entry.mode == DebugView::Wireframe);
    let normals = entry.mode == DebugView::Normals;
    let color = graph.slot::<SceneColor>()?;
    let depth = graph.slot::<SceneDepth>()?;
    let mut pass = graph.raster_pass("debug mesh");
    let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::TRANSPARENT));
    let depth = pass.write_depth(depth, DepthLoad::Load);
    pass.record(move |ctx, rp| {
        let scene = ctx.data::<SceneData>()?;
        let missing = RenderError::missing_frame_data::<SceneData>;
        let view = scene.require(index)?;
        let family = scene.pipelines()?.debug.get(at).ok_or_else(missing)?;
        let mut state = DrawState::new(ctx);
        let (group, offset) = ctx.view_bind_group();
        state.bind_group(rp, 0, group, &[offset]);
        let (group, offset) = view.bind_group();
        state.bind_group(rp, 1, group, &[offset]);
        state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
        // Each level finds its own depth, so an object that fades needs nothing else here.
        for draw in scene.draws(&view.draws) {
            let batch = draw.batch;
            let sided = scene
                .passes(&draw, Mode::DEFAULT)
                .and_then(|own| own.sided.as_ref());
            let own = sided.and_then(|own| own.debug.get(at).copied().flatten());
            // With their maps, where the pipelines are there. Two-sided ones show those of the mesh.
            let mapped = batch.maps.filter(|_| normals && sided.is_none());
            if let Some(group) = mapped
                && let Some(pipeline) = scene.map_normals.pick(batch.gpu.compact, batch.skinned())
            {
                state.pipeline(rp, pipeline);
                state.bind_group(rp, 2, group, &[]);
                draw.draw(rp, &mut state);
                continue;
            }
            state.pipeline(rp, own.unwrap_or_else(|| draw.pipeline(family)));
            if wire {
                state.bind_group(rp, 2, batch.wire.unwrap_or(batch.group), &[]);
                // Corner by corner: the indices are the only attribute.
                state.vertex_buffer(rp, batch.gpu.indices, 0, None);
                rp.draw(batch.indices(draw.level), draw.instances);
            } else {
                state.bind_group(rp, 2, batch.group, &[]);
                draw.draw(rp, &mut state);
            }
        }
        Ok(())
    });
    graph.set_slot::<SceneColor>(color);
    graph.set_slot::<SceneDepth>(depth);
    Ok(())
}

/// Draws the meshes again with a value of their material, where their depth is.
fn show_values(
    graph: &mut RenderGraphBuilder,
    entry: &ViewEntry,
    value: MaterialValue,
) -> Result<(), RenderError> {
    let index = entry.index;
    let color = graph.slot::<SceneColor>()?;
    let depth = graph.slot::<SceneDepth>()?;
    let mut pass = graph.raster_pass("material view");
    let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::TRANSPARENT));
    pass.read_depth(depth);
    pass.record(move |ctx, rp| {
        let scene = ctx.data::<SceneData>()?;
        let view = scene.require(index)?;
        let mut state = DrawState::new(ctx);
        let (group, offset) = ctx.view_bind_group();
        state.bind_group(rp, 0, group, &[offset]);
        let (group, offset) = view.bind_group();
        state.bind_group(rp, 1, group, &[offset]);
        state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
        for draw in scene.draws(&view.draws) {
            let (layout, extra) = (draw.layout(), Extra::Value(value));
            let look = (0, draw.look().1);
            let own = scene.extras.own(look, Mode::DEFAULT, layout, extra);
            if let Some((pipeline, maps)) = own {
                let own = draw.batch.maps.filter(|_| maps);
                state.pipeline(rp, pipeline);
                state.bind_group(rp, 2, own.unwrap_or(draw.batch.group), &[]);
                draw.draw(rp, &mut state);
            }
        }
        Ok(())
    });
    graph.set_slot::<SceneColor>(color);
    Ok(())
}

/// Draws the depth of what the opaque pass draws, from the same list and batches.
///
/// What the picture needs before it is lit is drawn here as well: the normals (#174) are a color target of
/// this pass, with fragment entries that write them. The motion is made after the scene (#184). Occlusion
/// culling on the GPU builds its pyramid from this depth, and draws what it then finds in a second
/// pass of this kind.
fn depth_prepass(
    graph: &mut RenderGraphBuilder,
    index: ViewIndex,
    view: &ViewDesc,
    with_normals: bool,
) -> Result<(), RenderError> {
    let depth = graph.slot::<SceneDepth>()?;
    let samples = view.samples();
    let normals = with_normals.then(|| {
        let (width, height) = view.extent();
        let desc = TextureDesc::new(width, height, SCENE_NORMALS_FORMAT);
        graph.create_texture("scene normals", desc)
    });
    let mut pass = graph.raster_pass("depth prepass");
    let depth = pass.write_depth(depth, DepthLoad::Clear(0.0));
    let normals = normals.map(|n| pass.write_color(n, ColorLoad::Clear(LinearRgba::TRANSPARENT)));
    pass.record(move |ctx, rp| {
        let scene = ctx.data::<SceneData>()?;
        let view = scene.require(index)?;
        let shape = PassShape::depth(samples, with_normals);
        draw_geometry::<Meshes>(scene, ctx, rp, view, shape).map(drop)
    });
    if let Some(normals) = normals {
        graph.set_slot::<SceneNormals>(normals);
    }
    graph.set_slot::<SceneDepth>(depth);
    Ok(())
}

/// The number of a camera, for what remembers it from frame to frame.
fn identity(camera: CameraId) -> u64 {
    let raw = pragma_renderer_core::ObjectId::raw(camera);
    u64::from(raw.generation()) << 32 | u64::from(raw.index())
}

/// Writes `Scene` of `pragma::scene3d`: all light times the view's pre-exposure (DECISIONS.md #111).
fn write_scene(
    out: &mut [u8],
    light: Option<&DirectionalLight>,
    environment: &Environment,
    view: &ViewEntry,
    clusters: &Clusters,
) {
    let (sky, pre) = (&environment.sky, view.pre_exposure);
    let mut w = ByteWriter::new(out);
    match light {
        Some(light) => {
            let d = light.direction.normalize_or(Vec3::NEG_Y);
            w.f32s(&[d.x, d.y, d.z, 1.0]);
            let c = light.color.scaled(light.illuminance).scaled(pre);
            w.f32s(&[c.r, c.g, c.b]);
        }
        None => w.f32s(&[0.0; 7]),
    }
    w.u32(u32::from(view.shadows.is_some()));
    for color in [sky.zenith, sky.horizon, ground_of(environment, light)] {
        w.f32s(&color.scaled(pre).to_array());
    }
    // The clear color has it already.
    let LinearRgba { r, g, b, .. } = view.clear;
    let sky = match (view.sky, view.capture) {
        (false, _) => 0.0,
        (true, false) => 1.0,
        // Without the sun and the moon in it.
        (true, true) => 2.0,
    };
    w.f32s(&[r, g, b, sky]);
    w.f32s(&clusters.forward);
    w.f32s(&clusters.tiles);
    for word in clusters.grid.into_iter().chain(clusters.lists) {
        w.u32(word);
    }
    match view.fog {
        Some(fog) => {
            w.f32s(&[fog.axis.x, fog.axis.y, fog.axis.z, fog.density]);
            let c = fog.color.scaled(pre);
            w.f32s(&[c.r, c.g, c.b, fog.start]);
        }
        // Air alone goes through the same branch, as a fog of nothing.
        None if view.air.is_some() => w.f32s(&[0.0, 0.0, 0.0, -1.0e9, 0.0, 0.0, 0.0, 0.0]),
        None => w.f32s(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0]),
    }
    match view.air {
        Some(air) => {
            w.f32s(&air.rayleigh);
            w.f32s(&air.mie);
            w.f32s(&air.around.map(|c| c * pre));
            w.f32s(&[1.0]);
        }
        None => w.f32s(&[0.0; 12]),
    }
}

/// Every value the shaders read is where the Rust side writes it, by the offsets and matrix
/// layouts in the compiled SPIR-V.
#[test]
fn shader_structs_match_the_uploads() {
    use crate::material::material_bytes;
    use crate::spirv::{members, read};
    use pragma_renderer_core::MaterialDesc;

    let lit = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::lit").then_some(spirv))
        .unwrap();

    let desc = MaterialDesc {
        base_color: LinearRgba::new(0.1, 0.2, 0.3, 0.4),
        emissive: LinearRgba::rgb(5.0, 6.0, 7.0),
        metallic: 0.25,
        roughness: 0.75,
        unlit: true,
        ..MaterialDesc::default()
    };
    let bytes = material_bytes(&desc, Some(7), false);
    let layout = members(lit, "MaterialData");
    let material = |name, lane| read(&bytes, &layout, name, lane);
    assert_eq!(
        [0, 1, 2, 3].map(|i| material("base_color", i)),
        desc.base_color.to_array()
    );
    assert_eq!([0, 1, 2].map(|i| material("emissive", i)), [5.0, 6.0, 7.0]);
    assert_eq!([0, 1, 2].map(|i| material("params", i)), [0.25, 0.75, 1.0]);
    assert_eq!(material("params", 3).to_bits(), 7);

    let light = DirectionalLight {
        direction: Vec3::X,
        color: LinearRgba::rgb(1.0, 2.0, 3.0),
        illuminance: 2.0,
        shadows: true,
    };
    let sky = crate::Sky {
        zenith: LinearRgba::rgb(1.0, 2.0, 3.0),
        horizon: LinearRgba::rgb(4.0, 5.0, 6.0),
        ground: LinearRgba::rgb(7.0, 8.0, 9.0),
    };
    let mut bytes = [0; SCENE_SIZE as usize];
    let clusters = Clusters {
        forward: [1.0, 2.0, 3.0, 4.0],
        tiles: [5.0, 6.0, 7.0, 8.0],
        grid: [9, 10, 11, 12],
        lists: [13, 14, 15, 16],
    };
    let environment = Environment {
        sky,
        ..Environment::default()
    };
    let mut view = ViewEntry {
        stretched: false,
        index: ViewIndex(0),
        offset: 0,
        camera: pragma_renderer_core::IdSpace::new().reserve(),
        state: 0,
        sky: false,
        clear: LinearRgba::new(17.0, 18.0, 19.0, 0.0),
        mode: DebugView::None,
        blends: false,
        prepass: false,
        fog: Some(ViewFog {
            axis: Vec3::new(20.0, 21.0, 22.0),
            density: 23.0,
            color: LinearRgba::rgb(24.0, 25.0, 26.0),
            start: 27.0,
        }),
        air: Some(Aerial {
            rayleigh: [29.0, 30.0, 31.0, 32.0],
            mie: [33.0, 34.0, 35.0, 36.0],
            around: [37.0, 38.0, 39.0],
        }),
        pre_exposure: 0.5,
        wanted: Mode::DEFAULT,
        drawn: Mode::DEFAULT,
        high: false,
        lights: u32::MAX,
        shadows: Some((0, 28)),
        softens: false,
        soft: None,
        first_row: 0,
        motion: None,
        late_ids: false,
        stars: 0,
        rich: false,
        probes: false,
        capture: false,
        next: None,
    };
    write_scene(&mut bytes, Some(&light), &environment, &view, &clusters);
    let sky_spirv = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::sky").then_some(spirv))
        .unwrap();
    for spirv in [lit, sky_spirv] {
        let layout = members(spirv, "Scene");
        assert_eq!(layout.len(), 16);
        assert_eq!(layout.last().map(|last| last.offset as u64), Some(LAMPS_AT));
        let scene = |name, lane| read(&bytes, &layout, name, lane);
        assert_eq!(
            [0, 1, 2, 3].map(|i| scene("light_direction", i)),
            [1.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            [0, 1, 2].map(|i| scene("light_illuminance", i)),
            [1.0, 2.0, 3.0]
        );
        assert_eq!(scene("light_illuminance", 3).to_bits(), 1);
        assert_eq!([0, 1, 2].map(|i| scene("sky_zenith", i)), [0.5, 1.0, 1.5]);
        assert_eq!([0, 1, 2].map(|i| scene("sky_horizon", i)), [2.0, 2.5, 3.0]);
        assert_eq!([0, 1, 2].map(|i| scene("sky_ground", i)), [3.5, 4.0, 4.5]);
        for (name, expected) in [
            ("background", [17.0, 18.0, 19.0, 0.0]),
            ("fog_axis", [20.0, 21.0, 22.0, 23.0]),
            ("fog_color", [12.0, 12.5, 13.0, 27.0]),
            ("light_forward", clusters.forward),
            ("light_tiles", clusters.tiles),
            ("light_grid", clusters.grid.map(f32::from_bits)),
            ("light_lists", clusters.lists.map(f32::from_bits)),
            ("air_rayleigh", [29.0, 30.0, 31.0, 32.0]),
            ("air_mie", [33.0, 34.0, 35.0, 36.0]),
            ("air_around", [18.5, 19.0, 19.5, 1.0]),
        ] {
            assert_eq!([0, 1, 2, 3].map(|i| scene(name, i)), expected);
        }
    }
    // Air alone is a fog of nothing.
    view.fog = None;
    write_scene(&mut bytes, None, &environment, &view, &clusters);
    let layout = members(sky_spirv, "Scene");
    assert_eq!(read(&bytes, &layout, "fog_color", 3), 0.0);
    (view.sky, view.air) = (true, None);
    write_scene(&mut bytes, None, &environment, &view, &clusters);
    let layout = members(sky_spirv, "Scene");
    assert_eq!(read(&bytes, &layout, "background", 3), 1.0);
    // Less than 0: no fog.
    assert_eq!(read(&bytes, &layout, "air_around", 3), 0.0);
    assert_eq!(read(&bytes, &layout, "fog_color", 3), -1.0);

    let outline = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::outline").then_some(spirv))
        .unwrap();
    let offsets: Vec<_> = members(outline, "OutlineHead")
        .into_iter()
        .map(|m| (m.name, m.offset))
        .collect();
    let expected = [("colors", 0), ("widths", 64), ("counts", 80)];
    assert_eq!(offsets, expected.map(|(n, o)| (n.to_owned(), o)));
    let grid = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::grid").then_some(spirv))
        .unwrap();
    let offsets: Vec<_> = members(grid, "Grid")
        .into_iter()
        .map(|m| (m.name, m.offset))
        .collect();
    let expected = [
        ("color", 0),
        ("major_color", 16),
        ("params", 32),
        ("offset", 48),
    ];
    assert_eq!(offsets, expected.map(|(n, o)| (n.to_owned(), o)));
}
