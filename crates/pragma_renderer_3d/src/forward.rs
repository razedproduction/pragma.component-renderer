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
    ByteWriter, ColorLoad, Criticality, DRAW_WINDOW, DepthLoad, ExtractContext, GpuMesh,
    GraphBinding, IdTable, InitContext, LinearRgba, MaterialId, OBJECT_ID_FORMAT, ObjectId,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RingUse, SCENE_COLOR_FORMAT,
    SCENE_DEPTH_FORMAT, SceneColor, SceneDepth, SceneObjectIds, ViewDesc, ViewIndex,
};

use crate::scene::{
    Background, Camera, CameraId, Command3d, DebugView, Environment, Light, LightId, MeshInstance,
    MeshInstanceId,
};

/// Bytes of one instance in the ring: the camera-relative model matrix and the normal matrix.
const INSTANCE_SIZE: u32 = 128;
/// Bytes between two views' scene uniforms (the dynamic offset alignment).
const SCENE_STRIDE: u64 = 256;
/// The scene uniform's size.
const SCENE_SIZE: u64 = 96;
/// The material uniform's size.
const MATERIAL_SIZE: u64 = 48;

const SCENE_MODULE: &str = "// The 3D scene's uniform, bind group 1 (DECISIONS.md #17).
struct Scene {
    // xyz: the direction the light travels; w: 1 when there is a light.
    light_direction: vec4<f32>,
    // Color times illuminance (lux).
    light_illuminance: vec4<f32>,
    // The sky in nits.
    sky_zenith: vec4<f32>,
    sky_horizon: vec4<f32>,
    sky_ground: vec4<f32>,
    // w: 1 when the background is the sky.
    background: vec4<f32>,
}

@group(1) @binding(0) var<uniform> scene: Scene;

fn sky_radiance(direction: vec3<f32>) -> vec3<f32> {
    let up = direction.y;
    if (up >= 0.0) {
        return mix(scene.sky_horizon.rgb, scene.sky_zenith.rgb, sqrt(up));
    }
    return mix(scene.sky_horizon.rgb, scene.sky_ground.rgb, sqrt(-up));
}
";

// Two matrix-sized records per instance, followed by tightly packed joint matrices.
// The last column of the second record carries the object index and palette base.
const DRAW_MODULE: &str = "
@group(3) @binding(0) var<storage, read> records: array<mat4x4<f32>>;

fn direction(encoded: vec2<f32>) -> vec3<f32> {
    let z = 1.0 - abs(encoded.x) - abs(encoded.y);
    let xy = select(encoded, (vec2<f32>(1.0)-abs(encoded.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), encoded >= vec2<f32>(0.0)), z < 0.0);
    return normalize(vec3<f32>(xy,z));
}
fn local_position(instance:u32, packed:vec3<f32>) -> vec3<f32> {
    let a=records[2u*instance];
    let b=records[2u*instance+1u];
    let lo=vec3<f32>(a[0].w,a[1].w,a[2].w);
    let hi=vec3<f32>(b[0].w,b[1].w,b[2].w);
    return lo+packed*(hi-lo);
}

fn skin(base: u32, j: vec4<u32>, w: vec4<f32>) -> mat4x4<f32> {
    return records[base+j.x]*w.x + records[base+j.y]*w.y
         + records[base+j.z]*w.z + records[base+j.w]*w.w;
}
";

