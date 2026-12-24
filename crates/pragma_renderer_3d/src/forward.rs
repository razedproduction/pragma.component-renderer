//! The 3D path: the scene tables, views from cameras, the lit opaque pass and the sky.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::Arc;

use crate::batch::{Batch, BatchTable, Key};
use crate::material::{MATERIAL_SIZE, Materials};
use crate::object::{DrawObject, frame_box, posed_bounds, sphere};
use crate::scene::PaletteCommand;
use pragma_math::{Affine3, Vec3};
use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, ColorTargetState, CompareFunction, DepthStencilState, Device,
    Face, FragmentState, MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPass,
    RenderPipeline, RenderPipelineDescriptor, SamplerBindingType, ShaderStages, TextureSampleType,
    TextureViewDimension, VertexAttribute, VertexBufferLayout, VertexFormat, VertexState,
    VertexStepMode,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, Criticality, DepthLoad, DrawState, ExtractContext, GpuMesh,
    GraphBinding, GraphTexture, IdTable, InitContext, LinearRgba, MaterialId, MeshId,
    OBJECT_ID_FORMAT, ObjectId, PrepareContext, RenderError, RenderFeature, RenderGraphBuilder,
    RenderSettings, RingUse, SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, SceneColor, SceneDepth,
    SceneObjectIds, ShaderDef, ViewDesc, ViewIndex,
};

use crate::lights::{Clusters, LightSettings, Lights};
use crate::lod::LodSettings;
use crate::scene::{
    Background, Camera, CameraId, Command3d, DebugView, DirectionalLight, Environment, LightId,
    MeshInstance, MeshInstanceId, Sky,
};
use crate::visibility::{CullSettings, Item, Query, Run, Shared, VisibleObjects};

/// Bytes between two views' scene uniforms (the dynamic offset alignment).
const SCENE_STRIDE: u64 = 256;
/// The scene uniform's size.
const SCENE_SIZE: u64 = 160;
/// Group 2 of the wireframe: the vertices, after the bindings of a material.
const WIRE_BINDING: u32 = 3;
/// And the place of the mesh in them.
const WIRE_PLACE: u32 = 4;
/// The variant of a shader for objects between two levels of detail (DECISIONS.md #95).
const FADE: &[(&str, ShaderDef)] = &[("FADE", ShaderDef::Bool(true))];

#[derive(Debug, Clone, Copy)]
struct Family {
    compact: RenderPipeline,
    wide: RenderPipeline,
    skin: RenderPipeline,
    skin_wide: RenderPipeline,
}
impl Family {
    const fn pick(self, compact: bool, skin: bool) -> RenderPipeline {
        match (compact, skin) {
            (true, false) => self.compact,
            (true, true) => self.skin,
            (false, false) => self.wide,
            (false, true) => self.skin_wide,
        }
    }
}
/// What draws objects in the prepass and in the opaque pass.
#[derive(Debug, Clone, Copy)]
struct Passes {
    /// The depth prepass.
    depth: Family,
    lit: Family,
    lit_ids: Family,
    /// The same in views that point or spot lights reach.
    lights: Family,
    lights_ids: Family,
}
#[derive(Debug, Clone, Copy)]
struct Pipelines {
    whole: Passes,
    /// For objects between two levels of detail, which leave out the pixels of the other one.
    fading: Passes,
    debug: [(DebugView, Family); 5],
    wire_layout: BindGroupLayout,
    sky: RenderPipeline,
    sky_ids: RenderPipeline,
    id_view: RenderPipeline,
    id_view_layout: BindGroupLayout,
    scene_layout: BindGroupLayout,
    material_layout: BindGroupLayout,
}

/// What one view draws.
#[derive(Debug, Clone, Copy)]
struct ViewDraws {
    view: ViewIndex,
    scene_offset: u32,
    sky: bool,
    /// Whether point or spot lights reach it.
    lights: bool,
    /// The first instance of its list of objects.
    list: u32,
    /// Its runs in [`Frame3d::runs`].
    runs: (usize, usize),
}

/// What is drawn at once.
struct Draw<'a> {
    batch: &'a Batch,
    level: u8,
    fading: bool,
    instances: std::ops::Range<u32>,
}

/// This frame's data of the 3D path, read by its pass closures.
#[derive(Debug, Default)]
struct Frame3d {
    pipelines: Option<Pipelines>,
    scene_group: Option<BindGroup>,
    views: Vec<ViewDraws>,
    /// By the index of the batch. They stay until a mesh or a material changes them.
    batches: Vec<Option<Batch>>,
    /// The runs of all views.
    runs: Vec<Run>,
    /// Whether the ring had room for the palettes.
    posed: bool,
}

impl Draw<'_> {
    const fn pipeline(&self, family: Family) -> RenderPipeline {
        family.pick(self.batch.gpu.compact, self.batch.skinned())
    }

    fn draw(self, rp: &mut RenderPass<'_>, state: &mut DrawState<'_>) {
        self.batch.draw(rp, state, self.level, self.instances);
    }
}

impl Frame3d {
    /// The batches of a view and the instances of each.
    fn draws(&self, view: &ViewDraws) -> impl Iterator<Item = Draw<'_>> + use<'_> {
        let list = view.list;
        self.runs
            .get(view.runs.0..view.runs.1)
            .unwrap_or_default()
            .iter()
            .filter_map(move |run| {
                let batch = self.batches.get(run.batch as usize)?.as_ref()?;
                let first = list.saturating_add(run.first);
                (self.posed || !batch.skinned()).then(|| Draw {
                    batch,
                    level: run.level,
                    fading: run.fading,
                    instances: first..first.saturating_add(run.count),
                })
            })
    }

