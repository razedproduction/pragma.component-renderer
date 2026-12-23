//! The 3D path: the scene tables, views from cameras, the lit opaque pass and the sky.

use std::collections::HashMap;
use std::num::NonZeroU64;

use crate::scene::PaletteCommand;
use pragma_math::{Affine3, Vec3};
use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, ColorTargetState, CompareFunction, DepthStencilState, Device,
    Face, FragmentState, IndexFormat, MultisampleState, PipelineLayoutDescriptor, PrimitiveState,
    RenderPipeline, RenderPipelineDescriptor, SamplerBindingType, ShaderStages, TextureSampleType,
    TextureViewDimension, VertexBufferLayout, VertexState, VertexStepMode,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, Criticality, DepthLoad, ExtractContext, GpuMesh, GraphBinding, IdTable,
    InitContext, LinearRgba, MaterialDesc, MaterialId, OBJECT_ID_FORMAT, ObjectId, PrepareContext,
    RenderError, RenderFeature, RenderGraphBuilder, RingUse, SCENE_COLOR_FORMAT,
    SCENE_DEPTH_FORMAT, SceneColor, SceneDepth, SceneObjectIds, ViewDesc, ViewIndex,
};

use crate::scene::{
    Background, Camera, CameraId, Command3d, DebugView, DirectionalLight, Environment, Light,
    LightId, MeshInstance, MeshInstanceId, Sky,
};

/// Bytes of one instance in the ring: the camera-relative model matrix and the normal matrix.
const INSTANCE_SIZE: u32 = 128;
/// Bytes between two views' scene uniforms (the dynamic offset alignment).
const SCENE_STRIDE: u64 = 256;
/// The scene uniform's size.
const SCENE_SIZE: u64 = 96;
/// The material uniform's size.
const MATERIAL_SIZE: u64 = 48;
/// Group 2 of the wireframe: the vertices and indices, after the bindings of a material.
const WIRE_BINDINGS: [u32; 2] = [3, 4];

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

/// A material's GPU side: its uniform and bind group (group 2).
#[derive(Debug, Clone, Copy)]
struct MaterialGpu {
    buffer: Buffer,
    group: BindGroup,
    revision: u64,
    texture_revision: u64,
    used: bool,
}

/// One instanced draw.
#[derive(Debug, Clone, Copy)]
struct Batch {
    compact: bool,
    skinned: bool,
    vertex_offset: u64,
    vertex_bytes: u64,
    index_offset: u64,
    index_bytes: u64,
    vertices: Buffer,
    indices: Buffer,
    index_format: IndexFormat,
    index_count: u32,
    wire: Option<BindGroup>,
    material: BindGroup,
    first: u32,
    count: u32,
}

impl Batch {
    fn instances(&self) -> std::ops::Range<u32> {
        self.first..self.first.saturating_add(self.count)
    }
}

#[derive(Debug, Default)]
struct ViewDraws {
    view: Option<ViewIndex>,
    scene_offset: u32,
    sky: bool,
    batches: Vec<Batch>,
}

