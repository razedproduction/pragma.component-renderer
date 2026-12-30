//! Shapes from distance functions as scene geometry: marched in the fragment shader, with their true
//! depth, the light of the scene, object ids and lighting inputs.
//!
//! The shader is `shaders/sdf/shape.slang`; `python tools/shaders.py build samples/sdf_geometry/shaders`
//! in the repository's root compiles it.
//!
//! ```no_run
//! use pragma_renderer::core::{LinearRgba, MeshData, RenderFeature, SceneCommands};
//! use pragma_renderer::d3::{GeometryFeature, Scene3d};
//! use pragma_renderer::pragma_math::LargeTransform;
//! use sdf_geometry::{SdfGeometry, SdfKind, SdfShape};
//!
//! // For `Renderer::new`: after the scene.
//! let features: Vec<Box<dyn RenderFeature>> =
//!     vec![Box::new(Scene3d::new()), Box::new(GeometryFeature::new(SdfGeometry::default()))];
//!
//! fn show(commands: &mut SceneCommands) -> Result<(), pragma_renderer::core::AssetError> {
//!     let bounds = commands.add_mesh(MeshData::cube(2.0)?);
//!     let shape = SdfShape::new(SdfKind::Ring, bounds, LargeTransform::IDENTITY);
//!     commands.push(SdfShape { color: LinearRgba::rgb(0.9, 0.2, 0.1), ..shape });
//!     Ok(())
//! }
//! ```

use std::ops::Range;

use pragma_renderer::core::{
    ByteWriter, ExtractContext, GpuMesh, InitContext, LinearRgba, Listed, MaterialId, MeshId,
    ObjectId, PrepareContext, RenderError, ResidentBuffer, SCENE_DEPTH_FORMAT, ShaderDef,
    ShaderPackage, ViewIndex,
};
use pragma_renderer::d3::{
    DrawObject, GeometryPass, GeometryPassKind, MeshInstance, SceneGeometry, SceneLayouts,
};
use pragma_renderer::pragma_math::LargeTransform;
use pragma_renderer::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, BufferBinding, BufferBindingType,
    CompareFunction, DepthStencilState, Face, FragmentState, MultisampleState,
    PipelineLayoutDescriptor, PrimitiveState, RenderPass, RenderPipeline, RenderPipelineDescriptor,
    ShaderModule, ShaderStages, VertexBufferLayout, VertexState, VertexStepMode,
};

/// The compiled shaders.
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// The bytes of `Shape` in the shader.
const SHAPE_SIZE: u32 = 32;

/// Which shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdfKind {
    /// A cube with rounded edges and a ball cut out of it.
    Frame,
    /// A ring that melts into a ball.
    Ring,
}

/// The command that adds a shape to the scene. It stays there.
#[derive(Debug, Clone, Copy)]
pub struct SdfShape {
    /// Which shape.
    pub kind: SdfKind,
    /// A mesh of `MeshData::cube(2.0)`: the box in which the shape is looked for.
    pub bounds: MeshId,
    /// Where it is and how large.
    pub transform: LargeTransform,
    /// Its color.
    pub color: LinearRgba,
    /// As in a `MaterialDesc`.
    pub metallic: f32,
    /// As in a `MaterialDesc`.
    pub roughness: f32,
    /// For picks and outlines, as `MeshInstance::object`.
    pub object: u64,
}

impl SdfShape {
    /// A light gray shape.
    #[must_use]
    pub const fn new(kind: SdfKind, bounds: MeshId, transform: LargeTransform) -> Self {
        Self {
            kind,
            bounds,
            transform,
            color: LinearRgba::rgb(0.7, 0.7, 0.7),
            metallic: 0.0,
            roughness: 0.5,
            object: 0,
        }
    }

    fn bytes(&self) -> [u8; SHAPE_SIZE as usize] {
        let mut bytes = [0; SHAPE_SIZE as usize];
        let mut w = ByteWriter::new(&mut bytes);
        w.f32s(&self.color.to_array());
        let kind = match self.kind {
            SdfKind::Frame => 0.0,
            SdfKind::Ring => 1.0,
        };
        w.f32s(&[self.metallic, self.roughness, kind, 0.0]);
        bytes
    }
}

/// A shape and its place in the renderer's resident objects.
#[derive(Debug)]
struct Placed {
    shape: SdfShape,
    object: DrawObject,
    /// The box, as an instance of its mesh.
    instance: MeshInstance,
    /// Its place in the table of colors.
    value: Option<u32>,
    /// The revision of the box that `object` was written with.
    mesh: Option<u64>,
}

/// One pipeline for each kind of pass: depth; then color, by object ids and lights.
#[derive(Debug, Clone, Copy)]
struct Pipelines {
    depth: RenderPipeline,
    color: [RenderPipeline; 4],
    /// For views with lighting inputs.
    inputs: Option<[RenderPipeline; 4]>,
    /// For views with shadows.
    shadows: Option<[RenderPipeline; 4]>,
}