// Pull the indexed position by corner so shared vertices have distinct barycentrics.
const WIRE_MODULE: &str = "#import pragma::view
#import pragma::draw3d
@group(2) @binding(0) var<storage, read> vertices: array<u32>;
@group(2) @binding(1) var<storage, read> indices: array<u32>;
struct Wire {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(perspective) bary: vec3<f32>,
}
@vertex fn vs(@builtin(vertex_index) corner:u32,@builtin(instance_index) instance:u32)->Wire {
    let base = bitcast<u32>(records[2u*instance+1u][3].y);
    let compact=records[2u*instance][3].w == 1.0;
    let words=select(7u,5u,compact);
    let i = indices[corner] * (words+select(0u,3u,base!=0u));
    var p=vec4<f32>(bitcast<vec3<f32>>(vec3<u32>(vertices[i],vertices[i+1u],vertices[i+2u])),1.0);
    if compact {
        p=vec4<f32>(unpack2x16unorm(vertices[i]),unpack2x16unorm(vertices[i+1u]).x,1.0);
        if base!=0u { p=vec4<f32>(local_position(instance,p.xyz),1.0); }
    }
    if base != 0u {
        let q = vertices[i+words];
        let j = vec4<u32>(q,q>>8u,q>>16u,q>>24u)&vec4<u32>(255u);
        let w = vec4<f32>(unpack2x16unorm(vertices[i+words+1u]),unpack2x16unorm(vertices[i+words+2u]));
        p = vec4<f32>((skin(base, j, w) * p).xyz, 1.0);
    }
    let relative = records[2u*instance] * p;
    var out:Wire;
    out.clip=view.view_proj*vec4<f32>(relative.xyz,1.0);
    // DX12 FXC rejects a dynamically indexed store into a vector output.
    let lane = corner % 3u;
    out.bary = select(vec3<f32>(0.0), vec3<f32>(1.0), vec3<u32>(lane) == vec3<u32>(0u, 1u, 2u));
    return out;
}
@fragment fn wire(in:Wire)->@location(0) vec4<f32>{
    let d=in.bary/max(fwidth(in.bary),vec3<f32>(1e-6));
    let line=1.0-smoothstep(0.25,1.25,min(d.x,min(d.y,d.z)));
    return vec4<f32>(vec3<f32>(line/max(view.exposure,1e-20)),1.0);
}
";

const LIT_MODULE: &str = "#import pragma::view
#import pragma::draw3d
#import pragma::scene3d

struct Material {
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    // metallic, roughness, unlit, unused
    params: vec4<f32>,
}

@group(2) @binding(0) var<uniform> material: Material;
@group(2) @binding(1) var base_color_texture: texture_2d<f32>;
@group(2) @binding(2) var base_color_sampler: sampler;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) @interpolate(flat) object: u32,
}

@vertex fn vs(@builtin(instance_index) i:u32,@location(0) p:vec4<f32>,@location(1) n:vec2<f32>,@location(2) uv:vec2<f32>)->VertexOut {
    return project(i,p.xyz,direction(n),uv);
}
@vertex fn vs_wide(@builtin(instance_index) i:u32,@location(0) p:vec3<f32>,@location(1) n:vec2<f32>,@location(2) uv:vec2<f32>)->VertexOut {
    return project(i,p,direction(n),uv);
}
@vertex fn vs_skin(@builtin(instance_index) i:u32,@location(0) p:vec4<f32>,@location(1) n:vec2<f32>,@location(2) uv:vec2<f32>,@location(3) j:vec4<u32>,@location(4) w:vec4<f32>)->VertexOut {
    return skinned(i,local_position(i,p.xyz),direction(n),uv,j,w);
}
@vertex fn vs_skin_wide(@builtin(instance_index) i:u32,@location(0) p:vec3<f32>,@location(1) n:vec2<f32>,@location(2) uv:vec2<f32>,@location(3) j:vec4<u32>,@location(4) w:vec4<f32>)->VertexOut {
    return skinned(i,p,direction(n),uv,j,w);
}
fn skinned(instance:u32,position:vec3<f32>,normal:vec3<f32>,uv:vec2<f32>,joints:vec4<u32>,weights:vec4<f32>)->VertexOut {
    let base = bitcast<u32>(records[2u*instance+1u][3].y);
    let m = skin(base, joints, weights);
    // Inverse transpose of the blended linear map. Keep the sign for reflections.
    let x = m[0].xyz;
    let y = m[1].xyz;
    let z = m[2].xyz;
    let cof = mat3x3<f32>(cross(y,z), cross(z,x), cross(x,y));
    let det = dot(x, cof[0]);
    var n = normal;
    if abs(det) > 1e-12 {
        n = (cof * normal) / det;
    }
    return project(instance, (m * vec4<f32>(position, 1.0)).xyz, normalize(n), uv);
}

fn project(instance: u32, position: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>) -> VertexOut {
    let data = records[2u*instance+1u];
    let relative = records[2u*instance] * vec4<f32>(position, 1.0);
    var out: VertexOut;
    out.clip = view.view_proj * vec4<f32>(relative.xyz,1.0);
    out.position = relative.xyz;
    let normal_matrix = mat3x3<f32>(data[0].xyz, data[1].xyz, data[2].xyz);
    out.normal = normal_matrix * normal;
    out.uv = uv;
    out.object = bitcast<u32>(data[3].x);
    return out;
}

