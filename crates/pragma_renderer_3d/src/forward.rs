//! The 3D path: the scene tables, views from cameras, the lit opaque pass and the sky.

use std::collections::HashMap;
use std::num::NonZeroU64;

use crate::material::{MATERIAL_SIZE, Materials, TextureSet};
use crate::object::DrawObject;
use crate::scene::PaletteCommand;
use pragma_math::{Affine3, Vec3};
use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, ColorTargetState, CompareFunction, DepthStencilState, Device,
    Face, FragmentState, MultisampleState, PipelineLayoutDescriptor, PrimitiveState,
    RenderPipeline, RenderPipelineDescriptor, SamplerBindingType, ShaderStages, TextureSampleType,
    TextureViewDimension, VertexAttribute, VertexBufferLayout, VertexFormat, VertexState,
    VertexStepMode,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, Criticality, DepthLoad, ExtractContext, GpuMesh, GraphBinding, IdTable,
    InitContext, LinearRgba, MaterialId, MeshId, OBJECT_ID_FORMAT, ObjectId, PrepareContext,
    RenderError, RenderFeature, RenderGraphBuilder, RingUse, SCENE_COLOR_FORMAT,
    SCENE_DEPTH_FORMAT, SceneColor, SceneDepth, SceneObjectIds, ViewDesc, ViewIndex,
};

use crate::scene::{
    Background, Camera, CameraId, Command3d, DebugView, DirectionalLight, Environment, Light,
    LightId, MeshInstance, MeshInstanceId, Sky,
};

/// Bytes between two views' scene uniforms (the dynamic offset alignment).
const SCENE_STRIDE: u64 = 256;
/// The scene uniform's size.
const SCENE_SIZE: u64 = 96;
/// Group 2 of the wireframe: the vertices, after the bindings of a material.
const WIRE_BINDING: u32 = 3;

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
#[derive(Debug, Clone, Copy)]
struct Pipelines {
    debug: [(DebugView, Family); 3],
    wire_layout: BindGroupLayout,
    lit: Family,
    sky: RenderPipeline,
    lit_ids: Family,
    sky_ids: RenderPipeline,
    id_view: RenderPipeline,
    id_view_layout: BindGroupLayout,
    scene_layout: BindGroupLayout,
    material_layout: BindGroupLayout,
}

/// The objects drawn at once: one mesh, materials with the same textures.
#[derive(Debug, Clone, Copy)]
struct Batch {
    mesh: MeshId,
    textures: TextureSet,
    gpu: GpuMesh,
    group: BindGroup,
    /// Within the frame's list of objects.
    first: u32,
    count: u32,
    /// The bind group of the wireframe, while a view shows it.
    wire: Option<BindGroup>,
}

impl Batch {
    /// The instances to draw, with the list of the frame at `list`.
    fn instances(&self, list: u32) -> std::ops::Range<u32> {
        let first = list.saturating_add(self.first);
        first..first.saturating_add(self.count)
    }

    const fn skinned(&self) -> bool {
        self.gpu.required_joints != 0
    }
}

#[derive(Debug, Clone, Copy)]
struct ViewDraws {
    view: ViewIndex,
    scene_offset: u32,
    sky: bool,
}

/// This frame's data of the 3D path, read by its pass closures.
#[derive(Debug, Default)]
struct Frame3d {
    pipelines: Option<Pipelines>,
    scene_group: Option<BindGroup>,
    views: Vec<ViewDraws>,
    /// The draws of every view. They stay until an object, a mesh or a material changes them.
    batches: Vec<Batch>,
    /// The first instance of the list of objects.
    list: u32,
    /// Whether the ring had room for the list and for the palettes.
    listed: bool,
    posed: bool,
}