impl Pipelines {
    /// As they are after a hot reload.
    fn current(self, cx: &PrepareContext<'_>) -> Self {
        let current = |pipeline| cx.current_pipeline(pipeline);
        Self {
            depth: current(self.depth),
            color: self.color.map(current),
            inputs: self.inputs.map(|inputs| inputs.map(current)),
            shadows: self.shadows.map(|shadows| shadows.map(current)),
        }
    }
}

/// The provider: give it to the renderer as `GeometryFeature::new(SdfGeometry::default())`.
#[derive(Debug, Default)]
pub struct SdfGeometry {
    shapes: Vec<Placed>,
    pipelines: Option<Pipelines>,
    layout: Option<BindGroupLayout>,
    /// The colors of the shapes; `object_material` in the shader is the index.
    values: Option<ResidentBuffer>,
    group: Option<BindGroup>,
    /// Kept for its memory.
    listed: Vec<Listed>,
}

/// What the passes read.
#[derive(Debug, Default)]
pub struct SdfDraws {
    pipelines: Option<Pipelines>,
    group: Option<BindGroup>,
    mesh: Option<GpuMesh>,
    views: Vec<(ViewIndex, Range<u32>)>,
}

/// Compiles the pipeline of one entry of the shader.
fn pipeline(
    cx: &mut InitContext<'_>,
    groups: &[BindGroupLayout],
    defs: &[(&str, ShaderDef)],
    module: ShaderModule,
    entry: &str,
) -> Result<RenderPipeline, RenderError> {
    let (device, cache) = cx.pipeline_parts();
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("sdf"),
        bind_group_layouts: groups,
    })?;
    let (targets, compare) = match entry {
        "fs_depth" => (&[][..], CompareFunction::Greater),
        _ => (
            SceneLayouts::color_targets(entry.ends_with("ids")),
            CompareFunction::GreaterEqual,
        ),
    };
    cache.startup_with(
        device,
        "sdf::shape",
        defs,
        &RenderPipelineDescriptor {
            label: Some("sdf"),
            layout,
            vertex: VertexState {
                module,
                entry_point: Some("vs"),
                buffers: &[VertexBufferLayout {
                    array_stride: GpuMesh::VERTEX_STRIDE,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &GpuMesh::VERTEX_ATTRIBUTES,
                }],
            },
            primitive: PrimitiveState {
                // The inner side of the box is drawn.
                cull_mode: Some(Face::Front),
                ..PrimitiveState::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: SCENE_DEPTH_FORMAT,
                depth_write_enabled: true,
                depth_compare: compare,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module,
                entry_point: Some(entry),
                targets,
            }),
        },
    )
}

/// The color pipelines, in the order of [`SdfGeometry::draw`].
fn colors(
    cx: &mut InitContext<'_>,
    groups: &[BindGroupLayout],
    defs: &[(&str, ShaderDef)],
    module: ShaderModule,
) -> Result<[RenderPipeline; 4], RenderError> {
    Ok([
        pipeline(cx, groups, defs, module, "fs")?,
        pipeline(cx, groups, defs, module, "fs_ids")?,
        pipeline(cx, groups, defs, module, "fs_lights")?,
        pipeline(cx, groups, defs, module, "fs_lights_ids")?,
    ])
}

impl SceneGeometry for SdfGeometry {
    type Draws = SdfDraws;
    const NAME: &'static str = "sdf";
    const DEPTH_NAME: &'static str = "sdf depth";
    const LIGHTING_INPUTS: bool = true;
    const SHADOWS: bool = true;

    fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        layouts: &SceneLayouts,
    ) -> Result<(), RenderError> {
        // Nothing that a lost device had is left.
        self.group = None;
        cx.shaders().add_package(&SHADERS)?;
        let own = cx
            .device()
            .create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("sdf shapes"),
                entries: &[BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                }],
            })?;
        self.layout = Some(own);
        let plain = cx.shader_module("sdf::shape")?;
        let groups = [layouts.view, layouts.scene, own, layouts.objects];
        let mut pipelines = Pipelines {
            depth: pipeline(cx, &groups, &[], plain, "fs_depth")?,
            color: colors(cx, &groups, &[], plain)?,
            inputs: None,
            shadows: None,
        };
        cx.release_shader_module(plain)?;
        // A device with few textures for a shader has no such layout.
        if let Some(scene) = layouts.scene_with_inputs {
            let defs = [("INPUTS", ShaderDef::Bool(true))];
            let module = cx.shader_module_with("sdf::shape", &defs)?;
            let groups = [layouts.view, scene, own, layouts.objects];
            pipelines.inputs = Some(colors(cx, &groups, &defs, module)?);
            cx.release_shader_module(module)?;
        }
        if let Some(scene) = layouts.scene_with_shadows {
            let defs = [("SHADOWS", ShaderDef::Bool(true))];
            let module = cx.shader_module_with("sdf::shape", &defs)?;
            let groups = [layouts.view, scene, own, layouts.objects];
            pipelines.shadows = Some(colors(cx, &groups, &defs, module)?);
            cx.release_shader_module(module)?;
        }
        self.pipelines = Some(pipelines);
        Ok(())
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        self.shapes.extend(cx.commands::<SdfShape>().map(|shape| {
            Placed {
                // Its material is not read.
                instance: MeshInstance::new(
                    shape.bounds,
                    MaterialId::from_raw(shape.bounds.raw()),
                    shape.transform,
                )
                .with_object(shape.object),
                shape,
                object: DrawObject::new(),
                value: None,
                mesh: None,
            }
        }));
        Ok(())
    }

    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
        draws: &mut SdfDraws,
    ) -> Result<(), RenderError> {
        draws.pipelines = self.pipelines.map(|pipelines| pipelines.current(cx));
        draws.views.clear();
        draws.mesh = None;
        if self.shapes.is_empty() {
            return Ok(());
        }
        let values = match &mut self.values {
            Some(values) => values,
            None => self
                .values
                .insert(ResidentBuffer::new("sdf shapes", SHAPE_SIZE)?),
        };
        for placed in &mut self.shapes {
            let Some(mesh) = cx.assets().mesh(placed.shape.bounds).copied() else {
                continue; // Not uploaded yet.
            };
            // The pipelines take compact vertices, which a cube has.
            if mesh.compact && placed.mesh != Some(mesh.revision) {
                let value = match placed.value {
                    Some(value) => value,
                    None => {
                        let limits = *cx.device().limits();
                        values.insert(&placed.shape.bytes(), &limits)?
                    }
                };
                placed.value = Some(value);
                placed.object.update(cx, &placed.instance, &mesh, value)?;
                placed.mesh = Some(mesh.revision);
            }
            draws.mesh = Some(mesh);
        }
        let synced = cx.sync_resident(values)?;
        if let Some(old) = synced.replaced {
            if let Some(group) = self.group.take() {
                cx.device().destroy_bind_group(group)?;
            }
            cx.device().destroy_buffer(old)?;
        }
        if self.group.is_none()
            && let Some(layout) = self.layout
        {
            self.group = Some(cx.device().create_bind_group(
                layout,
                &BindGroupDescriptor {
                    label: Some("sdf shapes"),
                    entries: &[BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: synced.buffer,
                            offset: 0,
                            size: None,
                        }),
                    }],
                },
            )?);
        }
        draws.group = self.group;
        let Some(mesh) = draws.mesh else {
            return Ok(());
        };
        for view in 0..cx.views().len() {
            let view = ViewIndex(u32::try_from(view).unwrap_or(u32::MAX));
            self.listed.clear();
            for placed in &self.shapes {
                let bounds = placed.instance.bounds(&mesh);
                if cx.sees(view, placed.instance.frame, &bounds) {
                    self.listed.extend(placed.object.listed());
                }
            }
            if !self.listed.is_empty() {
                let instances = cx.list_objects(view, &self.listed)?;
                draws.views.push((view, instances));
            }
        }
        Ok(())
    }

    fn is_empty(draws: &SdfDraws, view: ViewIndex) -> bool {
        draws.views.iter().all(|(of, _)| *of != view)
    }

    fn draw(
        draws: &SdfDraws,
        pass: &mut GeometryPass<'_>,
        rp: &mut RenderPass<'_>,
    ) -> Result<(), RenderError> {
        let index = pass.view().index();
        let (Some((_, instances)), Some(pipelines), Some(group), Some(mesh)) = (
            draws.views.iter().find(|(view, _)| *view == index),
            draws.pipelines,
            draws.group,
            draws.mesh,
        ) else {
            return Ok(());
        };
        let pipeline = match pass.kind() {
            GeometryPassKind::Depth => pipelines.depth,
            GeometryPassKind::Color => {
                let [plain, ids, lights, lights_ids] = match (pipelines.shadows, pipelines.inputs) {
                    (Some(shadows), _) if pass.shadows() => shadows,
                    (_, Some(inputs)) if pass.lighting_inputs() => inputs,
                    _ => pipelines.color,
                };
                match (pass.object_ids(), pass.view().lights() != 0) {
                    (false, false) => plain,
                    (true, false) => ids,
                    (false, true) => lights,
                    (true, true) => lights_ids,
                }
            }
            // A kind of pass that came later.
            _ => return Ok(()),
        };
        let state = pass.state();
        state.pipeline(rp, pipeline);
        state.bind_group(rp, 2, group, &[]);
        state.vertex_buffer(rp, mesh.vertices, 0, None);
        state.index_buffer(rp, mesh.indices, mesh.index_format, 0, None);
        rp.draw_indexed(mesh.index_range(), mesh.base_vertex, instances.clone());
        Ok(())
    }
}