    fn view(&self, index: ViewIndex) -> Option<&ViewDraws> {
        self.views.iter().find(|view| view.view == index)
    }
}

/// The scene buffer of one frame slot: a uniform per view at dynamic offsets.
#[derive(Debug, Clone, Copy)]
struct SceneSlot {
    buffer: Buffer,
    group: BindGroup,
    views: u64,
}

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
    /// In the views that point or spot lights reach, whose pixels cost the most. The first of them
    /// that comes into view turns it on.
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
    Camera(CameraId),
    Light(LightId),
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
    cameras: IdTable<CameraId, Camera>,
    lights: Lights,
    environment: Environment,
    pipelines: Option<Pipelines>,
    wires: HashMap<u64, Wire>,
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
    changed_meshes: Vec<MeshId>,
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
    /// The revision of the mesh that visibility knows.
    mesh: u64,
    /// Whether it waits in [`DrawList::dirty`].
    dirty: bool,
    /// Whether it waits in [`DrawList::posed`].
    posed: bool,
    /// Whether it is in [`DrawList::aside`].
    aside: bool,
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
    camera: CameraId,
    /// Where visibility keeps what it sees.
    state: usize,
    sky: bool,
    /// The display clear color.
    clear: LinearRgba,
    mode: DebugView,
    /// Whether its depth is drawn first.
    prepass: bool,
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

    fn create_pipelines(cx: &mut InitContext<'_>) -> Result<Pipelines, RenderError> {
        cx.shaders().add_package(&crate::SHADERS)?;
        let lit_module = cx.shader_module("pragma::lit")?;
        let depth_module = cx.shader_module("pragma::depth")?;
        let lit_fade = cx.shader_module_with("pragma::lit", FADE)?;
        let depth_fade = cx.shader_module_with("pragma::depth", FADE)?;
        let sky_module = cx.shader_module("pragma::sky")?;
        let id_view_module = cx.shader_module("pragma::object_id_view")?;
        let wire_module = cx.shader_module("pragma::wire")?;
        let layouts = *cx.layouts();
        let (device, cache) = cx.pipeline_parts();
        let scene_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("3d scene (group 1)"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: NonZeroU64::new(SCENE_SIZE),
                },
            }],
        })?;
        let material_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("3d material (group 2)"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(MATERIAL_SIZE),
                    },
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                },
            ],
        })?;
        let lit_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d lit"),
            bind_group_layouts: &[layouts.view, scene_layout, material_layout, layouts.draw],
        })?;
        use pragma_renderer_core::pragma_rhi::{
            BlendComponent, BlendFactor, BlendOperation, BlendState,
        };
        let wire_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("wire mesh"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: WIRE_BINDING,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                },
                BindGroupLayoutEntry {
                    binding: WIRE_PLACE,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(16),
                    },
                },
            ],
        })?;
        let wire_pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("wire"),
            bind_group_layouts: &[layouts.view, scene_layout, wire_layout, layouts.draw],
        })?;
        let buffers = [VertexBufferLayout {
            array_stride: GpuMesh::VERTEX_STRIDE,
            step_mode: VertexStepMode::Vertex,
            attributes: &GpuMesh::VERTEX_ATTRIBUTES,
        }];
        let skin_buffers = [VertexBufferLayout {
            array_stride: GpuMesh::SKIN_STRIDE,
            step_mode: VertexStepMode::Vertex,
            attributes: &GpuMesh::SKIN_ATTRIBUTES,
        }];
        let wide = [VertexBufferLayout {
            array_stride: GpuMesh::WIDE_STRIDE,
            step_mode: VertexStepMode::Vertex,
            attributes: &GpuMesh::WIDE_ATTRIBUTES,
        }];
        let wide_skin = [VertexBufferLayout {
            array_stride: GpuMesh::WIDE_SKIN_STRIDE,
            step_mode: VertexStepMode::Vertex,
            attributes: &GpuMesh::WIDE_SKIN_ATTRIBUTES,
        }];
        let indices = [VertexBufferLayout {
            array_stride: 4,
            step_mode: VertexStepMode::Vertex,
            attributes: &[VertexAttribute {
                format: VertexFormat::Uint32,
                offset: 0,
                shader_location: 0,
            }],
        }];
        let vertex = |module, wire: bool, skinned: bool, compact: bool| {
            let (entry, layout): (&str, &[VertexBufferLayout<'_>]) = match (wire, skinned, compact)
            {
                (true, _, _) => ("vs", &indices),
                (_, false, true) => ("vs", &buffers),
                (_, false, false) => ("vs_wide", &wide),
                (_, true, true) => ("vs_skin", &skin_buffers),
                (_, true, false) => ("vs_skin_wide", &wide_skin),
            };
            VertexState {
                module,
                entry_point: Some(entry),
                buffers: layout,
            }
        };
        let mut diagnostic = |mode, entry| {
            let wire = mode == DebugView::Wireframe;
            let additive = mode == DebugView::Overdraw;
            let (root, module, defs) = match mode {
                DebugView::Wireframe => ("pragma::wire", wire_module, &[][..]),
                // The variant for fades knows the levels.
                DebugView::LodLevels => ("pragma::lit", lit_fade, FADE),
                _ => ("pragma::lit", lit_module, &[][..]),
            };
            let mut target = ColorTargetState::from(SCENE_COLOR_FORMAT);
            if additive {
                target.blend = Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                    alpha: BlendComponent::REPLACE,
                });
            }
            let mut make = |skinned, compact| {
                cache.startup_with(
                    device,
                    root,
                    defs,
                    &RenderPipelineDescriptor {
                        label: Some(entry),
                        layout: if wire {
                            wire_pipeline_layout
                        } else {
                            lit_layout
                        },
                        vertex: vertex(module, wire, skinned, compact),
                        primitive: PrimitiveState {
                            cull_mode: Some(Face::Back),
                            ..PrimitiveState::default()
                        },
                        depth_stencil: Some(depth_state(
                            false,
                            if additive {
                                CompareFunction::Always
                            } else {
                                CompareFunction::Equal
                            },
                        )),
                        multisample: MultisampleState::default(),
                        fragment: Some(FragmentState {
                            module,
                            entry_point: Some(entry),
                            targets: &[Some(target)],
                        }),
                    },
                )
            };
            let compact = make(false, true)?;
            let family = if wire {
                Family {
                    compact,
                    wide: compact,
                    skin: compact,
                    skin_wide: compact,
                }
            } else {
                Family {
                    compact,
                    wide: make(false, false)?,
                    skin: make(true, true)?,
                    skin_wide: make(true, false)?,
                }
            };
            Ok::<_, RenderError>((mode, family))
        };
        let debug = [
            diagnostic(DebugView::Normals, "normals")?,
            diagnostic(DebugView::Overdraw, "overdraw")?,
            diagnostic(DebugView::Wireframe, "wire")?,
            diagnostic(DebugView::LightsPerCluster, "lights_per_cluster")?,
            diagnostic(DebugView::LodLevels, "lod_levels")?,
        ];
        let sky_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d sky"),
            bind_group_layouts: &[layouts.view, scene_layout],
        })?;
        let ids_target = Some(ColorTargetState::from(OBJECT_ID_FORMAT));
        let color_target = Some(ColorTargetState::from(SCENE_COLOR_FORMAT));
        let mut lit = Vec::with_capacity(8);
        let mut sky = Vec::with_capacity(2);
        let (color_only, with_ids) = ([color_target], [color_target, ids_target]);
        let whole = (lit_module, &[][..]);
        let fades = (lit_fade, FADE);
        for ((module, defs), entry, targets, behind) in [
            (whole, "fs", &color_only[..], true),
            (whole, "fs_ids", &with_ids[..], true),
            (whole, "fs_lights", &color_only[..], false),
            (whole, "fs_lights_ids", &with_ids[..], false),
            (fades, "fs", &color_only[..], false),
            (fades, "fs_ids", &with_ids[..], false),
            (fades, "fs_lights", &color_only[..], false),
            (fades, "fs_lights_ids", &with_ids[..], false),
        ] {
            let mut make = |skinned, compact| {
                cache.startup_with(
                    device,
                    "pragma::lit",
                    defs,
                    &RenderPipelineDescriptor {
                        label: Some("3d lit"),
                        layout: lit_layout,
                        vertex: vertex(module, false, skinned, compact),
                        primitive: PrimitiveState {
                            cull_mode: Some(Face::Back),
                            ..PrimitiveState::default()
                        },
                        // After a prepass the nearest surface finds its own depth. Without one, the last of
                        // several surfaces in one place stays: the same one.
                        depth_stencil: Some(depth_state(true, CompareFunction::GreaterEqual)),
                        multisample: MultisampleState::default(),
                        fragment: Some(FragmentState {
                            module,
                            entry_point: Some(entry),
                            targets,
                        }),
                    },
                )
            };
            lit.push(Family {
                compact: make(false, true)?,
                wide: make(false, false)?,
                skin: make(true, true)?,
                skin_wide: make(true, false)?,
            });
            if !behind {
                continue;
            }
            sky.push(cache.startup(
                device,
                "pragma::sky",
                &RenderPipelineDescriptor {
                    label: Some("3d sky"),
                    layout: sky_layout,
                    vertex: VertexState {
                        module: sky_module,
                        entry_point: Some("vs"),
                        buffers: &[],
                    },
                    primitive: PrimitiveState::default(),
                    depth_stencil: Some(depth_state(false, CompareFunction::GreaterEqual)),
                    multisample: MultisampleState::default(),
                    fragment: Some(FragmentState {
                        module: sky_module,
                        entry_point: Some(entry),
                        targets,
                    }),
                },
            )?);
        }
        // Only what the place of a vertex needs, of the same buffers.
        let place = |[p, _, _]: [VertexAttribute; 3]| [p];
        let posed = |[p, _, _, joints, weights]: [VertexAttribute; 5]| [p, joints, weights];
        let (compact, wide) = (
            place(GpuMesh::VERTEX_ATTRIBUTES),
            place(GpuMesh::WIDE_ATTRIBUTES),
        );
        let (skin, skin_wide) = (
            posed(GpuMesh::SKIN_ATTRIBUTES),
            posed(GpuMesh::WIDE_SKIN_ATTRIBUTES),
        );
        let mut make = |fades, entry, array_stride, attributes: &[VertexAttribute]| {
            let (module, defs) = if fades {
                (depth_fade, FADE)
            } else {
                (depth_module, &[][..])
            };
            cache.startup_with(
                device,
                "pragma::depth",
                defs,
                &RenderPipelineDescriptor {
                    label: Some("3d depth"),
                    layout: lit_layout,
                    vertex: VertexState {
                        module,
                        entry_point: Some(entry),
                        buffers: &[VertexBufferLayout {
                            array_stride,
                            step_mode: VertexStepMode::Vertex,
                            attributes,
                        }],
                    },
                    primitive: PrimitiveState {
                        cull_mode: Some(Face::Back),
                        ..PrimitiveState::default()
                    },
                    depth_stencil: Some(depth_state(true, CompareFunction::Greater)),
                    multisample: MultisampleState::default(),
                    fragment: fades.then_some(FragmentState {
                        module,
                        entry_point: Some("fs"),
                        targets: &[],
                    }),
                },
            )
        };
        let mut depth = |fades| {
            Ok::<_, RenderError>(Family {
                compact: make(fades, "vs", GpuMesh::VERTEX_STRIDE, &compact)?,
                wide: make(fades, "vs_wide", GpuMesh::WIDE_STRIDE, &wide)?,
                skin: make(fades, "vs_skin", GpuMesh::SKIN_STRIDE, &skin)?,
                skin_wide: make(fades, "vs_skin_wide", GpuMesh::WIDE_SKIN_STRIDE, &skin_wide)?,
            })
        };
        let (depth, depth_fading) = (depth(false)?, depth(true)?);
        let id_view_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("3d object id view (group 1)"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Uint,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            }],
        })?;
        let id_view_pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d object id view"),
            bind_group_layouts: &[layouts.view, id_view_layout],
        })?;
        let id_view = cache.startup(
            device,
            "pragma::object_id_view",
            &RenderPipelineDescriptor {
                label: Some("3d object id view"),
                layout: id_view_pipeline_layout,
                vertex: VertexState {
                    module: id_view_module,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module: id_view_module,
                    entry_point: Some("fs"),
                    targets: &[color_target],
                }),
            },
        )?;
        for module in [
            lit_module,
            lit_fade,
            depth_module,
            depth_fade,
            sky_module,
            id_view_module,
            wire_module,
        ] {
            cx.release_shader_module(module)?;
        }
        let passes = |depth, lit: &[Family]| match *lit {
            [lit, lit_ids, lights, lights_ids] => Some(Passes {
                depth,
                lit,
                lit_ids,
                lights,
                lights_ids,
            }),
            _ => None,
        };
        let (Some(whole), Some(fading), &[sky, sky_ids]) = (
            passes(depth, lit.get(..4).unwrap_or_default()),
            passes(depth_fading, lit.get(4..).unwrap_or_default()),
            &sky[..],
        ) else {
            return Err(RenderError::invalid("3d feature", "pipelines missing"));
        };
        Ok(Pipelines {
            whole,
            fading,
            debug,
            wire_layout,
            sky,
            sky_ids,
            id_view,
            id_view_layout,
            scene_layout,
            material_layout,
        })
    }

    /// The scene buffer of `slot`, grown to hold `views` uniforms.
    fn scene_slot(
        &mut self,
        device: &mut Device,
        slot: usize,
        views: usize,
        layout: BindGroupLayout,
    ) -> Result<SceneSlot, RenderError> {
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
        let _ = device.destroy_buffer(current.buffer);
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
        let textures = match written.map(|_| self.materials.set(material)) {
            Ok(Some(textures)) => textures,
            Ok(None) => return,
            Err(error) => {
                entry.state = State::Refused;
                self.draws.refusal.get_or_insert(error);
                self.put_aside(cx, visible, id);
                return;
            }
        };
        let key = Key {
            pipeline: (mesh.required_joints != 0, !mesh.compact),
            textures,
            mesh: entry.instance.mesh,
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
        let (Some((_, batch)), Some(listed), Some(mesh)) = (
            entry.batch,
            entry.draw.listed(),
            cx.assets().mesh(instance.mesh),
        ) else {
            return;
        };
        let Some((_, origin)) = cx.cell_place(listed.cell) else {
            return;
        };
        let bounds = if mesh.required_joints == 0 {
            mesh.bounds
        } else {
            let palette = self.palettes.get(&id).map_or(&[][..], Vec::as_slice);
            posed_bounds(cx.assets().joint_bounds(instance.mesh), palette)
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
            sphere: (!mesh.lods().is_empty()).then(|| sphere(&instance.transform, bounds)),
        };
        if std::mem::replace(&mut entry.mesh, mesh.revision) != mesh.revision {
            visible.renew(listed.slot);
        }
        if let Err(error) = visible.put(cx, id, listed.cell, &item) {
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
        layout: BindGroupLayout,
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
        let changes = cx.assets().changes();
        let now = Seen {
            meshes: changes.meshes,
            materials: changes.materials,
            frames: cx.frames_revision(),
            vacancies: cx.vacancies().wrapping_add(self.materials.removals()),
        };
        let seen = self.draws.seen;
        let mut moved = std::mem::take(&mut self.draws.moved);
        self.materials.refresh(cx, &mut moved);
        if !moved.is_empty() {
            for (id, entry) in self.instances.iter_mut() {
                if entry.material.is_some_and(|m| moved.contains(&m)) {
                    self.draws.touch(id, entry);
                }
            }
            moved.clear();
        }
        self.draws.moved = moved;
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
                other.clear();
            }
            self.changed_meshes = other;
        }
        // Only what is in the frames that came or went (DECISIONS.md #82). What waits for a frame
        // is in `aside`, below.
        if seen.is_none_or(|seen| seen.frames != now.frames) {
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
        }

        let mut dirty = std::mem::take(&mut self.draws.dirty);
        for id in dirty.drain(..) {
            self.look_at(cx, visible, id);
        }
        self.draws.dirty = dirty;
        // What is drawn together gets slots close in memory, and object indices do not depend on the
        // order of the commands.
        let mut changed = std::mem::take(&mut self.draws.changed);
        changed.sort_unstable();
        for (_, id) in changed.drain(..) {
            self.put_down(cx, visible, id);
        }
        self.draws.changed = changed;
        // The slots given back here are no reason to look again.
        self.draws.seen = Some(Seen {
            vacancies: cx.vacancies().wrapping_add(self.materials.removals()),
            ..now
        });
        let mut posed = std::mem::take(&mut self.draws.posed);
        for id in posed.drain(..) {
            if self.instances.get(id).is_some_and(|entry| entry.posed) {
                self.show(cx, visible, id);
            }
        }
        self.draws.posed = posed;
        let regrouped = self.materials.sync(cx, layout)?;
        if std::mem::take(&mut self.draws.stale) || regrouped {
            self.batches.fill(cx, &self.materials, batches);
            let meshes = batches.iter().map(|b| b.as_ref().map(|b| &b.gpu));
            visible.lods.fill(meshes);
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
        let (skinned, instances) = (&self.draws.skinned, &self.instances);
        let shown = || {
            skinned.iter().filter_map(|&(id, joints)| {
                let entry = instances.get(id)?;
                visible
                    .drawn(entry.draw.slot()?)
                    .then_some((id, entry, joints))
            })
        };
        let joints = shown().fold(0u64, |sum, (_, _, joints)| {
            sum.saturating_add(joints.into())
        });
        if joints == 0 {
            return Ok(());
        }
        let size = u32::try_from(joints.saturating_mul(64)).unwrap_or(u32::MAX);
        let (alloc, bytes) = cx.ring().alloc(size, RingUse::Table)?;
        let mut writer = ByteWriter::new(bytes);
        for (id, _, joints) in shown() {
            let palette = self.palettes.get(&id).map_or(&[][..], Vec::as_slice);
            for matrix in palette.iter().take(joints as usize) {
                writer.mat4(matrix.to_mat4());
            }
        }
        // In matrices; more than 0, which means none, because the list of objects comes first.
        let mut first = alloc.offset / 64;
        for (_, entry, joints) in shown() {
            entry.draw.set_joints(cx, first);
            first = first.saturating_add(joints);
        }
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
            let wire = match self.wires.entry(mesh.revision) {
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
    ) -> Result<BindGroup, RenderError> {
        let slot = cx.frame().slot;
        let slot = self.scene_slot(cx.device(), slot, self.views.len(), layout)?;
        let (sun, suns) = self.lights.directional();
        if suns > 1 {
            cx.warn(format!(
                "{suns} directional lights: only the first one shines"
            ));
        }
        let prepass = cx.settings().get().copied().unwrap_or_default();
        let mut bytes = std::mem::take(&mut self.scene_bytes);
        bytes.clear();
        for (i, (view, draws)) in self.views.iter_mut().zip(draws).enumerate() {
            let clusters = match self.lights.write(cx, view.index, i) {
                Ok(clusters) => clusters,
                Err(error @ RenderError::LimitExceeded { .. }) => {
                    cx.skipped("lights of a view", 1, error);
                    None
                }
                Err(error) => return Err(error),
            };
            draws.lights = clusters.is_some();
            view.prepass = match prepass {
                DepthPrepass::Auto => draws.lights,
                DepthPrepass::Off => false,
                DepthPrepass::On => true,
            };
            let start = (i as u64).saturating_mul(SCENE_STRIDE) as usize;
            bytes.resize(start.saturating_add(SCENE_SIZE as usize), 0);
            if let Some(chunk) = bytes.get_mut(start..) {
                let clusters = clusters.unwrap_or_default();
                write_scene(
                    chunk,
                    sun.as_ref(),
                    &self.environment.sky,
                    view.sky,
                    &clusters,
                );
            }
        }
        if !bytes.is_empty() {
            cx.device().write_buffer(slot.buffer, 0, &bytes)?;
            let counters = cx.counters();
            counters.upload_bytes = counters.upload_bytes.saturating_add(bytes.len() as u64);
            cx.capture(&bytes);
        }
        self.scene_bytes = bytes;
        Ok(slot.group)
    }

    fn prepare_views(
        &mut self,
        cx: &mut PrepareContext<'_>,
        visible: &mut Shared,
    ) -> Result<(), RenderError> {
        let mut pipelines = self
            .pipelines
            .ok_or(RenderError::invalid("3d feature", "not initialized"))?;
        let passes = [&mut pipelines.whole, &mut pipelines.fading];
        for family in passes
            .into_iter()
            .flat_map(|passes| {
                [
                    &mut passes.depth,
                    &mut passes.lit,
                    &mut passes.lit_ids,
                    &mut passes.lights,
                    &mut passes.lights_ids,
                ]
            })
            .chain(pipelines.debug.iter_mut().map(|(_, f)| f))
        {
            for handle in [
                &mut family.compact,
                &mut family.wide,
                &mut family.skin,
                &mut family.skin_wide,
            ] {
                *handle = cx.current_pipeline(*handle);
            }
        }
        for handle in [
            &mut pipelines.sky,
            &mut pipelines.sky_ids,
            &mut pipelines.id_view,
        ] {
            *handle = cx.current_pipeline(*handle);
        }
        // A view per active camera, in id order.
        self.views.clear();
        self.queries.clear();
        for camera in self.gone_cameras.drain(..) {
            visible.forget(camera);
        }
        let mut frame = cx.table().take::<Frame3d>();
        frame.views.clear();
        frame.runs.clear();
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
        let mut lost = 0u32;
        for (id, camera) in self.cameras.iter().filter(|(_, camera)| camera.active) {
            let Some((w, h)) = cx.target_size(camera.target) else {
                continue;
            };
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
            let exposure = camera.exposure.factor();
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
            .with_order(camera.order)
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
                    (false, color.scaled(1.0 / exposure.max(f32::MIN_POSITIVE)))
                }
            };
            let desc = desc.with_clear(clear);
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
                        },
                    ));
                }
                self.views.push(ViewEntry {
                    index,
                    camera: id,
                    state: 0,
                    sky,
                    clear,
                    mode: camera.debug_view,
                    prepass: false,
                });
            }
        }
        cx.skipped(
            "camera",
            lost,
            RenderError::invalid("spatial frame", "removed, in a circle or nested too deep"),
        );

        self.sync_objects(cx, visible, pipelines.material_layout, &mut frame.batches)?;
        {
            let _scope = cx.profile("culling");
            visible.begin_views();
            visible.freeze(settings.freeze, &self.queries);
            for (view, (_, query)) in self.views.iter_mut().zip(&self.queries) {
                view.state = visible.ask(view.camera, view.index, query)?;
            }
            visible.update(cx, self.batches.order())?;
        }
        let lighting = LightSettings::of(cx.settings());
        {
            let _scope = cx.profile("lights");
            self.lights.sync(cx, &lighting);
            let seen = self.queries.iter().map(|(_, q)| (q.view, q.layers));
            self.lights.look(cx, &lighting, seen)?;
        }
        for (i, entry) in self.views.iter().enumerate() {
            let mut draws = ViewDraws {
                view: entry.index,
                scene_offset: u32::try_from((i as u64).saturating_mul(SCENE_STRIDE)).unwrap_or(0),
                sky: entry.sky,
                lights: false,
                list: 0,
                runs: (0, 0),
            };
            if let Some(state) = visible.view(entry.state) {
                cx.counters().culling.add(state.counts());
                cx.counters().lods.add(state.lods());
                for word in state.fades() {
                    cx.capture(&word.to_le_bytes());
                }
                let first_row = cx.add_cells(entry.index, &state.cells)?;
                match cx.ring().write_list(&state.list, first_row) {
                    Ok(list) => {
                        draws.list = list.start;
                        draws.runs.0 = frame.runs.len();
                        frame.runs.extend_from_slice(&state.runs);
                        draws.runs.1 = frame.runs.len();
                    }
                    Err(error @ RenderError::LimitExceeded { .. }) => {
                        cx.skipped("mesh instance", state.counts().drawn, error);
                    }
                    Err(error) => return Err(error),
                }
            }
            frame.views.push(draws);
        }
        let scene_group = self.write_scenes(cx, pipelines.scene_layout, &mut frame.views)?;
        frame.posed = match self.write_palettes(cx, visible) {
            Ok(()) => true,
            Err(error @ RenderError::LimitExceeded { .. }) => {
                let skinned = u32::try_from(self.draws.skinned.len()).unwrap_or(u32::MAX);
                cx.skipped("skinned mesh instance", skinned, error);
                false
            }
            Err(error) => return Err(error),
        };
        self.sync_wires(cx, pipelines.wire_layout, &mut frame.batches)?;
        let (mut draws, mut drawn, mut triangles, mut halves) = (0u32, 0u32, 0u64, 0u64);
        for view in &frame.views {
            for draw in frame.draws(view) {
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
                if !batch.gpu.lods().is_empty() {
                    cx.capture(&[draw.level, u8::from(draw.fading)]);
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
        frame.pipelines = Some(pipelines);
        frame.scene_group = Some(scene_group);
        cx.table().put(frame);
        Ok(())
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

/// The draw distance in an instance or a camera; infinite without one.
const fn distance_limit(limit: Option<f32>) -> f32 {
    match limit {
        Some(limit) if limit < 0.0 => 0.0,
        Some(limit) if !limit.is_nan() => limit,
        _ => f32::INFINITY,
    }
}

fn depth_state(write: bool, compare: CompareFunction) -> DepthStencilState {
    DepthStencilState {
        format: SCENE_DEPTH_FORMAT,
        depth_write_enabled: write,
        depth_compare: compare,
        stencil: Default::default(),
        bias: Default::default(),
    }
}

fn make_scene_slot(
    device: &mut Device,
    layout: BindGroupLayout,
    views: u64,
) -> Result<SceneSlot, RenderError> {
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("3d scene"),
        size: views.max(1).saturating_mul(SCENE_STRIDE),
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

impl RenderFeature for Scene3d {
    fn name(&self) -> &'static str {
        "3d"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.pipelines = Some(Self::create_pipelines(cx)?);
        self.wires.clear();
        self.materials.invalidate();
        self.slots.clear();
        self.draws.seen = None;
        self.draws.stale = true;
        Ok(())
    }

    fn validate_settings(&self, settings: &RenderSettings) -> Result<(), RenderError> {
        LightSettings::of(settings).validate()?;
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

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let mut stale = 0u32;
        self.despawned.clear();
        for command in cx.commands::<Command3d>() {
            match command {
                Command3d::Mesh(id, instance) => {
                    if let Some(entry) = self.instances.get_mut(id) {
                        entry.instance = instance;
                        self.draws.touch(id, entry);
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
                        entry.instance.transform = transform;
                        self.draws.touch(id, entry);
                    }
                    None => stale = stale.saturating_add(1),
                },
                Command3d::DespawnMesh(id) => {
                    self.palettes.remove(&id);
                    if let Some(entry) = self.instances.remove(id) {
                        self.draws.gone.push(entry);
                        self.despawned.push(Despawned::Mesh(id));
                    } else {
                        stale = stale.saturating_add(1);
                    }
                }
                Command3d::Camera(id, camera) => {
                    self.cameras.insert(id, camera)?;
                }
                Command3d::DespawnCamera(id) => {
                    if self.cameras.remove(id).is_some() {
                        self.gone_cameras.push(id);
                        self.despawned.push(Despawned::Camera(id));
                    } else {
                        stale = stale.saturating_add(1);
                    }
                }
                Command3d::Light(id, light) => {
                    self.lights.set(id, light)?;
                }
                Command3d::DespawnLight(id) => {
                    if self.lights.remove(id) {
                        self.despawned.push(Despawned::Light(id));
                    } else {
                        stale = stale.saturating_add(1);
                    }
                }
                Command3d::Environment(environment) => self.environment = environment,
            }
        }
        for id in self.despawned.drain(..) {
            match id {
                Despawned::Mesh(id) => cx.ids().release(id),
                Despawned::Camera(id) => cx.ids().release(id),
                Despawned::Light(id) => cx.ids().release(id),
            }
        }
        let mut pending = None;
        for command in cx.commands::<PaletteCommand>() {
            match command {
                PaletteCommand::Begin(id, count) => {
                    pending = None;
                    if self.instances.get(id).is_some() {
                        self.pending_palette.clear();
                        self.pending_palette
                            .try_reserve(count)
                            .map_err(|_| RenderError::out_of_memory(count))?;
                        pending = Some((id, count));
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
        cx.stale_ids("3d object", stale);
        Ok(())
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

    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let Some(&entry) = self.views.iter().find(|entry| entry.index == view.index()) else {
            return Ok(());
        };
        let index = entry.index;
        let color = graph.slot::<SceneColor>()?;
        let depth = graph.slot::<SceneDepth>()?;
        // The object-id target, when the view has one: a second color target of the pass.
        let ids = graph.slot::<SceneObjectIds>().ok();
        let (depth, load) = if entry.prepass {
            (depth_prepass(graph, depth, index), DepthLoad::Load)
        } else {
            (depth, DepthLoad::Clear(0.0))
        };
        let mut pass = graph.raster_pass("opaque");
        let color = pass.write_color(color, ColorLoad::Clear(entry.clear));
        let ids = ids.map(|ids| pass.write_color(ids, ColorLoad::Clear(LinearRgba::TRANSPARENT)));
        let depth = pass.write_depth(depth, load);
        let with_ids = ids.is_some();
        pass.record(move |ctx, rp| {
            let frame = ctx.data::<Frame3d>()?;
            let missing = RenderError::missing_frame_data::<Frame3d>;
            let draws = frame.view(index).ok_or_else(missing)?;
            let pipelines = frame.pipelines.ok_or_else(missing)?;
            let scene_group = frame.scene_group.ok_or_else(missing)?;
            let (view_group, view_offset) = ctx.view_bind_group();
            let sky = if with_ids {
                pipelines.sky_ids
            } else {
                pipelines.sky
            };
            let [whole, fading] =
                [pipelines.whole, pipelines.fading].map(|passes| match (with_ids, draws.lights) {
                    (true, true) => passes.lights_ids,
                    (true, false) => passes.lit_ids,
                    (false, true) => passes.lights,
                    (false, false) => passes.lit,
                });
            let mut state = DrawState::new(ctx);
            state.bind_group(rp, 0, view_group, &[view_offset]);
            state.bind_group(rp, 1, scene_group, &[draws.scene_offset]);
            state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
            for draw in frame.draws(draws) {
                let family = if draw.fading { fading } else { whole };
                state.pipeline(rp, draw.pipeline(family));
                state.bind_group(rp, 2, draw.batch.group, &[]);
                draw.draw(rp, &mut state);
            }
            if draws.sky {
                state.pipeline(rp, sky);
                rp.draw(0..3, 0..1);
            }
            Ok(())
        });
        let mut depth = depth;
        let mut color = color;
        if !matches!(entry.mode, DebugView::None | DebugView::ObjectIds)
            && let Some(pipelines) = self.pipelines
            && let Some(debug_index) = pipelines
                .debug
                .iter()
                .position(|(mode, _)| *mode == entry.mode)
        {
            let mut pass = graph.raster_pass("debug mesh");
            color = pass.write_color(color, ColorLoad::Clear(LinearRgba::BLACK));
            depth = pass.write_depth(depth, DepthLoad::Load);
            pass.record(move |ctx, rp| {
                let frame = ctx.data::<Frame3d>()?;
                let missing = RenderError::missing_frame_data::<Frame3d>;
                let draws = frame.view(index).ok_or_else(missing)?;
                let (group, offset) = ctx.view_bind_group();
                let (mode, family) = frame
                    .pipelines
                    .ok_or_else(missing)?
                    .debug
                    .get(debug_index)
                    .copied()
                    .ok_or_else(missing)?;
                let wire = mode == DebugView::Wireframe;
                let scene_group = frame.scene_group.ok_or_else(missing)?;
                let mut state = DrawState::new(ctx);
                state.bind_group(rp, 0, group, &[offset]);
                state.bind_group(rp, 1, scene_group, &[draws.scene_offset]);
                state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
                // Each level finds its own depth, so an object that fades needs nothing else here.
                for draw in frame.draws(draws) {
                    let batch = draw.batch;
                    state.pipeline(rp, draw.pipeline(family));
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
        }

        if let Some(ids) = ids {
            graph.set_slot::<SceneObjectIds>(ids);
            if entry.mode == DebugView::ObjectIds
                && let Some(pipelines) = self.pipelines
            {
                // The object-id debug view replaces the lit image (DECISIONS.md #36).
                let mut pass = graph.raster_pass("object id view");
                let group =
                    pass.bind_group(pipelines.id_view_layout, &[(0, GraphBinding::Texture(ids))]);
                color = pass.write_color(color, ColorLoad::Load);
                pass.record(move |ctx, rp| {
                    let (view_group, view_offset) = ctx.view_bind_group();
                    rp.set_pipeline(
                        ctx.data::<Frame3d>()?
                            .pipelines
                            .ok_or_else(RenderError::missing_frame_data::<Frame3d>)?
                            .id_view,
                    );
                    rp.set_bind_group(0, view_group, &[view_offset]);
                    rp.set_bind_group(1, ctx.bind_group(group)?, &[]);
                    rp.draw(0..3, 0..1);
                    Ok(())
                });
            }
        }
        graph.set_slot::<SceneColor>(color);
        graph.set_slot::<SceneDepth>(depth);
        Ok(())
    }
}

/// Draws the depth of what the opaque pass draws, from the same list and batches.
///
/// What the picture needs before it is lit goes here later: normals for ambient occlusion (#40) and
/// motion (#49) are color targets of this pass, with fragment entries that write them. Occlusion
/// culling on the GPU builds its pyramid from this depth, and draws what it then finds in a second
/// pass of this kind.
fn depth_prepass(
    graph: &mut RenderGraphBuilder,
    depth: GraphTexture,
    index: ViewIndex,
) -> GraphTexture {
    let mut pass = graph.raster_pass("depth prepass");
    let depth = pass.write_depth(depth, DepthLoad::Clear(0.0));
    pass.record(move |ctx, rp| {
        let frame = ctx.data::<Frame3d>()?;
        let missing = RenderError::missing_frame_data::<Frame3d>;
        let draws = frame.view(index).ok_or_else(missing)?;
        let pipelines = frame.pipelines.ok_or_else(missing)?;
        let scene_group = frame.scene_group.ok_or_else(missing)?;
        let (view_group, view_offset) = ctx.view_bind_group();
        let mut state = DrawState::new(ctx);
        state.bind_group(rp, 0, view_group, &[view_offset]);
        state.bind_group(rp, 1, scene_group, &[draws.scene_offset]);
        state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
        for (i, draw) in frame.draws(draws).enumerate() {
            if i == 0 {
                // The layout has materials, which nothing here reads: any will do.
                state.bind_group(rp, 2, draw.batch.group, &[]);
            }
            let passes = if draw.fading {
                pipelines.fading
            } else {
                pipelines.whole
            };
            state.pipeline(rp, draw.pipeline(passes.depth));
            draw.draw(rp, &mut state);
        }
        Ok(())
    });
    depth
}

/// Writes `Scene` of `pragma::scene3d`.
fn write_scene(
    out: &mut [u8],
    light: Option<&DirectionalLight>,
    sky: &Sky,
    background: bool,
    clusters: &Clusters,
) {
    let mut w = ByteWriter::new(out);
    match light {
        Some(light) => {
            let d = light.direction.normalize_or(Vec3::NEG_Y);
            w.f32s(&[d.x, d.y, d.z, 1.0]);
            let c = light.color.scaled(light.illuminance);
            w.f32s(&[c.r, c.g, c.b, 0.0]);
        }
        None => w.f32s(&[0.0; 8]),
    }
    for color in [sky.zenith, sky.horizon, sky.ground] {
        w.f32s(&color.to_array());
    }
    w.f32s(&[0.0, 0.0, 0.0, if background { 1.0 } else { 0.0 }]);
    w.f32s(&clusters.forward);
    w.f32s(&clusters.tiles);
    for word in clusters.grid.into_iter().chain(clusters.lists) {
        w.u32(word);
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
    let bytes = material_bytes(&desc);
    let layout = members(lit, "MaterialData");
    let material = |name, lane| read(&bytes, &layout, name, lane);
    assert_eq!(
        [0, 1, 2, 3].map(|i| material("base_color", i)),
        desc.base_color.to_array()
    );
    assert_eq!([0, 1, 2].map(|i| material("emissive", i)), [5.0, 6.0, 7.0]);
    assert_eq!([0, 1, 2].map(|i| material("params", i)), [0.25, 0.75, 1.0]);

    let light = DirectionalLight {
        direction: Vec3::X,
        color: LinearRgba::rgb(1.0, 2.0, 3.0),
        illuminance: 2.0,
    };
    let sky = Sky {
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
    write_scene(&mut bytes, Some(&light), &sky, true, &clusters);
    let sky_spirv = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::sky").then_some(spirv))
        .unwrap();
    for spirv in [lit, sky_spirv] {
        let layout = members(spirv, "Scene");
        assert_eq!(layout.len(), 10);
        let scene = |name, lane| read(&bytes, &layout, name, lane);
        assert_eq!(
            [0, 1, 2, 3].map(|i| scene("light_direction", i)),
            [1.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            [0, 1, 2].map(|i| scene("light_illuminance", i)),
            [2.0, 4.0, 6.0]
        );
        assert_eq!([0, 1, 2].map(|i| scene("sky_zenith", i)), [1.0, 2.0, 3.0]);
        assert_eq!([0, 1, 2].map(|i| scene("sky_horizon", i)), [4.0, 5.0, 6.0]);
        assert_eq!([0, 1, 2].map(|i| scene("sky_ground", i)), [7.0, 8.0, 9.0]);
        assert_eq!(scene("background", 3), 1.0);
        for (name, expected) in [
            ("light_forward", clusters.forward),
            ("light_tiles", clusters.tiles),
            ("light_grid", clusters.grid.map(f32::from_bits)),
            ("light_lists", clusters.lists.map(f32::from_bits)),
        ] {
            assert_eq!([0, 1, 2, 3].map(|i| scene(name, i)), expected);
        }
    }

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