fn display(rgb: vec3<f32>) -> vec4<f32> {
    return vec4<f32>(rgb / max(view.exposure, 1e-20), 1.0);
}
@fragment fn normals(in: VertexOut) -> @location(0) vec4<f32> {
    return display(normalize(in.normal) * 0.5 + 0.5);
}
@fragment fn overdraw(in: VertexOut) -> @location(0) vec4<f32> {
    return display(vec3<f32>(0.125));
}

const PI: f32 = 3.14159265;

@fragment
fn fs(in: VertexOut) -> @location(0) vec4<f32> {
    return shade(in);
}

struct IdsOut {
    @location(0) color: vec4<f32>,
    @location(1) object: u32,
}

// With the view's object-id target (DECISIONS.md #36, #57).
@fragment
fn fs_ids(in: VertexOut) -> IdsOut {
    var out: IdsOut;
    out.color = shade(in);
    out.object = in.object;
    return out;
}

fn shade(in: VertexOut) -> vec4<f32> {
    let base = material.base_color * textureSample(base_color_texture, base_color_sampler, in.uv);
    if (material.params.z > 0.5) {
        // Unlit: display-referred.
        return vec4<f32>(base.rgb / max(view.exposure, 1e-20), 1.0);
    }
    let n = normalize(in.normal);
    let v = normalize(-in.position);
    let metallic = clamp(material.params.x, 0.0, 1.0);
    let roughness = clamp(material.params.y, 0.045, 1.0);
    let a = roughness * roughness;
    let diffuse = base.rgb * (1.0 - metallic);
    let f0 = mix(vec3<f32>(0.04), base.rgb, metallic);
    var color = vec3<f32>(0.0);
    if (scene.light_direction.w > 0.5) {
        let l = normalize(-scene.light_direction.xyz);
        let h = normalize(l + v);
        let ndl = max(dot(n, l), 0.0);
        let ndv = max(dot(n, v), 1e-4);
        let ndh = max(dot(n, h), 0.0);
        let vdh = max(dot(v, h), 0.0);
        let a2 = a * a;
        let denom = ndh * ndh * (a2 - 1.0) + 1.0;
        let d = a2 / (PI * denom * denom);
        let k = a * 0.5;
        let vis = 0.25 / ((ndl * (1.0 - k) + k) * (ndv * (1.0 - k) + k));
        let f = f0 + (1.0 - f0) * pow(1.0 - vdh, 5.0);
        color = (diffuse / PI + d * vis * f) * scene.light_illuminance.rgb * ndl;
    }
    let hemisphere = mix(scene.sky_ground.rgb, scene.sky_zenith.rgb, n.y * 0.5 + 0.5);
    color = color + hemisphere * (diffuse + f0 * (1.0 - roughness) * 0.5) + material.emissive.rgb;
    return vec4<f32>(color, 1.0);
}
";

const SKY_MODULE: &str = "#import pragma::view
#import pragma::fullscreen
#import pragma::scene3d

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) vertex: u32) -> SkyOut {
    var out: SkyOut;
    out.clip = fullscreen_position(vertex);
    // At the far plane of reversed-Z: drawn only where nothing else was.
    out.clip.z = 0.0;
    out.ndc = out.clip.xy;
    return out;
}

fn sky(in: SkyOut) -> vec4<f32> {
    let near = view.inverse_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let direction = normalize(near.xyz / near.w);
    return vec4<f32>(sky_radiance(direction), 1.0);
}

@fragment
fn fs(in: SkyOut) -> @location(0) vec4<f32> {
    return sky(in);
}

struct IdsOut {
    @location(0) color: vec4<f32>,
    @location(1) object: u32,
}

@fragment
fn fs_ids(in: SkyOut) -> IdsOut {
    var out: IdsOut;
    out.color = sky(in);
    out.object = 0u;
    return out;
}
";

const OBJECT_ID_VIEW_MODULE: &str = "#import pragma::view
#import pragma::fullscreen

@group(1) @binding(0) var ids: texture_2d<u32>;

@vertex
fn vs(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    return fullscreen_position(vertex);
}

// A well-mixed hash of the object index (lowbias32).
fn mix32(value: u32) -> u32 {
    var x = value;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    x = x ^ (x >> 16u);
    return x;
}

