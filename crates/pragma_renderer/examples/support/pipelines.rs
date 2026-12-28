//! How long the calling thread is busy when a renderer and many pipelines are created.
// Measurements: small counts and conversions for printing.
#![allow(clippy::arithmetic_side_effects)]

use std::error::Error;
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    AntiAliasing, Criticality, FrameInput, GpuMesh, InitContext, OBJECT_ID_FORMAT, PipelineKey,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderSettings, Renderer,
    RendererDescriptor, SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, ViewDesc,
};
use pragma_renderer::d2::UiRenderer;
use pragma_renderer::d3::{
    DebugLines, PbrSettings, PbrTier, QualityMode, QualityStates, Scene3d, SelectionOutline,
};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    Adapter, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, BufferBindingType,
    ColorTargetState, CompareFunction, DepthBiasState, DepthStencilState, FragmentState,
    MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPipelineDescriptor,
    SamplerBindingType, ShaderStages, TextureSampleType, TextureViewDimension, VertexBufferLayout,
    VertexState, VertexStepMode,
};

const PIPELINES: u32 = 96;
const REPEAT: usize = 5;

/// Registers cold pipelines of the lit shader, one for each depth bias.
struct Cold;

impl RenderFeature for Cold {
    fn name(&self) -> &'static str {
        "cold"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&pragma_renderer::d3::SHADERS)?;
        let module = cx.shader_module("pragma::lit")?;
        let layouts = *cx.layouts();
        let (device, cache) = cx.pipeline_parts();
        // As the 3D scene's groups 1 and 2.
        let uniform = BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: true,
            min_binding_size: None,
        };
        let entry = |binding, visibility, ty| BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
        };
        let both = ShaderStages::VERTEX | ShaderStages::FRAGMENT;
        let scene = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[entry(0, both, uniform)],
        })?;
        let texture = BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let sampler = BindingType::Sampler(SamplerBindingType::Filtering);
        let material = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                entry(
                    0,
                    ShaderStages::FRAGMENT,
                    BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(1, ShaderStages::FRAGMENT, texture),
                entry(2, ShaderStages::FRAGMENT, sampler),
            ],
        })?;
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[layouts.view, scene, material, layouts.draw],
        })?;
        for bias in 1..=PIPELINES {
            cache.register(
                "pragma::lit",
                &[],
                &RenderPipelineDescriptor {
                    label: None,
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
                    primitive: PrimitiveState::default(),
                    depth_stencil: Some(DepthStencilState {
                        format: SCENE_DEPTH_FORMAT,
                        depth_write_enabled: true,
                        depth_compare: CompareFunction::GreaterEqual,
                        stencil: Default::default(),
                        bias: DepthBiasState {
                            constant: i32::try_from(bias).unwrap_or(0),
                            ..DepthBiasState::default()
                        },
                    }),
                    multisample: MultisampleState::default(),
                    fragment: Some(FragmentState {
                        module,
                        entry_point: Some("fs_ids"),
                        targets: &[
                            Some(ColorTargetState::from(SCENE_COLOR_FORMAT)),
                            Some(ColorTargetState::from(OBJECT_ID_FORMAT)),
                        ],
                    }),
                },
            )?;
        }
        cx.release_shader_module(module)
    }

    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort_unstable();
    let middle = times.get(times.len() / 2).copied().unwrap_or_default();
    middle.as_secs_f64() * 1e3
}

/// Prints the medians of creating a renderer with every built-in feature, and of prewarming
/// cold pipelines of one shader on two worker threads.
pub fn measure(adapter: &Adapter) -> Result<(), Box<dyn Error>> {
    let desc = RendererDescriptor::default();
    let pool = ThreadPool::new(PoolConfig::default().with_workers(2))?;
    let executor = Executor::new(&pool, AsyncConfig::default())?;
    let (mut first, mut created, mut started, mut ready) = (None, vec![], vec![], vec![]);
    let (mut modes, mut longest, mut made) = (vec![], vec![], 0);
    for _ in 0..REPEAT {
        let start = Instant::now();
        let renderer = Renderer::new(
            adapter,
            &desc,
            vec![
                Box::new(Scene3d::new()),
                Box::new(SelectionOutline::new()),
                Box::new(DebugLines::new()),
                Box::new(UiRenderer::new()),
            ],
        )?;
        first.get_or_insert(start.elapsed());
        created.push(start.elapsed());
        drop(renderer);

        let mut renderer = Renderer::new(adapter, &desc, vec![Box::new(Cold)])?;
        let keys: Vec<PipelineKey> = renderer.pipeline_keys().collect();
        let start = Instant::now();
        renderer.prewarm(&keys, &executor)?;
        started.push(start.elapsed());
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        while renderer.prewarm_progress(&keys).ready < keys.len() {
            if renderer.prewarm_progress(&keys).failed > 0 || start.elapsed().as_secs() > 60 {
                return Err("prewarm did not finish".into());
            }
            std::thread::sleep(Duration::from_micros(200));
            crate::budget::check(&renderer.render(&pool, &input)?)?;
            input = input.next(1.0 / 60.0);
        }
        ready.push(start.elapsed());
        drop(renderer);

        // Every quality mode for every kind of mesh, as on a loading screen.
        let scene = Scene3d::new().with_executor(&executor);
        let mut renderer = Renderer::new(adapter, &desc, vec![Box::new(scene)])?;
        let mut settings = RenderSettings::default();
        settings.set(PbrSettings {
            prepare: vec![
                QualityMode::new(PbrTier::Low, AntiAliasing::Off),
                QualityMode::new(PbrTier::Medium, AntiAliasing::Msaa4),
                QualityMode::new(PbrTier::Low, AntiAliasing::Msaa4),
            ],
            ..PbrSettings::default()
        });
        renderer.apply_settings(settings)?;
        let (start, mut most) = (Instant::now(), Duration::ZERO);
        loop {
            let frame = Instant::now();
            crate::budget::check(&renderer.render(&pool, &input)?)?;
            most = most.max(frame.elapsed());
            input = input.next(1.0 / 60.0);
            let states = renderer
                .frame_data::<QualityStates>()
                .map_or(&[][..], QualityStates::modes);
            if states.len() == 3 && states.iter().all(|state| state.ready && state.waiting == 0) {
                made = states.iter().map(|state| state.pipelines).sum();
                break;
            }
            if start.elapsed().as_secs() > 60 {
                return Err(format!("the quality modes are not ready: {states:?}").into());
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        modes.push(start.elapsed());
        longest.push(most);
    }
    println!(
        "create renderer: {:.2} ms, the first {:.2} ms",
        median(created),
        first.unwrap_or_default().as_secs_f64() * 1e3
    );
    println!(
        "prewarm {PIPELINES} pipelines of one shader: {:.2} ms on the calling thread, ready after {:.2} ms",
        median(started),
        median(ready)
    );
    println!(
        "three more quality modes, {made} pipelines: ready after {:.2} ms, the longest frame meanwhile {:.2} ms",
        median(modes),
        median(longest)
    );
    Ok(())
}
