//! The flat normals that `pragma.screen` makes of a depth target, against the same in Rust: also where
//! a surface is one pixel wide and has only the background around it.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use std::sync::{Arc, Mutex};

use gallery::{Content, Gallery, pool};
use pragma_renderer::core::{
    BuildStage, Criticality, GraphBinding, InitContext, PrepareContext, RenderError, RenderFeature,
    RenderGraphBuilder, Renderer, RendererDescriptor, ShaderPackage, ViewDesc,
};
use pragma_renderer::d3::{Scene3d, SceneLayouts};
use pragma_renderer::pragma_math::Vec3;
use pragma_renderer::pragma_rhi as rhi;
use pragma_renderer::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, Buffer,
    BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, ComputePipeline,
    ComputePipelineDescriptor, Extent3d, PipelineLayoutDescriptor, ShaderStages,
    TexelCopyBufferLayout, TexelCopyTextureInfo, TextureDescriptor, TextureFormat,
    TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension,
};

#[path = "../../../crates/pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

static SHADERS: ShaderPackage = include!("shaders/package.rs");

const WIDTH: usize = 64;
const HEIGHT: usize = 36;
const BYTES: u64 = (WIDTH * HEIGHT * 32) as u64;

/// Depths with 0 for the background.
fn depths() -> Vec<f32> {
    let mut depths = vec![0.0; WIDTH * HEIGHT];
    let mut fill =
        |x: std::ops::Range<usize>, y: std::ops::Range<usize>, depth: f32, slope: f32| {
            for y in y {
                for x in x.clone() {
                    depths[y * WIDTH + x] = depth + slope * (x + 2 * y) as f32;
                }
            }
        };
    // A surface, one of two steep halves, a post, a wire and a dot.
    fill(4..12, 4..12, 0.02, 0.0001);
    // The other half is farther in depth than the background is.
    fill(16..17, 4..12, 0.01, 0.0001);
    fill(17..18, 4..12, 0.05, 0.0001);
    fill(24..25, 4..12, 0.02, 0.0001);
    fill(28..36, 6..7, 0.02, 0.0001);
    fill(40..41, 6..7, 0.02, 0.0);
    // The same at the borders.
    fill(0..1, 16..24, 0.02, 0.0001);
    fill(62..64, 16..24, 0.02, 0.0001);
    fill(10..20, 35..36, 0.02, 0.0001);
    fill(63..64, 0..1, 0.02, 0.0);
    depths
}

/// The step between the pixel and its neighbour on an axis that is nearer in depth.
fn step(depths: &[f32], at: &[Vec3], (x, y): (usize, usize), axis: usize) -> Option<Vec3> {
    let here = y * WIDTH + x;
    let (coordinate, size, stride) = [(x, WIDTH, 1), (y, HEIGHT, WIDTH)][axis];
    let before = (coordinate > 0 && depths[here - stride] > 0.0).then(|| here - stride);
    let after = (coordinate + 1 < size && depths[here + stride] > 0.0).then(|| here + stride);
    let far = |i: usize| (depths[i] - depths[here]).abs();
    match (before, after) {
        (Some(a), Some(b)) if far(b) < far(a) => Some(at[b] - at[here]),
        (Some(a), _) => Some(at[here] - at[a]),
        (None, Some(b)) => Some(at[b] - at[here]),
        (None, None) => None,
    }
}

#[derive(Default)]
struct Probe {
    layout: Option<BindGroupLayout>,
    pipeline: Option<ComputePipeline>,
    depth: Option<TextureView>,
    found: Arc<Mutex<Option<Buffer>>>,
}

