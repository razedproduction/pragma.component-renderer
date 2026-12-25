//! One device for the renderer and a GPU solver, through public APIs only (DECISIONS.md #70).
//!
//! ```text
//! cargo run -p pragma_renderer --example shared_device -- [--adapter null|any|lavapipe] [--out DIR]
//! ```
//!
//! Three parties that do not know each other's types:
//!
//! - [`Solver`] stands for a physics component: a wave equation on a grid, two states in buffers
//!   it owns. It only knows `pragma_rhi`.
//! - [`HeightSurface`] is a feature that draws a height field between two states, given as plain
//!   buffer handles with a time. Without them it draws an analytic surface.
//! - `Engine` connects them: it makes the device with what both need, runs the solver before
//!   the frame that reads its states, and brings everything back after a device loss.
//!
//! The program fails unless: the surface moves with the solver's steps; interpolation at the end
//! of one step equals the start of the next; a stopped solver leaves its last surface and a
//! removed one the analytic; a lost device comes back with the analytic surface first and then
//! the very same pictures as the first time; a replay that steps the solver from recorded input
//! has the recorded hashes; and one and four workers agree. `--out` writes pictures as PPM.
// An example: arithmetic on small constants.
#![allow(clippy::arithmetic_side_effects)]

#[path = "../support/adapter.rs"]
mod adapter;

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

use adapter::Choice;
use pragma_renderer::core::{
    BindingBudget, ColorLoad, Criticality, DepthLoad, DeviceRequirements, ExtractContext,
    FrameInput, FrameRecorder, GraphBinding, InitContext, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderTarget,
    Renderer, RendererDescriptor, ReplayEvent, SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, SceneColor,
    SceneDepth, ShaderPackage, SurfaceDesc, SurfaceId, Tonemapping, ViewDesc,
};
use pragma_renderer::d3::{Camera, MeshInstance, Scene3d, Scene3dCommands};
use pragma_renderer::pragma_math::{DVec3, Quat};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{
    Adapter, Backend, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, Buffer,
    BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, ColorTargetState,
    CommandEncoder, CompareFunction, ComputePassDescriptor, ComputePipeline,
    ComputePipelineDescriptor, DepthStencilState, Device, DeviceFeatures, FragmentState,
    MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, ResourceKind, RhiError, ShaderModuleDescriptor, ShaderSource,
    ShaderStages, VertexState,
};

type Res<T> = Result<T, Box<dyn Error>>;

/// The compiled shaders, written by `tools/shaders.py`.
static SHADERS: ShaderPackage = include!("shaders/package.rs");
/// The solver brings its own kernel: it does not use the renderer's shader library.
static KERNEL: &[u8] = include_bytes!("shaders/compiled/demo.ripple.spv");

/// As in `demo/heights.slang`.
const GRID: u32 = 64;
const STATE_BYTES: u64 = 64 * 64 * 8;
const SIZE: u32 = 256;

const fn storage(binding: u32, visibility: ShaderStages, read_only: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    }
}

// ---- The solver: only `pragma_rhi`. ----

/// Two states and what steps from one to the other. Everything here is the solver's to destroy.
struct Solver {
    states: [Buffer; 2],
    /// `groups[i]` reads state `i` and writes the other.
    groups: [BindGroup; 2],
    pipeline: ComputePipeline,
    /// The index of the newest state.
    current: usize,
}

impl Solver {
    /// What it needs of the device, for the engine to join with the renderer's needs.
    fn requirements() -> DeviceRequirements {
        let mut limits = DeviceRequirements::minimum().limits;
        limits.max_storage_buffer_binding_size = STATE_BYTES;
        DeviceRequirements::new(limits, DeviceFeatures::empty())
    }