/// This frame's data of the 3D path, read by its pass closures.
#[derive(Debug, Default)]
struct Frame3d {
    pipelines: Option<Pipelines>,
    scene_group: Option<BindGroup>,
    views: Vec<ViewDraws>,
    /// How many entries of `views` are this frame's.
    used: usize,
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
/// instanced batches sorted by material and mesh, no culling yet. The scene format — `f64`
/// positions uploaded camera-relative, reversed-Z depth — is the final one (DECISIONS.md #29).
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
    instances: IdTable<MeshInstanceId, MeshInstance>,
    cameras: IdTable<CameraId, Camera>,
    lights: IdTable<LightId, Light>,
    environment: Environment,
    pipelines: Option<Pipelines>,
    wires: HashMap<u64, (BindGroup, bool)>,
    materials: HashMap<MaterialId, MaterialGpu>,
    slots: Vec<SceneSlot>,
    /// This frame's views.
    views: Vec<ViewEntry>,
    order: Vec<(u64, u64, MeshInstanceId)>,
    /// The object index of each entry of `order` this frame.
    objects: Vec<u32>,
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
                        ty: BufferBindingType::Uniform,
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
            entries: &WIRE_BINDINGS.map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }),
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
        let vertex = |module, wire: bool, skinned: bool, compact: bool| {
            let (entry, layout): (&str, &[VertexBufferLayout<'_>]) = match (wire, skinned, compact)
            {
                (true, _, _) => ("vs", &[]),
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

    /// Brings the GPU side of every material the instances use up to date.
    fn sync_materials(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
    ) -> Result<(), RenderError> {
        for gpu in self.materials.values_mut() {
            gpu.used = false;
        }
        let sampler = cx.assets().linear_repeat_sampler();
        for (_, instance) in self.instances.iter() {
            let Some(entry) = cx.assets().material(instance.material) else {
                continue;
            };
            let desc = entry.desc;
            let revision = entry.revision;
            let texture = *cx.assets().texture_or_fallback(desc.base_color_texture);
            let existing = self.materials.get(&instance.material).copied();
            let needs_group = existing.is_none_or(|gpu| gpu.texture_revision != texture.revision);
            let needs_data = existing.is_none_or(|gpu| gpu.revision != revision);
            let device = cx.device();
            let buffer = match existing {
                Some(gpu) => gpu.buffer,
                None => device.create_buffer(&BufferDescriptor {
                    label: Some("3d material"),
                    size: MATERIAL_SIZE,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                })?,
            };
            if needs_data {
                device.upload_buffer(buffer, 0, &material_uniform(&desc))?;
            }
            let group = match existing {
                Some(gpu) if !needs_group => gpu.group,
                _ => {
                    if let Some(gpu) = existing {
                        device.destroy_bind_group(gpu.group)?;
                    }
                    device.create_bind_group(
                        layout,
                        &BindGroupDescriptor {
                            label: Some("3d material"),
                            entries: &[
                                BindGroupEntry {
                                    binding: 0,
                                    resource: BindingResource::Buffer(BufferBinding {
                                        buffer,
                                        offset: 0,
                                        size: None,
                                    }),
                                },
                                BindGroupEntry {
                                    binding: 1,
                                    resource: BindingResource::TextureView(texture.view),
                                },
                                BindGroupEntry {
                                    binding: 2,
                                    resource: BindingResource::Sampler(sampler),
                                },
                            ],
                        },
                    )?
                }
            };
            self.materials.insert(
                instance.material,
                MaterialGpu {
                    buffer,
                    group,
                    revision,
                    texture_revision: texture.revision,
                    used: true,
                },
            );
        }
        // Materials no instance uses any more (or that were removed) free their GPU side.
        let device = cx.device();
        self.materials.retain(|_, gpu| {
            if gpu.used {
                return true;
            }
            let _ = device.destroy_bind_group(gpu.group);
            let _ = device.destroy_buffer(gpu.buffer);
            false
        });
        Ok(())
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
        self.materials.clear();
        self.slots.clear();
        Ok(())
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let mut stale = 0u32;
        let commands: Vec<Command3d> = cx.commands::<Command3d>().collect();
        for command in commands {
            match command {
                Command3d::Mesh(id, instance) => {
                    self.instances.insert(id, instance)?;
                }
                Command3d::MeshTransform(id, transform) => match self.instances.get_mut(id) {
                    Some(instance) => instance.transform = transform,
                    None => stale = stale.saturating_add(1),
                },
                Command3d::DespawnMesh(id) => {
                    self.palettes.remove(&id);
                    if self.instances.remove(id).is_some() {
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
        self.sync_materials(cx, pipelines.material_layout)?;
        for (_, used) in self.wires.values_mut() {
            *used = false;
        }
        // A view per active camera, in id order.
        self.views.clear();
        let mut frame = cx.table().remove::<Frame3d>().unwrap_or_default();
        frame.used = 0;
        let mut cameras: Vec<(CameraId, Camera)> = Vec::new();
        for (id, camera) in self.cameras.iter() {
            if camera.active {
                cameras.push((id, *camera));
            }
        }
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
            let mut desc = ViewDesc::new(
                camera.target,
                camera.position,
                camera.rotation.normalize_or(pragma_math::Quat::IDENTITY),
                camera.projection.matrix(aspect),
            )
            .with_exposure(exposure)
            .with_order(camera.order)
            .with_object_ids(camera.object_ids || camera.debug_view == DebugView::ObjectIds);
            if let Some(viewport) = camera.viewport {
                desc = desc.with_viewport(viewport);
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

        // Draws: visible instances whose mesh is ready and material exists, sorted by material
        // and mesh, batched, their camera-relative transforms in the ring.
        self.order.clear();
        let mut missing = 0usize;
        for (id, instance) in self.instances.iter() {
            if !instance.visible || !self.materials.contains_key(&instance.material) {
                continue;
            }
            let Some(mesh) = cx.assets().mesh(instance.mesh) else {
                continue;
            };
            if mesh.required_joints > 0
                && self
                    .palettes
                    .get(&id)
                    .is_none_or(|p| p.len() < mesh.required_joints as usize)
            {
                missing = missing.saturating_add(1);
                continue;
            }
            self.order.push((
                instance.material.raw().to_bits(),
                instance.mesh.raw().to_bits(),
                id,
            ));
        }
        if missing != 0 {
            cx.warn(format!(
                "{missing} mesh instances skipped for missing or short joint palettes"
            ));
        }
        self.order.sort_unstable();
        // Stable object ids to this frame's object indices (DECISIONS.md #57), in draw order.
        self.objects.clear();
        for &(_, _, id) in &self.order {
            let object = self.instances.get(id).map_or(0, |instance| instance.object);
            let index = if object == 0 {
                0
            } else {
                cx.object_index(object)
            };
            self.objects.push(index);
        }
        let (mut draws, mut drawn, mut triangles) = (0u32, 0u32, 0u64);
        for (
            i,
            &ViewEntry {
                index: view_index,
                mode,
                sky,
                ..
            },
        ) in self.views.iter().enumerate()
        {
            let Some(origin) = cx.views().get(view_index.0 as usize).map(ViewDesc::origin) else {
                continue;
            };
            if frame.views.len() <= frame.used {
                frame.views.push(ViewDraws::default());
            }
            let mut batches = frame
                .views
                .get_mut(frame.used)
                .map(|v| std::mem::take(&mut v.batches))
                .unwrap_or_default();
            batches.clear();
            let mut start = 0;
            while start < self.order.len() {
                let Some(&(material_bits, mesh_bits, first_id)) = self.order.get(start) else {
                    break;
                };
                let joints = self
                    .instances
                    .get(first_id)
                    .and_then(|i| cx.assets().mesh(i.mesh))
                    .map_or(0, |mesh| mesh.required_joints);
                let stride = INSTANCE_SIZE.saturating_add(joints.saturating_mul(64));
                let mut end = start;
                while end < self.order.len()
                    && self
                        .order
                        .get(end)
                        .is_some_and(|&(m, mesh, _)| m == material_bits && mesh == mesh_bits)
                {
                    end = end.saturating_add(1);
                }
                let run = self.order.get(start..end).unwrap_or_default();
                let run_objects = self.objects.get(start..end).unwrap_or_default();
                let count = u32::try_from(run.len()).unwrap_or(0);
                let first = run
                    .first()
                    .and_then(|&(_, _, id)| self.instances.get(id).copied());
                if let Some(first) = first
                    && let (Some(mesh), Some(material)) = (
                        cx.assets().mesh(first.mesh).copied(),
                        self.materials.get(&first.material).copied(),
                    )
                {
                    let (alloc, data) = cx
                        .ring()
                        .alloc(count.saturating_mul(stride), RingUse::Table)?;
                    let mut base = if joints == 0 {
                        0
                    } else {
                        // In matrices from the start of the ring, after the headers.
                        (alloc.offset / 64).saturating_add(count.saturating_mul(2))
                    };
                    let (headers, matrices) = data
                        .split_at_mut_checked(count.saturating_mul(INSTANCE_SIZE) as usize)
                        .ok_or(RenderError::invalid("skin", "short draw allocation"))?;
                    let mut writer = ByteWriter::new(matrices);
                    for ((chunk, &(_, _, id)), &object) in headers
                        .chunks_mut(INSTANCE_SIZE as usize)
                        .zip(run)
                        .zip(run_objects)
                    {
                        let Some(instance) = self.instances.get(id) else {
                            continue;
                        };
                        write_instance(
                            chunk,
                            instance,
                            origin,
                            object,
                            base,
                            mesh.bounds,
                            mesh.compact,
                        );
                        if joints != 0 {
                            let palette = self
                                .palettes
                                .get(&id)
                                .ok_or(RenderError::invalid("skin", "missing palette"))?;
                            for matrix in palette.iter().take(joints as usize) {
                                writer.mat4(matrix.to_mat4());
                            }
                            base = base.saturating_add(joints);
                        }
                    }
                    let wire = if mode == DebugView::Wireframe {
                        let group = match self.wires.entry(mesh.revision) {
                            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                            std::collections::hash_map::Entry::Vacant(e) => e.insert((
                                cx.device().create_bind_group(
                                    pipelines.wire_layout,
                                    &BindGroupDescriptor {
                                        label: Some("wire mesh"),
                                        entries: &[
                                            (
                                                WIRE_BINDINGS[0],
                                                mesh.vertices,
                                                mesh.vertex_offset,
                                                mesh.vertex_bytes,
                                            ),
                                            (
                                                WIRE_BINDINGS[1],
                                                mesh.indices,
                                                mesh.index_offset,
                                                mesh.index_bytes,
                                            ),
                                        ]
                                        .map(
                                            |(binding, buffer, offset, bytes)| BindGroupEntry {
                                                binding,
                                                resource: BindingResource::Buffer(BufferBinding {
                                                    buffer,
                                                    offset,
                                                    size: NonZeroU64::new(bytes),
                                                }),
                                            },
                                        ),
                                    },
                                )?,
                                true,
                            )),
                        };
                        group.1 = true;
                        Some(group.0)
                    } else {
                        None
                    };
                    batches.push(Batch {
                        compact: mesh.compact,
                        skinned: joints != 0,
                        wire,
                        vertex_offset: mesh.vertex_offset,
                        vertex_bytes: mesh.vertex_bytes,
                        index_offset: mesh.index_offset,
                        index_bytes: mesh.index_bytes,
                        vertices: mesh.vertices,
                        indices: mesh.indices,
                        index_format: mesh.index_format,
                        index_count: mesh.index_count,
                        material: material.group,
                        first: alloc.offset / INSTANCE_SIZE,
                        count,
                    });
                    draws = draws.saturating_add(1);
                    drawn = drawn.saturating_add(count);
                    triangles = triangles.saturating_add(
                        u64::from(mesh.index_count / 3).saturating_mul(u64::from(count)),
                    );
                    let mut key = [0u8; 24];
                    let mut w = ByteWriter::new(&mut key);
                    w.put(&material_bits.to_le_bytes());
                    w.put(&mesh_bits.to_le_bytes());
                    w.u32(alloc.offset);
                    w.u32(count);
                    cx.capture(&key);
                }
                start = end.max(start.saturating_add(1));
            }
            if let Some(entry) = frame.views.get_mut(frame.used) {
                *entry = ViewDraws {
                    view: Some(view_index),
                    scene_offset: u32::try_from((i as u64).saturating_mul(SCENE_STRIDE))
                        .unwrap_or(0),
                    sky,
                    batches,
                };
            }
            frame.used = frame.used.saturating_add(1);
        }
        let counters = cx.counters();
        counters.draws = counters.draws.saturating_add(draws);
        counters.instances = counters.instances.saturating_add(drawn);
        counters.triangles = counters.triangles.saturating_add(triangles);
        self.wires.retain(|_, (group, used)| {
            if !*used {
                let _ = cx.device().destroy_bind_group(*group);
            }
            *used
        });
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
            let draws = frame
                .views
                .iter()
                .take(frame.used)
                .find(|v| v.view == Some(index))
                .ok_or_else(missing)?;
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
            for batch in &draws.batches {
                let pipeline = lit.pick(batch.compact, batch.skinned);
                if active != pipeline {
                    active = pipeline;
                    rp.set_pipeline(active);
                }
                rp.set_bind_group(2, batch.material, &[]);
                rp.set_vertex_buffer(
                    0,
                    batch.vertices,
                    batch.vertex_offset,
                    Some(batch.vertex_bytes),
                );
                rp.set_index_buffer(
                    batch.indices,
                    batch.index_format,
                    batch.index_offset,
                    Some(batch.index_bytes),
                );
                rp.draw_indexed(0..batch.index_count, 0, batch.instances());
            }
            let count = u32::try_from(draws.batches.len()).unwrap_or(u32::MAX);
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
                let draws = frame
                    .views
                    .iter()
                    .take(frame.used)
                    .find(|v| v.view == Some(index))
                    .ok_or_else(missing)?;
                let (group, offset) = ctx.view_bind_group();
                let (_, family) = frame
                    .pipelines
                    .ok_or_else(missing)?
                    .debug
                    .get(debug_index)
                    .copied()
                    .ok_or_else(missing)?;
                rp.set_pipeline(family.compact);
                rp.set_bind_group(0, group, &[offset]);
                rp.set_bind_group(
                    1,
                    frame.scene_group.ok_or_else(missing)?,
                    &[draws.scene_offset],
                );
                rp.set_bind_group(3, ctx.instance_bind_group(), &[0]);
                let mut active = family.compact;
                for batch in &draws.batches {
                    let pipeline = family.pick(batch.compact, batch.skinned);
                    if active != pipeline {
                        active = pipeline;
                        rp.set_pipeline(active);
                    }
                    rp.set_bind_group(2, batch.wire.unwrap_or(batch.material), &[]);
                    if batch.wire.is_some() {
                        rp.draw(0..batch.index_count, batch.instances());
                    } else {
                        rp.set_vertex_buffer(
                            0,
                            batch.vertices,
                            batch.vertex_offset,
                            Some(batch.vertex_bytes),
                        );
                        rp.set_index_buffer(
                            batch.indices,
                            batch.index_format,
                            batch.index_offset,
                            Some(batch.index_bytes),
                        );
                        rp.draw_indexed(0..batch.index_count, 0, batch.instances());
                    }
                }
                let count = u32::try_from(draws.batches.len()).unwrap_or(u32::MAX);
                let sets = count.saturating_mul(2);
                let wire = draws.batches.iter().any(|batch| batch.wire.is_some());
                ctx.count_state(count.saturating_add(3), if wire { 0 } else { sets });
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

/// The bytes of `MaterialData` in `pragma::draw3d`.
fn material_uniform(desc: &MaterialDesc) -> [u8; MATERIAL_SIZE as usize] {
    let mut bytes = [0u8; MATERIAL_SIZE as usize];
    let mut w = ByteWriter::new(&mut bytes);
    w.f32s(&desc.base_color.to_array());
    w.f32s(&desc.emissive.to_array());
    w.f32s(&[
        desc.metallic,
        desc.roughness,
        if desc.unlit { 1.0 } else { 0.0 },
        0.0,
    ]);
    bytes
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

/// Bytes of an [`object_record`].
pub const OBJECT_RECORD_SIZE: usize = INSTANCE_SIZE as usize;

/// What the functions of `pragma::draw3d` read for one instance, for features that draw meshes
/// with their own shaders: put the records of a draw's instances next to each other into
/// [`RingUse::Draw`] memory and bind it as group 3.
///
/// The bytes are opaque: their layout and size change with the module, never the way to use both.
/// `origin` is the view's [`origin`](ViewDesc::origin) and `object` comes from
/// [`PrepareContext::object_index`], 0 for none. `docs/shaders.md` has a complete feature.
///
/// # Errors
///
/// [`RenderError::Invalid`] for a skinned mesh: its joints have no public form yet.
///
/// ```
/// use pragma_renderer_3d::{MeshInstance, object_record};
/// use pragma_renderer_core::{GpuMesh, PrepareContext, RenderError, RingAlloc, RingUse, ViewDesc};
///
/// fn upload(
///     cx: &mut PrepareContext<'_>,
///     mesh: &GpuMesh,
///     instance: &MeshInstance,
///     view: &ViewDesc,
/// ) -> Result<RingAlloc, RenderError> {
///     let object = cx.object_index(instance.object);
///     let record = object_record(instance, mesh, view.origin(), object)?;
///     cx.ring().write(&record, RingUse::Draw)
/// }
/// ```
pub fn object_record(
    instance: &MeshInstance,
    mesh: &GpuMesh,
    origin: pragma_math::DVec3,
    object: u32,
) -> Result<[u8; OBJECT_RECORD_SIZE], RenderError> {
    if mesh.required_joints != 0 {
        return Err(RenderError::invalid("object record", "a skinned mesh"));
    }
    let mut bytes = [0; OBJECT_RECORD_SIZE];
    write_instance(
        &mut bytes,
        instance,
        origin,
        object,
        0,
        mesh.bounds,
        mesh.compact,
    );
    Ok(bytes)
}

/// Writes the two `Record`s of an instance in `pragma::draw3d`.
///
/// The camera-relative model matrix (computed in `f64`, DECISIONS.md #29), the normal matrix's
/// columns and the object index.
fn write_instance(
    out: &mut [u8],
    instance: &MeshInstance,
    origin: pragma_math::DVec3,
    object: u32,
    base: u32,
    bounds: (Vec3, Vec3),
    compact: bool,
) {
    let mut transform = instance.transform;
    if compact && base == 0 {
        let lo = bounds.0;
        transform.translation = transform.transform_point3(pragma_math::DVec3::new(
            f64::from(lo.x),
            f64::from(lo.y),
            f64::from(lo.z),
        ));
        transform.scale *= bounds.1 - lo;
    }
    let model = transform.relative_to(origin).to_mat4();
    let s = instance.transform.scale;
    let inv = |v: f32| if v == 0.0 { 0.0 } else { 1.0 / v };
    // The inverse transpose of rotation · scale is rotation · scale⁻¹.
    let normal = pragma_math::Mat4::from_scale_rotation_translation(
        Vec3::new(inv(s.x), inv(s.y), inv(s.z)),
        instance.transform.rotation,
        Vec3::ZERO,
    );
    let mut w = ByteWriter::new(out);
    // Affine transforms have an implicit last row. Pack the two local
    // AABB corners into those lanes and reconstruct homogeneous w in the shader.
    for (column, bound) in [model.x_axis, model.y_axis, model.z_axis]
        .into_iter()
        .zip(bounds.0.to_array())
    {
        w.f32s(&[column.x, column.y, column.z, bound]);
    }
    w.f32s(&[
        model.w_axis.x,
        model.w_axis.y,
        model.w_axis.z,
        if compact { 1.0 } else { 0.0 },
    ]);
    for (column, bound) in [normal.x_axis, normal.y_axis, normal.z_axis]
        .into_iter()
        .zip(bounds.1.to_array())
    {
        w.f32s(&[column.x, column.y, column.z, bound]);
    }
    w.u32(object);
    w.u32(base);
    w.put(&instance.material.raw().to_bits().to_le_bytes());
}

#[test]
fn instance_upload_subtracts_the_view_before_narrowing() {
    use pragma_math::{DVec3, LargeTransform};
    use pragma_renderer_core::IdSpace;

    let ids = IdSpace::new();
    let mesh = ids.reserve();
    let material = ids.reserve();
    let upload = |origin: DVec3, offset: DVec3| {
        let instance = MeshInstance::new(
            mesh,
            material,
            LargeTransform::from_translation(origin + offset),
        );
        let mut bytes = [0; INSTANCE_SIZE as usize];
        write_instance(
            &mut bytes,
            &instance,
            origin,
            7,
            0,
            (Vec3::ZERO, Vec3::ONE),
            true,
        );
        bytes
    };
    let far = DVec3::new(1.0e12, -1.0e12, 1.0e12);
    let offset = DVec3::new(0.125, -0.25, 0.5);
    assert_eq!(upload(far, offset), upload(DVec3::ZERO, offset));
    assert_ne!(upload(far, offset), upload(far, DVec3::ZERO));
}

#[cfg(test)]
#[path = "../../pragma_renderer_core/tests/support/spirv.rs"]
#[allow(clippy::arithmetic_side_effects)]
mod spirv;

/// Every value the shaders read is where the Rust side writes it, by the offsets and matrix
/// layouts in the compiled SPIR-V.
#[test]
fn shader_structs_match_the_uploads() {
    use pragma_math::{DVec3, LargeTransform, Quat};
    use pragma_renderer_core::{IdSpace, LinearRgba};
    use spirv::{members, read};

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
    let bytes = material_uniform(&desc);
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

    // A record is one column-major matrix; `records` is an array of them.
    let layout = members(lit, "Record");
    assert_eq!(layout.len(), 1);
    assert_eq!((layout[0].offset, layout[0].matrix), (0, Some((16, true))));
    let ids = IdSpace::new();
    let mut instance = MeshInstance::new(
        ids.reserve(),
        ids.reserve(),
        LargeTransform::from_translation(DVec3::new(10.0, 20.0, 30.0)),
    );
    instance.transform.rotation = Quat::from_rotation_z(0.5);
    let mut bytes = [0; INSTANCE_SIZE as usize];
    let bounds = (Vec3::new(1.0, 2.0, 3.0), Vec3::new(4.0, 5.0, 6.0));
    write_instance(&mut bytes, &instance, DVec3::ZERO, 7, 9, bounds, false);
    let (model, normal) = bytes.split_at(64);
    // Lane 4 * column + row: the shader's `m[row][column]`.
    assert_eq!(
        [12, 13, 14].map(|i| read(model, &layout, "m", i)),
        [10.0, 20.0, 30.0]
    );
    assert_eq!(
        [3, 7, 11, 15].map(|i| read(model, &layout, "m", i)),
        [1.0, 2.0, 3.0, 0.0]
    );
    assert_eq!(
        [3, 7, 11].map(|i| read(normal, &layout, "m", i)),
        [4.0, 5.0, 6.0]
    );
    let (sin, cos) = 0.5f32.sin_cos();
    for matrix in [model, normal] {
        assert!((read(matrix, &layout, "m", 1) - sin).abs() < 1e-6);
        assert!((read(matrix, &layout, "m", 0) - cos).abs() < 1e-6);
    }
    assert_eq!(
        [12, 13].map(|i| read(normal, &layout, "m", i).to_bits()),
        [7, 9]
    );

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