fn hue(h: f32) -> vec3<f32> {
    let k = vec3<f32>(5.0, 3.0, 1.0);
    let p = abs(fract(vec3<f32>(h) + k / 6.0) * 6.0 - 3.0);
    return clamp(p - 1.0, vec3<f32>(0.0), vec3<f32>(1.0));
}

// The object-id target in false colors, display-referred (DECISIONS.md #36).
@fragment
fn fs(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let id = textureLoad(ids, pixel, 0).x;
    var color = vec3<f32>(0.0);
    if (id != 0u) {
        let h = mix32(id);
        let value = 0.55 + 0.45 * f32((h >> 8u) & 0xffu) / 255.0;
        color = mix(vec3<f32>(1.0), hue(f32(h & 0xffffu) / 65535.0), 0.85) * value;
        // Darken where the id changes: object borders stay visible.
        let last = vec2<i32>(textureDimensions(ids)) - vec2<i32>(1);
        let right = textureLoad(ids, min(pixel + vec2<i32>(1, 0), last), 0).x;
        let below = textureLoad(ids, min(pixel + vec2<i32>(0, 1), last), 0).x;
        if (right != id || below != id) {
            color = color * 0.35;
        }
    }
    // Display-referred: undo the exposure the output pass applies.
    return vec4<f32>(color / max(view.exposure, 1e-20), 1.0);
}
";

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
    offset: u32,
    count: u32,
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
        cx.shaders().add_module("pragma::scene3d", SCENE_MODULE)?;
        cx.shaders().add_module("pragma::draw3d", DRAW_MODULE)?;
        cx.shaders().add_module("pragma::lit", LIT_MODULE)?;
        cx.shaders().add_module("pragma::sky", SKY_MODULE)?;
        cx.shaders()
            .add_module("pragma::object_id_view", OBJECT_ID_VIEW_MODULE)?;
        let lit_module = cx.shader_module("pragma::lit")?;
        let sky_module = cx.shader_module("pragma::sky")?;
        let id_view_module = cx.shader_module("pragma::object_id_view")?;
        cx.shaders().add_module("pragma::wire", WIRE_MODULE)?;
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
            entries: &[0, 1].map(|binding| BindGroupLayoutEntry {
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
                device.upload_buffer(buffer, 0, &bytes)?;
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
            let mut w = ByteWriter::new(chunk);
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
            w.f32s(&[0.0, 0.0, 0.0, if view.sky { 1.0 } else { 0.0 }]);
        }
        if !bytes.is_empty() {
            cx.device().write_buffer(slot.buffer, 0, &bytes)?;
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
                let limit = (DRAW_WINDOW as usize)
                    .checked_div(stride as usize)
                    .ok_or(RenderError::invalid("skin", "zero draw stride"))?;
                let mut end = start;
                while end < self.order.len()
                    && end.saturating_sub(start) < limit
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
                        .alloc(count.saturating_mul(stride), RingUse::Draw)?;
                    let mut base = if joints == 0 {
                        0
                    } else {
                        count.saturating_mul(2)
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
                                                0,
                                                mesh.vertices,
                                                mesh.vertex_offset,
                                                mesh.vertex_bytes,
                                            ),
                                            (1, mesh.indices, mesh.index_offset, mesh.index_bytes),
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
                        offset: alloc.offset,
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
            for batch in &draws.batches {
                let pipeline = lit.pick(batch.compact, batch.skinned);
                if active != pipeline {
                    active = pipeline;
                    rp.set_pipeline(active);
                }
                rp.set_bind_group(2, batch.material, &[]);
                rp.set_bind_group(3, ctx.draw_bind_group(), &[batch.offset]);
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
                rp.draw_indexed(0..batch.index_count, 0, 0..batch.count);
            }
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
                let mut active = family.compact;
                for batch in &draws.batches {
                    let pipeline = family.pick(batch.compact, batch.skinned);
                    if active != pipeline {
                        active = pipeline;
                        rp.set_pipeline(active);
                    }
                    rp.set_bind_group(2, batch.wire.unwrap_or(batch.material), &[]);
                    rp.set_bind_group(3, ctx.draw_bind_group(), &[batch.offset]);
                    if batch.wire.is_some() {
                        rp.draw(0..batch.index_count, 0..batch.count);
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
                        rp.draw_indexed(0..batch.index_count, 0, 0..batch.count);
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
    // AABB corners into those lanes and reconstruct homogeneous w in WGSL.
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