    fn new(device: &mut Device) -> Result<Self, RhiError> {
        let label = Some("ripple solver");
        let words: Vec<u32> = KERNEL
            .as_chunks()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect();
        let module = device.create_shader_module(&ShaderModuleDescriptor {
            label,
            source: ShaderSource::SpirV(&words),
        })?;
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label,
            entries: &[
                storage(0, ShaderStages::COMPUTE, true),
                storage(1, ShaderStages::COMPUTE, false),
            ],
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label,
            bind_group_layouts: &[layout],
        })?;
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label,
            layout: pipeline_layout,
            module,
            entry_point: Some("step"),
        })?;
        device.destroy_shader_module(module)?;

        // A drop off the middle, at rest.
        let drop: Vec<u8> = (0..GRID * GRID)
            .flat_map(|i| {
                let at = |n: u32, middle: f32| (n as f32 - middle) / 5.0;
                let (x, y) = (at(i % GRID, 24.0), at(i / GRID, 36.0));
                [0.6 * (-x * x - y * y).exp(), 0.0]
            })
            .flat_map(f32::to_le_bytes)
            .collect();
        let mut state = || {
            let buffer = device.create_buffer(&BufferDescriptor {
                label,
                size: STATE_BYTES,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            })?;
            device.write_buffer(buffer, 0, &drop)?;
            Ok::<_, RhiError>(buffer)
        };
        let states = [state()?, state()?];
        let [a, b] = states;
        let mut group = |from, to| {
            let entry = |binding, buffer| BindGroupEntry {
                binding,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer,
                    offset: 0,
                    size: None,
                }),
            };
            device.create_bind_group(
                layout,
                &BindGroupDescriptor {
                    label,
                    entries: &[entry(0, from), entry(1, to)],
                },
            )
        };
        Ok(Self {
            states,
            groups: [group(a, b)?, group(b, a)?],
            pipeline,
            current: 0,
        })
    }

    /// Submits one step. Whatever is submitted later, the renderer's frame too, sees it done.
    fn step(&mut self, device: &mut Device) -> Result<(), RhiError> {
        let label = Some("ripple step");
        let mut encoder = CommandEncoder::new(label);
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label });
        let [a, b] = self.groups;
        pass.set_pipeline(self.pipeline);
        pass.set_bind_group(0, if self.current == 0 { a } else { b }, &[]);
        pass.dispatch_workgroups(GRID / 8, GRID / 8, 1);
        pass.end();
        device.submit([encoder.finish()])?;
        self.current = 1 - self.current;
        Ok(())
    }

    /// The previous and the current state.
    const fn states(&self) -> [Buffer; 2] {
        let [a, b] = self.states;
        if self.current == 0 { [b, a] } else { [a, b] }
    }

    /// Destroys the states. (A solver that comes and goes would destroy its pipeline too.)
    fn destroy(self, device: &mut Device) -> Result<(), RhiError> {
        for group in self.groups {
            device.destroy_bind_group(group)?;
        }
        for state in self.states {
            device.destroy_buffer(state)?;
        }
        Ok(())
    }
}

// ---- The feature: only the renderer's public API. ----

/// The command of the feature: what to draw from now on.
#[derive(Clone, Copy)]
enum Heights {
    /// Between two states, owned by somebody else and only read here.
    States { states: [Buffer; 2], alpha: f32 },
    /// There is no solver.
    Analytic,
}

#[derive(Clone, Copy)]
struct Ready {
    layout: BindGroupLayout,
    startup: RenderPipeline,
    pipeline: RenderPipeline,
    uniform: Buffer,
    /// Bound where a solver's states would be. The shader does not read it then.
    nothing: Buffer,
}

struct HeightSurface {
    heights: Heights,
    ready: Option<Ready>,
}