impl Frame3d {
    fn draws(&self) -> impl Iterator<Item = &Batch> {
        self.batches
            .iter()
            .filter(|batch| self.listed && (self.posed || !batch.skinned()))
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

/// The built-in 3D path as a render feature (`"3d"`, essential): the scene of mesh instances,
/// cameras and lights fed by [`Scene3dCommands`](crate::Scene3dCommands); a view per active
/// camera; a lit opaque pass into [`SceneColor`] and [`SceneDepth`] (reversed-Z) with the sky
/// behind it.
///
/// The slice's internals (editor slice R1): one directional light, the simple lit material,
/// instanced batches sorted by textures and mesh, no culling yet. The scene format — `f64`
/// positions, spatial frames, reversed-Z depth — is the final one (DECISIONS.md #29, #73). Objects
/// stay on the device: a frame costs what changed in it, and a moving camera changes none.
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
    lights: IdTable<LightId, Light>,
    environment: Environment,
    pipelines: Option<Pipelines>,
    wires: HashMap<u64, (BindGroup, bool)>,
    materials: Materials,
    slots: Vec<SceneSlot>,
    /// This frame's views.
    views: Vec<ViewEntry>,
    draws: DrawList,
}

/// A mesh instance and what of it is on the device.
#[derive(Debug)]
struct Entry {
    instance: MeshInstance,
    draw: DrawObject,
    /// The material it holds, while it is drawn.
    material: Option<MaterialId>,
    /// What it is drawn with, while it is drawn.
    key: Option<Key>,
    state: State,
    /// The joints of its palette, while it is drawn.
    joints: u32,
    /// Whether it waits in [`DrawList::dirty`].
    dirty: bool,
    /// Whether it is in [`DrawList::aside`].
    aside: bool,
}

/// The order of the draws: what costs the most to change comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    /// Which pipeline of a [`Family`].
    pipeline: (bool, bool),
    textures: TextureSet,
    mesh: MeshId,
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

/// Which objects are drawn, in which order. Changed objects are found through `dirty`, so that a
/// frame costs what changed.
#[derive(Debug, Default)]
struct DrawList {
    dirty: Vec<MeshInstanceId>,
    /// What despawned instances held.
    gone: Vec<Entry>,
    /// Drawn instances, sorted.
    order: Vec<(Key, MeshInstanceId)>,
    /// Instances to write, by material and mesh.
    changed: Vec<((MaterialId, MeshId), MeshInstanceId)>,
    added: Vec<(Key, MeshInstanceId)>,
    merged: Vec<(Key, MeshInstanceId)>,
    /// The object slots in `order`.
    slots: Vec<u32>,
    /// Drawn instances with a palette, and their joints.
    skinned: Vec<(MeshInstanceId, u32)>,
    /// The joints of all drawn instances.
    joints: u64,
    /// Visible instances that are not drawn; they are looked at again when something changed.
    aside: Vec<MeshInstanceId>,
    /// The first reason for a refusal.
    refusal: Option<RenderError>,
    /// `order` misses entries of `added` or has some too many.
    unsorted: bool,
    /// The batches do not fit `order` or the assets.
    stale: bool,
    /// Materials that are gone or have other textures.
    moved: Vec<MaterialId>,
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
}

/// A view of this frame.
#[derive(Debug, Clone, Copy)]
struct ViewEntry {
    index: ViewIndex,
    sky: bool,
    /// The display clear color.
    clear: LinearRgba,
    mode: DebugView,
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
            entries: &[BindGroupLayoutEntry {
                binding: WIRE_BINDING,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }],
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
            let module = if wire { wire_module } else { lit_module };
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
                cache.startup(
                    device,
                    if wire { "pragma::wire" } else { "pragma::lit" },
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
        ];
        let sky_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d sky"),
            bind_group_layouts: &[layouts.view, scene_layout],
        })?;
        let ids_target = Some(ColorTargetState::from(OBJECT_ID_FORMAT));
        let color_target = Some(ColorTargetState::from(SCENE_COLOR_FORMAT));
        let mut lit = Vec::with_capacity(2);

        let mut sky = Vec::with_capacity(2);
        for (entry, targets) in [
            ("fs", &[color_target][..]),
            ("fs_ids", &[color_target, ids_target][..]),
        ] {
            let mut make = |skinned, compact| {
                cache.startup(
                    device,
                    "pragma::lit",
                    &RenderPipelineDescriptor {
                        label: Some("3d lit"),
                        layout: lit_layout,
                        vertex: vertex(lit_module, false, skinned, compact),
                        primitive: PrimitiveState {
                            cull_mode: Some(Face::Back),
                            ..PrimitiveState::default()
                        },
                        depth_stencil: Some(depth_state(true, CompareFunction::Greater)),
                        multisample: MultisampleState::default(),
                        fragment: Some(FragmentState {
                            module: lit_module,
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
        for module in [lit_module, sky_module, id_view_module, wire_module] {
            cx.release_shader_module(module)?;
        }
        let (Some(&lit), Some(&lit_ids), Some(&sky), Some(&sky_ids)) =
            (lit.first(), lit.get(1), sky.first(), sky.get(1))
        else {
            return Err(RenderError::invalid("3d feature", "pipelines missing"));
        };
        Ok(Pipelines {
            debug,
            wire_layout,
            lit,
            sky,
            lit_ids,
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
    fn look_at(&mut self, cx: &mut PrepareContext<'_>, id: MeshInstanceId) {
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
            self.put_aside(cx, id);
        }
    }

    /// Takes `id` out of the draws and frees what it has on the device.
    fn put_aside(&mut self, cx: &mut PrepareContext<'_>, id: MeshInstanceId) {
        let Some(entry) = self.instances.get_mut(id) else {
            return;
        };
        lift(cx, &mut self.draws, &mut self.materials, entry);
        if entry.state != State::Hidden && !std::mem::replace(&mut entry.aside, true) {
            self.draws.aside.push(id);
        }
    }

    /// Writes `id`, which can be drawn. It goes to `added` when its place in the order is new.
    fn put_down(&mut self, cx: &mut PrepareContext<'_>, id: MeshInstanceId) {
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
                self.put_aside(cx, id);
                return;
            }
        };
        let key = Key {
            pipeline: (mesh.required_joints != 0, !mesh.compact),
            textures,
            mesh: entry.instance.mesh,
        };
        (self.draws.joints, entry.joints) = (joints, mesh.required_joints);
        if entry.key.replace(key) != Some(key) {
            self.draws.unsorted = true;
            self.draws.added.push((key, id));
        }
    }

    /// Brings the objects on the device, the order and the batches up to date.
    fn sync_objects(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
        batches: &mut Vec<Batch>,
    ) -> Result<(), RenderError> {
        for mut entry in std::mem::take(&mut self.draws.gone) {
            lift(cx, &mut self.draws, &mut self.materials, &mut entry);
        }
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
            for batch in &*batches {
                let same = cx
                    .assets()
                    .mesh(batch.mesh)
                    .is_some_and(|mesh| mesh.revision == batch.gpu.revision);
                if !same {
                    self.draws.stale = true;
                    let range = batch.instances(0);
                    let of_batch = (range.start as usize)..(range.end as usize);
                    for &(_, id) in self.draws.order.get(of_batch).unwrap_or_default() {
                        if let Some(entry) = self.instances.get_mut(id)
                            && !std::mem::replace(&mut entry.dirty, true)
                        {
                            self.draws.dirty.push(id);
                        }
                    }
                }
            }
        }
        if seen.is_some_and(|seen| seen.frames != now.frames) {
            for (id, entry) in self.instances.iter_mut() {
                if entry.instance.frame.is_some() {
                    self.draws.touch(id, entry);
                }
            }
        }
        if seen != Some(now) {
            for id in std::mem::take(&mut self.draws.aside) {
                if let Some(entry) = self.instances.get_mut(id) {
                    entry.aside = false;
                    if !matches!(entry.state, State::Drawn | State::Hidden) {
                        self.draws.touch(id, entry);
                    }
                }
            }
            self.draws.refusal = None;
        }

        let mut dirty = std::mem::take(&mut self.draws.dirty);
        for id in dirty.drain(..) {
            self.look_at(cx, id);
        }
        self.draws.dirty = dirty;
        // What is drawn together gets slots close in memory, and object indices do not depend on the
        // order of the commands.
        let mut changed = std::mem::take(&mut self.draws.changed);
        changed.sort_unstable();
        for (_, id) in changed.drain(..) {
            self.put_down(cx, id);
        }
        self.draws.changed = changed;
        // The slots given back here are no reason to look again.
        self.draws.seen = Some(Seen {
            vacancies: cx.vacancies().wrapping_add(self.materials.removals()),
            ..now
        });
        if self.draws.unsorted {
            self.draws.sort(&self.instances);
        }
        let regrouped = self.materials.sync(cx, layout)?;
        if std::mem::take(&mut self.draws.stale) || regrouped {
            self.draws
                .batch(cx, &self.instances, &self.materials, batches);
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

    /// Writes this frame's palettes, which the objects name.
    fn write_palettes(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if self.draws.skinned.is_empty() {
            return Ok(());
        }
        let size = u32::try_from(self.draws.joints.saturating_mul(64)).unwrap_or(u32::MAX);
        let (alloc, bytes) = cx.ring().alloc(size, RingUse::Table)?;
        let mut writer = ByteWriter::new(bytes);
        for (id, joints) in &self.draws.skinned {
            let palette = self.palettes.get(id).map_or(&[][..], Vec::as_slice);
            for matrix in palette.iter().take(*joints as usize) {
                writer.mat4(matrix.to_mat4());
            }
        }
        // In matrices; more than 0, which means none, because the list of objects comes first.
        let mut first = alloc.offset / 64;
        for (id, joints) in &self.draws.skinned {
            if let Some(entry) = self.instances.get(*id) {
                entry.draw.set_joints(cx, first);
            }
            first = first.saturating_add(*joints);
        }
        Ok(())
    }

    /// The bind groups for the vertices of every batch while a view is a wireframe.
    fn sync_wires(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
        batches: &mut [Batch],
    ) -> Result<(), RenderError> {
        let shown = self
            .views
            .iter()
            .any(|view| view.mode == DebugView::Wireframe);
        if !shown && self.wires.is_empty() {
            return Ok(());
        }
        for (_, used) in self.wires.values_mut() {
            *used = false;
        }
        for batch in batches {
            batch.wire = None;
            if !shown {
                continue;
            }
            let mesh = &batch.gpu;
            let (group, used) = match self.wires.entry(mesh.revision) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let group = cx.device().create_bind_group(
                        layout,
                        &BindGroupDescriptor {
                            label: Some("wire mesh"),
                            entries: &[BindGroupEntry {
                                binding: WIRE_BINDING,
                                resource: BindingResource::Buffer(BufferBinding {
                                    buffer: mesh.vertices,
                                    offset: mesh.vertex_offset,
                                    size: NonZeroU64::new(mesh.vertex_bytes),
                                }),
                            }],
                        },
                    )?;
                    e.insert((group, true))
                }
            };
            *used = true;
            batch.wire = Some(*group);
        }
        self.wires.retain(|_, (group, used)| {
            if !*used {
                let _ = cx.device().destroy_bind_group(*group);
            }
            *used
        });
        Ok(())
    }
}

/// Frees what `entry` has on the device; it is no longer drawn.
fn lift(
    cx: &mut PrepareContext<'_>,
    draws: &mut DrawList,
    materials: &mut Materials,
    entry: &mut Entry,
) {
    entry.draw.release(cx);
    draws.joints = draws.joints.saturating_sub(entry.joints.into());
    entry.joints = 0;
    if let Some(material) = entry.material.take() {
        materials.release(cx, material);
    }
    draws.unsorted |= entry.key.take().is_some();
}

impl DrawList {
    /// Merges `added` into the order and takes out what is no longer drawn as it was.
    fn sort(&mut self, instances: &IdTable<MeshInstanceId, Entry>) {
        self.unsorted = false;
        self.stale = true;
        self.added.sort_unstable();
        self.merged.clear();
        self.merged
            .reserve(self.order.len().saturating_add(self.added.len()));
        let mut added = self.added.drain(..).peekable();
        for &item in &self.order {
            while let Some(new) = added.next_if(|new| *new < item) {
                self.merged.push(new);
            }
            // An instance that left and came back with the same key is in `added` too.
            let again = added.peek() == Some(&item);
            let (key, id) = item;
            if !again
                && instances
                    .get(id)
                    .is_some_and(|entry| entry.key == Some(key))
            {
                self.merged.push(item);
            }
        }
        self.merged.extend(added);
        std::mem::swap(&mut self.order, &mut self.merged);
        self.slots.clear();
        for (_, id) in &self.order {
            let slot = instances.get(*id).and_then(|entry| entry.draw.slot());
            self.slots.push(slot.unwrap_or(0));
        }
    }

    /// Runs of equal keys become batches.
    fn batch(
        &mut self,
        cx: &PrepareContext<'_>,
        instances: &IdTable<MeshInstanceId, Entry>,
        materials: &Materials,
        batches: &mut Vec<Batch>,
    ) {
        batches.clear();
        self.skinned.clear();
        let mut first = 0u32;
        for run in self.order.chunk_by(|(a, _), (b, _)| a == b) {
            let count = u32::try_from(run.len()).unwrap_or(u32::MAX);
            if let Some(&(Key { textures, mesh, .. }, _)) = run.first()
                && let Some(&gpu) = cx.assets().mesh(mesh)
                && let Some(group) = materials.group(textures)
            {
                batches.push(Batch {
                    mesh,
                    textures,
                    gpu,
                    group,
                    first,
                    count,
                    wire: None,
                });
                if gpu.required_joints > 0 {
                    for &(_, id) in run {
                        debug_assert!(instances.contains(id));
                        self.skinned.push((id, gpu.required_joints));
                    }
                }
            }
            first = first.saturating_add(count);
        }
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

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let mut stale = 0u32;
        let commands: Vec<Command3d> = cx.commands::<Command3d>().collect();
        for command in commands {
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
                                key: None,
                                state: State::Hidden,
                                joints: 0,
                                dirty: true,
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
                        cx.ids().release(id);
                    } else {
                        stale = stale.saturating_add(1);
                    }
                }
                Command3d::Camera(id, camera) => {
                    self.cameras.insert(id, camera)?;
                }
                Command3d::DespawnCamera(id) => {
                    if self.cameras.remove(id).is_some() {
                        cx.ids().release(id);
                    } else {
                        stale = stale.saturating_add(1);
                    }
                }
                Command3d::Light(id, light) => {
                    self.lights.insert(id, light)?;
                }
                Command3d::DespawnLight(id) => {
                    if self.lights.remove(id).is_some() {
                        cx.ids().release(id);
                    } else {
                        stale = stale.saturating_add(1);
                    }
                }
                Command3d::Environment(environment) => self.environment = environment,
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
                            if let Some(entry) = self.instances.get_mut(id)
                                && entry.state != State::Hidden
                                && (entry.state != State::Drawn
                                    || self.palettes.get(&id).map(Vec::len)
                                        != Some(self.pending_palette.len()))
                            {
                                self.draws.touch(id, entry);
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
        let mut pipelines = self
            .pipelines
            .ok_or(RenderError::invalid("3d feature", "not initialized"))?;
        for family in [&mut pipelines.lit, &mut pipelines.lit_ids]
            .into_iter()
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
        let mut frame = cx.table().remove::<Frame3d>().unwrap_or_default();
        frame.views.clear();
        let mut cameras: Vec<(CameraId, Camera)> = Vec::new();
        for (id, camera) in self.cameras.iter() {
            if camera.active {
                cameras.push((id, *camera));
            }
        }
        let mut lost = 0u32;
        for (_, camera) in &cameras {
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
                self.views.push(ViewEntry {
                    index,
                    sky,
                    clear,
                    mode: camera.debug_view,
                });
            }
        }
        cx.skipped(
            "camera",
            lost,
            RenderError::invalid("spatial frame", "removed, in a circle or nested too deep"),
        );

        // The scene uniform of every view.
        let frame_slot = cx.frame().slot;
        let slot = self.scene_slot(
            cx.device(),
            frame_slot,
            self.views.len(),
            pipelines.scene_layout,
        )?;
        // `find_map` stays correct when point and spot lights join the enum (M3).
        #[allow(clippy::unnecessary_find_map)]
        let light = self.lights.iter().find_map(|(_, light)| match light {
            Light::Directional(directional) => Some(*directional),
        });
        let directional_lights = self.lights.len();
        if directional_lights > 1 {
            cx.warn(format!(
                "{directional_lights} lights: the slice draws only the first directional light"
            ));
        }
        let sky = self.environment.sky;
        let mut bytes = Vec::new();
        for (i, view) in self.views.iter().enumerate() {
            let start = (i as u64).saturating_mul(SCENE_STRIDE) as usize;
            bytes.resize(start.saturating_add(SCENE_SIZE as usize), 0);
            let Some(chunk) = bytes.get_mut(start..) else {
                continue;
            };
            write_scene(chunk, light.as_ref(), &sky, view.sky);
        }
        if !bytes.is_empty() {
            cx.device().write_buffer(slot.buffer, 0, &bytes)?;
            let counters = cx.counters();
            counters.upload_bytes = counters.upload_bytes.saturating_add(bytes.len() as u64);
            cx.capture(&bytes);
        }

        self.sync_objects(cx, pipelines.material_layout, &mut frame.batches)?;
        let drawn = u32::try_from(self.draws.slots.len()).unwrap_or(u32::MAX);
        (frame.list, frame.listed) = match cx.ring().list_objects(&self.draws.slots) {
            Ok(list) => (list.start, true),
            Err(error @ RenderError::LimitExceeded { .. }) => {
                cx.skipped("mesh instance", drawn, error);
                (0, false)
            }
            Err(error) => return Err(error),
        };
        frame.posed = match self.write_palettes(cx) {
            Ok(()) => true,
            Err(error @ RenderError::LimitExceeded { .. }) => {
                let skinned = u32::try_from(self.draws.skinned.len()).unwrap_or(u32::MAX);
                cx.skipped("skinned mesh instance", skinned, error);
                false
            }
            Err(error) => return Err(error),
        };
        self.sync_wires(cx, pipelines.wire_layout, &mut frame.batches)?;
        let (mut draws, mut drawn, mut triangles) = (0u32, 0u32, 0u64);
        for batch in frame.draws() {
            draws = draws.saturating_add(1);
            drawn = drawn.saturating_add(batch.count);
            triangles = triangles.saturating_add(
                u64::from(batch.gpu.index_count / 3).saturating_mul(batch.count.into()),
            );
            let mut key = [0u8; 24];
            let mut w = ByteWriter::new(&mut key);
            w.put(&batch.textures.bits().to_le_bytes());
            w.put(&batch.mesh.raw().to_bits().to_le_bytes());
            w.u32(batch.instances(frame.list).start);
            w.u32(batch.count);
            cx.capture(&key);
        }
        for (i, entry) in self.views.iter().enumerate() {
            frame.views.push(ViewDraws {
                view: entry.index,
                scene_offset: u32::try_from((i as u64).saturating_mul(SCENE_STRIDE)).unwrap_or(0),
                sky: entry.sky,
            });
        }
        let views = u32::try_from(self.views.len()).unwrap_or(u32::MAX);
        let counters = cx.counters();
        counters.draws = counters.draws.saturating_add(draws.saturating_mul(views));
        counters.instances = counters
            .instances
            .saturating_add(drawn.saturating_mul(views));
        counters.triangles = counters
            .triangles
            .saturating_add(triangles.saturating_mul(views.into()));
        frame.pipelines = Some(pipelines);
        frame.scene_group = Some(slot.group);
        cx.table().insert(frame);
        Ok(())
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
        let mut pass = graph.raster_pass("opaque");
        let color = pass.write_color(color, ColorLoad::Clear(entry.clear));
        let ids = ids.map(|ids| pass.write_color(ids, ColorLoad::Clear(LinearRgba::TRANSPARENT)));
        let depth = pass.write_depth(depth, DepthLoad::Clear(0.0));
        let with_ids = ids.is_some();
        pass.record(move |ctx, rp| {
            let frame = ctx.data::<Frame3d>()?;
            let missing = RenderError::missing_frame_data::<Frame3d>;
            let draws = frame.view(index).ok_or_else(missing)?;
            let pipelines = frame.pipelines.ok_or_else(missing)?;
            let scene_group = frame.scene_group.ok_or_else(missing)?;
            let (view_group, view_offset) = ctx.view_bind_group();
            let (lit, sky) = if with_ids {
                (pipelines.lit_ids, pipelines.sky_ids)
            } else {
                (pipelines.lit, pipelines.sky)
            };
            let mut active = lit.compact;
            rp.set_pipeline(active);
            rp.set_bind_group(0, view_group, &[view_offset]);
            rp.set_bind_group(1, scene_group, &[draws.scene_offset]);
            rp.set_bind_group(3, ctx.instance_bind_group(), &[0]);
            for batch in frame.draws() {
                let pipeline = lit.pick(batch.gpu.compact, batch.skinned());
                if active != pipeline {
                    active = pipeline;
                    rp.set_pipeline(active);
                }
                rp.set_bind_group(2, batch.group, &[]);
                rp.set_vertex_buffer(
                    0,
                    batch.gpu.vertices,
                    batch.gpu.vertex_offset,
                    Some(batch.gpu.vertex_bytes),
                );
                rp.set_index_buffer(
                    batch.gpu.indices,
                    batch.gpu.index_format,
                    batch.gpu.index_offset,
                    Some(batch.gpu.index_bytes),
                );
                rp.draw_indexed(0..batch.gpu.index_count, 0, batch.instances(frame.list));
            }
            let count = u32::try_from(frame.batches.len()).unwrap_or(u32::MAX);
            ctx.count_state(
                count.saturating_add(if draws.sky { 5 } else { 3 }),
                count.saturating_mul(2),
            );
            if draws.sky {
                rp.set_pipeline(sky);
                rp.set_bind_group(0, view_group, &[view_offset]);
                rp.set_bind_group(1, scene_group, &[draws.scene_offset]);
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
                rp.set_pipeline(family.compact);
                rp.set_bind_group(0, group, &[offset]);
                rp.set_bind_group(
                    1,
                    frame.scene_group.ok_or_else(missing)?,
                    &[draws.scene_offset],
                );
                rp.set_bind_group(3, ctx.instance_bind_group(), &[0]);
                let mut active = family.compact;
                for batch in frame.draws() {
                    let pipeline = family.pick(batch.gpu.compact, batch.skinned());
                    if active != pipeline {
                        active = pipeline;
                        rp.set_pipeline(active);
                    }
                    rp.set_bind_group(
                        2,
                        if wire {
                            batch.wire.unwrap_or(batch.group)
                        } else {
                            batch.group
                        },
                        &[],
                    );
                    if wire {
                        // Corner by corner: the indices are the only attribute.
                        rp.set_vertex_buffer(
                            0,
                            batch.gpu.indices,
                            batch.gpu.index_offset,
                            Some(batch.gpu.index_bytes),
                        );
                        rp.draw(0..batch.gpu.index_count, batch.instances(frame.list));
                    } else {
                        rp.set_vertex_buffer(
                            0,
                            batch.gpu.vertices,
                            batch.gpu.vertex_offset,
                            Some(batch.gpu.vertex_bytes),
                        );
                        rp.set_index_buffer(
                            batch.gpu.indices,
                            batch.gpu.index_format,
                            batch.gpu.index_offset,
                            Some(batch.gpu.index_bytes),
                        );
                        rp.draw_indexed(0..batch.gpu.index_count, 0, batch.instances(frame.list));
                    }
                }
                let count = u32::try_from(frame.batches.len()).unwrap_or(u32::MAX);
                let sets = count.saturating_mul(2);
                ctx.count_state(count.saturating_add(3), if wire { count } else { sets });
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

/// Writes `Scene` of `pragma::scene3d`.
fn write_scene(out: &mut [u8], light: Option<&DirectionalLight>, sky: &Sky, background: bool) {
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
    write_scene(&mut bytes, Some(&light), &sky, true);
    let sky_spirv = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::sky").then_some(spirv))
        .unwrap();
    for spirv in [lit, sky_spirv] {
        let layout = members(spirv, "Scene");
        assert_eq!(layout.len(), 6);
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