impl RenderFeature for Probe {
    fn name(&self) -> &'static str {
        "probe"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&SHADERS)?;
        let layouts = SceneLayouts::new(cx)?;
        let module = cx.shader_module("probe::normal")?;
        let device = cx.device();
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty,
        };
        let own = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("probe"),
            entries: &[
                entry(
                    0,
                    BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        })?;
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("probe"),
            bind_group_layouts: &[layouts.view, own],
        })?;
        self.layout = Some(own);
        self.pipeline = Some(device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("probe"),
            layout,
            module,
            entry_point: Some("read_normals"),
        })?);
        let size = Extent3d {
            width: WIDTH as u32,
            height: HEIGHT as u32,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("probe depth"),
            size,
            format: TextureFormat::R32Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            ..TextureDescriptor::default()
        })?;
        let bytes: Vec<u8> = depths().iter().flat_map(|d| d.to_le_bytes()).collect();
        let layout = TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(WIDTH as u32 * 4),
            rows_per_image: Some(HEIGHT as u32),
        };
        device.upload_texture(TexelCopyTextureInfo::new(texture), &bytes, layout, size)?;
        self.depth = Some(device.create_texture_view(texture, &TextureViewDescriptor::default())?);
        *self.found.lock().unwrap() = Some(device.create_buffer(&BufferDescriptor {
            label: Some("probe"),
            size: BYTES,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
        })?);
        cx.release_shader_module(module)
    }

    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        _: &ViewDesc,
    ) -> Result<(), RenderError> {
        if stage != BuildStage::Lighting {
            return Ok(());
        }
        let (pipeline, found) = (self.pipeline.unwrap(), self.found.lock().unwrap().unwrap());
        let target = graph.import_buffer("found", found, BYTES, BufferUsages::STORAGE);
        let whole = GraphBinding::ExternalBuffer(BufferBinding {
            buffer: found,
            offset: 0,
            size: None,
        });
        let depth = GraphBinding::ExternalTexture(self.depth.unwrap());
        let mut pass = graph.compute_pass("probe");
        let own = pass.bind_group(self.layout.unwrap(), &[(0, depth), (1, whole)]);
        let _ = pass.write_buffer(target);
        pass.side_effects();
        pass.record(move |cx, cp| {
            cp.set_pipeline(pipeline);
            let (group, offset) = cx.view_bind_group();
            cp.set_bind_group(0, group, &[offset]);
            cp.set_bind_group(1, cx.bind_group(own)?, &[]);
            cp.dispatch_workgroups(WIDTH as u32 / 4, HEIGHT as u32 / 4, 1);
            Ok(())
        });
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

#[test]
fn normals_from_depth_never_use_the_background() {
    let depths = depths();
    for adapter in gpu::gpu_adapters() {
        let probe = Probe::default();
        let found = Arc::clone(&probe.found);
        let list: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new()), Box::new(probe)];
        let renderer = Renderer::new(&adapter, &RendererDescriptor::default(), list).unwrap();
        let size = (WIDTH as u32, HEIGHT as u32);
        let mut gallery = Gallery::with(
            renderer,
            gallery::Types::default(),
            size,
            Content::default(),
        )
        .unwrap();
        gallery.picture(&pool(1).unwrap(), 2).unwrap();
        let found = found.lock().unwrap().unwrap();
        let bytes = gallery
            .renderer
            .device_mut()
            .read_buffer(found, 0, BYTES)
            .unwrap();
        let values: Vec<f32> = bytes
            .chunks(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        let row = |i: usize| Vec3::new(values[i * 4], values[i * 4 + 1], values[i * 4 + 2]);
        let at: Vec<Vec3> = (0..WIDTH * HEIGHT).map(|i| row(i * 2)).collect();
        let (mut flat, mut alone, mut wrong) = (0, 0, Vec::new());
        for i in (0..depths.len()).filter(|&i| depths[i] > 0.0) {
            let pixel = (i % WIDTH, i / WIDTH);
            let steps = [0, 1].map(|axis| step(&depths, &at, pixel, axis));
            let expected = if let [Some(x), Some(y)] = steps {
                flat += 1;
                y.cross(x).normalize_or(Vec3::ZERO)
            } else {
                alone += 1;
                -at[i].normalize_or(Vec3::ZERO)
            };
            let normal = row(i * 2 + 1);
            // A NaN is not near anything.
            let near = (normal - expected).length() < 1e-2;
            if !near {
                wrong.push((pixel, normal, expected));
            }
        }
        assert!(flat > 80 && alone > 30, "{flat} {alone}");
        assert!(
            wrong.is_empty(),
            "{} wrong: {:?}",
            wrong.len(),
            &wrong[..wrong.len().min(8)]
        );
    }
}