impl RenderFeature for HeightSurface {
    fn name(&self) -> &'static str {
        "height surface"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        // Handles of a lost device are worthless: analytic until the solver is back.
        self.heights = Heights::Analytic;
        cx.shaders().add_package(&SHADERS)?;
        let module = cx.shader_module("demo::surface")?;
        let view = cx.layouts().view;
        let label = Some("height surface");
        let (device, cache) = cx.pipeline_parts();
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label,
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                },
                storage(1, ShaderStages::VERTEX, true),
                storage(2, ShaderStages::VERTEX, true),
            ],
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label,
            bind_group_layouts: &[view, layout],
        })?;
        let startup = cache.startup(
            device,
            "demo::surface",
            &RenderPipelineDescriptor {
                label,
                layout: pipeline_layout,
                vertex: VertexState {
                    module,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: SCENE_DEPTH_FORMAT,
                    depth_write_enabled: true,
                    depth_compare: CompareFunction::GreaterEqual,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs"),
                    targets: &[Some(ColorTargetState::from(SCENE_COLOR_FORMAT))],
                }),
            },
        )?;
        let mut buffer = |size, usage| {
            device.create_buffer(&BufferDescriptor {
                label,
                size,
                usage: usage | BufferUsages::COPY_DST,
            })
        };
        self.ready = Some(Ready {
            layout,
            startup,
            pipeline: startup,
            uniform: buffer(32, BufferUsages::UNIFORM)?,
            nothing: buffer(16, BufferUsages::STORAGE)?,
        });
        cx.release_shader_module(module)
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        if let Some(heights) = cx.commands::<Heights>().last() {
            self.heights = heights;
        }
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let Some(ready) = &mut self.ready else {
            return Ok(());
        };
        ready.pipeline = cx.current_pipeline(ready.startup);
        // The example has one view; a feature for many keeps one uniform for each.
        let Some(origin) = cx.views().first().map(ViewDesc::origin) else {
            return Ok(());
        };
        let corner = (DVec3::new(-2.0, 0.0, -2.0) - origin).as_vec3();
        let alpha = match self.heights {
            Heights::States { alpha, .. } => alpha,
            Heights::Analytic => -1.0,
        };
        let time = cx.input().time() as f32;
        let mut bytes = [0; 32];
        let values = [corner.x, corner.y, corner.z, 4.0, alpha, time];
        for (to, value) in bytes.as_chunks_mut().0.iter_mut().zip(values) {
            *to = value.to_le_bytes();
        }
        cx.device().write_buffer(ready.uniform, 0, &bytes)?;
        // What a capture can hold of the surface: where and when, not the solver's heights.
        cx.capture(&bytes);
        Ok(())
    }

    fn build(&self, graph: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        let Some(ready) = self.ready else {
            return Ok(());
        };
        let [previous, current] = match self.heights {
            Heights::States { states, .. } => states,
            Heights::Analytic => [ready.nothing; 2],
        };
        let whole = |buffer| {
            GraphBinding::ExternalBuffer(BufferBinding {
                buffer,
                offset: 0,
                size: None,
            })
        };
        let color = graph.slot::<SceneColor>()?;
        let depth = graph.slot::<SceneDepth>()?;
        let mut pass = graph.raster_pass("height surface");
        let group = pass.bind_group(
            ready.layout,
            &[
                (0, whole(ready.uniform)),
                (1, whole(previous)),
                (2, whole(current)),
            ],
        );
        let color = pass.write_color(color, ColorLoad::Load);
        let depth = pass.write_depth(depth, DepthLoad::Load);
        pass.record(move |ctx, rp| {
            let (view, offset) = ctx.view_bind_group();
            rp.set_pipeline(ready.pipeline);
            rp.set_bind_group(0, view, &[offset]);
            rp.set_bind_group(1, ctx.bind_group(group)?, &[]);
            rp.draw(0..(GRID - 1) * (GRID - 1) * 6, 0..1);
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        graph.set_slot::<SceneDepth>(depth);
        Ok(())
    }
}

// ---- The engine: knows both. ----

struct Engine {
    adapter: Adapter,
    needs: DeviceRequirements,
    renderer: Renderer,
    solver: Option<Solver>,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

impl Engine {
    fn new((gpu, adapter): (&Choice, &Adapter), workers: usize) -> Res<Self> {
        let (desc, budget) = (RendererDescriptor::default(), BindingBudget::default());
        let needs =
            DeviceRequirements::renderer(adapter, &desc, budget)?.and(&Solver::requirements());
        let features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene3d::new()),
            Box::new(HeightSurface {
                heights: Heights::Analytic,
                ready: None,
            }),
        ];
        let device = needs.request(adapter, &desc)?;
        let mut renderer = Renderer::from_device(device, &desc, features, budget)?;
        renderer.apply_settings(gpu.settings())?;
        let surface = renderer.add_offscreen_surface(&SurfaceDesc {
            width: SIZE,
            height: SIZE,
            ..SurfaceDesc::default()
        })?;
        let mut commands = renderer.commands();
        let cube = commands.add_mesh(MeshData::cube(0.8)?);
        let material = commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.8, 0.3, 0.1),
            ..MaterialDesc::default()
        });
        let place = LargeTransform::from_translation(DVec3::new(0.7, 0.1, 0.2));
        let _ = commands.spawn_mesh(MeshInstance::new(cube, material, place));
        let _ = commands.spawn_camera(Camera {
            position: DVec3::new(0.0, 2.4, 3.6),
            rotation: Quat::from_rotation_x(-0.6),
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(surface))
        });
        renderer.apply(commands)?;
        Ok(Self {
            adapter: adapter.clone(),
            needs,
            renderer,
            solver: None,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers))?,
            input: FrameInput::fixed(0, 1.0 / 60.0),
        })
    }

    fn start_solver(&mut self) -> Res<()> {
        self.solver = Some(Solver::new(self.renderer.device_mut())?);
        Ok(())
    }

    /// Runs `steps` of the solver and tells the feature what to draw.
    fn simulate(&mut self, steps: u32, alpha: f32) -> Res<()> {
        let heights = advance(&mut self.renderer, self.solver.as_mut(), steps, alpha)?;
        let mut commands = self.renderer.commands();
        commands.push(heights);
        self.renderer.apply(commands)?;
        Ok(())
    }

    fn stop_solver(&mut self) -> Res<()> {
        if let Some(solver) = self.solver.take() {
            for state in solver.states {
                self.renderer.release_external_buffer(state);
            }
            solver.destroy(self.renderer.device_mut())?;
        }
        Ok(())
    }

    /// The frame's capture hash and picture.
    fn frame(&mut self) -> Res<(u64, Vec<u8>)> {
        let report = self.renderer.render(&self.pool, &self.input)?;
        self.input = self.input.next(1.0 / 60.0);
        if !report.presented() || !report.warnings.is_empty() {
            return Err(format!("{:?}: {:?}", report.outcome, report.warnings).into());
        }
        let pixels = self.renderer.read_surface(self.surface)?;
        Ok((report.capture_hash, pixels))
    }

    /// The renderer first, on a device with the needs of both; then the solver.
    fn recover(&mut self) -> Res<()> {
        self.solver = None; // Its handles died with the device.
        let desc = RendererDescriptor::default();
        let device = self.needs.request(&self.adapter, &desc)?;
        self.renderer.recover_with_device(device)?;
        Ok(())
    }
}

/// One simulation tick, live and in a replay.
fn advance(
    renderer: &mut Renderer,
    solver: Option<&mut Solver>,
    steps: u32,
    alpha: f32,
) -> Result<Heights, RenderError> {
    let Some(solver) = solver else {
        return Ok(Heights::Analytic);
    };
    for _ in 0..steps {
        solver.step(renderer.device_mut())?;
    }
    Ok(Heights::States {
        states: solver.states(),
        alpha,
    })
}

type Pictures = Vec<(&'static str, Vec<u8>)>;

/// The surface's life with one solver, from its first step.
fn moving(engine: &mut Engine, pixels: bool) -> Res<Pictures> {
    engine.simulate(1, 1.0)?;
    let first = engine.frame()?.1;
    engine.simulate(1, 0.0)?;
    let again = engine.frame()?.1;
    expect(
        first == again,
        "the end of a step is not the start of the next",
    )?;
    engine.simulate(0, 0.5)?;
    let between = engine.frame()?.1;
    engine.simulate(12, 1.0)?;
    let later = engine.frame()?.1;
    if pixels {
        expect(differing(&first, &between) > 100, "no interpolation")?;
        expect(
            differing(&first, &later) > 2_000,
            "the surface does not move",
        )?;
    }
    // The solver stalls: nothing new is submitted or said, and the last surface stays.
    expect(engine.frame()?.1 == later, "the last surface is gone")?;
    Ok(vec![
        ("ripple_1", first),
        ("ripple_1h", between),
        ("ripple_14", later),
    ])
}

fn differing(a: &[u8], b: &[u8]) -> usize {
    a.chunks(4).zip(b.chunks(4)).filter(|(a, b)| a != b).count()
}

fn expect(holds: bool, or: &str) -> Res<()> {
    if holds { Ok(()) } else { Err(or.into()) }
}

fn life(adapter: (&Choice, &Adapter), workers: usize) -> Res<Pictures> {
    let pixels = adapter.1.info().backend != Backend::Null; // Null executes no draws.
    let mut engine = Engine::new(adapter, workers)?;
    engine.simulate(0, 0.0)?;
    let analytic = engine.frame()?.1;
    for _ in 0..4 {
        engine.frame()?; // The renderer has made what every frame in flight needs.
    }
    let buffers = engine.renderer.device().live(ResourceKind::Buffer);

    engine.start_solver()?;
    let mut pictures = moving(&mut engine, pixels)?;
    let (_, moved) = pictures.first().cloned().ok_or("no picture")?;

    // The solver goes away, and with it exactly what it made.
    engine.stop_solver()?;
    engine.simulate(0, 0.0)?;
    let gone = engine.frame()?.1;
    if pixels {
        expect(
            differing(&gone, &moved) > 2_000,
            "still the solver's surface",
        )?;
    }
    let left = engine.renderer.device().live(ResourceKind::Buffer);
    expect(left == buffers, "the solver's buffers are still alive")?;

    // The device is lost while both use it. Either may be the first to see it.
    engine.start_solver()?;
    engine.simulate(3, 1.0)?;
    engine.frame()?;
    engine.renderer.simulate_device_loss();
    expect(
        engine.simulate(1, 1.0).is_err(),
        "the solver works on a lost device",
    )?;
    expect(engine.frame().is_err(), "a frame on a lost device")?;
    let epoch = engine.renderer.device_epoch();
    engine.recover()?;
    expect(engine.renderer.device_epoch() == epoch + 1, "no new epoch")?;
    pictures.push(("analytic", engine.frame()?.1));
    engine.start_solver()?;
    let second = moving(&mut engine, pixels)?;
    let same = pictures.iter().zip(&second).all(|(a, b)| a == b);
    expect(same, "other pictures after the loss")?;
    if pixels {
        expect(
            differing(&analytic, &moved) > 2_000,
            "analytic from the start",
        )?;
    }
    Ok(pictures)
}

/// Records steps as input, not the states, and steps another solver from them.
fn replay(adapter: (&Choice, &Adapter)) -> Res<()> {
    let mut live = Engine::new(adapter, 4)?;
    live.start_solver()?;
    live.renderer.start_recording();
    let mut last = Vec::new();
    for steps in [1, 2, 0, 3] {
        live.renderer.record_input(&[steps])?;
        live.simulate(steps.into(), 0.25)?;
        last = live.frame()?.1;
    }
    let bytes = live
        .renderer
        .finish_recording()
        .ok_or("no recording")?
        .write()?;
    let recording = FrameRecorder::read(&bytes)?;

    let mut other = Engine::new(adapter, 1)?;
    other.start_solver()?;
    let Engine {
        renderer,
        solver,
        pool,
        surface,
        ..
    } = &mut other;
    recording.replay(renderer, pool, |renderer, frame| {
        for event in &frame.events {
            if let ReplayEvent::Payload(steps) = event
                && let [steps] = steps[..]
            {
                let heights = advance(renderer, solver.as_mut(), steps.into(), 0.25)?;
                let mut commands = renderer.commands();
                commands.push(heights);
                renderer.apply(commands)?;
            }
        }
        Ok(())
    })?;
    expect(
        renderer.read_surface(*surface)? == last,
        "the replay shows something else",
    )
}

fn sample(gpu: &Choice, out: Option<PathBuf>) -> Res<()> {
    let (_instance, adapter) = gpu.open()?;
    println!("{}", gpu.describe(&adapter));
    let pictures = life((gpu, &adapter), 4)?;
    expect(
        life((gpu, &adapter), 1)? == pictures,
        "1 and 4 workers differ",
    )?;
    println!("solver, stall, removal, device loss: as expected on 1 and 4 workers");
    replay((gpu, &adapter))?;
    println!("replay with a solver stepped from recorded input: identical");
    if let Some(out) = out {
        std::fs::create_dir_all(&out)?;
        for (name, pixels) in &pictures {
            let mut file = format!("P6\n{SIZE} {SIZE}\n255\n").into_bytes();
            file.extend(pixels.chunks(4).flat_map(|p| p.iter().take(3)));
            std::fs::write(out.join(format!("{name}.ppm")), file)?;
        }
    }
    Ok(())
}

fn options() -> Res<(Choice, Option<PathBuf>)> {
    let (mut gpu, mut out) = (Choice::new("null"), None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if gpu.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "--out" => out = Some(args.next().ok_or("--out needs a directory")?.into()),
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    Ok((gpu, out))
}

fn main() -> ExitCode {
    match options().and_then(|(gpu, out)| sample(&gpu, out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shared_device: {error}");
            ExitCode::FAILURE
        }
    }
}
