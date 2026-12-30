//! A technique outside the renderer: a feature with its own Slang shaders, through the public API
//! only (`docs/shaders.md` explains the steps).
//!
//! The feature draws meshes as holograms over the 3D scene. Its shaders in `shaders/` import the
//! renderer's modules and one of their own, and were built by the renderer's tool:
//!
//! ```text
//! python tools/shaders.py build crates/pragma_renderer/examples/custom_shader/shaders
//! cargo run -p pragma_renderer --example custom_shader -- [--adapter null|any] [--out DIR]
//! ```
//!
//! It renders on one and on four workers and fails if a capture hash or a pixel differs, or if
//! the holograms or their scanlines (a variant) are not in the picture. `--out` writes the
//! pictures as PPM files.
// An example: arithmetic on small constants.
#![allow(clippy::arithmetic_side_effects)]

#[path = "../support/adapter.rs"]
mod adapter;

use std::error::Error;
use std::ops::Range;
use std::path::PathBuf;
use std::process::ExitCode;

use adapter::Choice;
use pragma_renderer::core::{
    ColorLoad, Criticality, DepthLoad, DrawState, ExtractContext, FrameInput, GpuMesh, InitContext,
    LargeTransform, LinearRgba, MaterialDesc, MeshData, PrepareContext, RenderError, RenderFeature,
    RenderGraphBuilder, RenderTarget, Renderer, RendererDescriptor, SCENE_COLOR_FORMAT,
    SCENE_DEPTH_FORMAT, SceneColor, SceneDepth, ShaderDef, ShaderPackage, SurfaceDesc, Tonemapping,
    ViewDesc, ViewIndex,
};
use pragma_renderer::d3::{Camera, DrawObject, MeshInstance, Scene3d, Scene3dCommands};
use pragma_renderer::pragma_math::{DVec3, Quat};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{
    Adapter, Backend, BindGroup, BindGroupDescriptor, BindGroupLayoutDescriptor, BlendComponent,
    BlendFactor, BlendOperation, BlendState, ColorTargetState, CompareFunction, DepthStencilState,
    FragmentState, MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, VertexState,
};

type Res<T> = Result<T, Box<dyn Error>>;

/// The compiled shaders, written by `tools/shaders.py`.
static SHADERS: ShaderPackage = include!("shaders/package.rs");

const SIZE: u32 = 256;

/// The command of the feature: draw this instance as a hologram in the next frames.
struct Show(MeshInstance);

/// A hologram and its place in the renderer's resident objects.
struct Hologram {
    instance: MeshInstance,
    object: DrawObject,
    /// The revision of the mesh that `object` was written with.
    mesh: Option<u64>,
}

/// What a pass needs of one hologram.
#[derive(Clone)]
struct Draw {
    view: ViewIndex,
    mesh: GpuMesh,
    instances: Range<u32>,
}

/// Additive holograms over the opaque scene.
struct Holograms {
    scanlines: bool,
    shown: Vec<Hologram>,
    /// For compact vertices and for wide ones: the size of a mesh decides which it has.
    startup: [Option<RenderPipeline>; 2],
    /// The pipelines of this frame: a reload may have replaced those of the start.
    pipelines: [Option<RenderPipeline>; 2],
    /// For the groups of the convention that the shader does not use: a draw needs all four.
    unused: Option<BindGroup>,
    draws: Vec<Draw>,
}

impl Holograms {
    const fn new(scanlines: bool) -> Self {
        Self {
            scanlines,
            shown: Vec::new(),
            startup: [None; 2],
            pipelines: [None; 2],
            unused: None,
            draws: Vec::new(),
        }
    }
}

impl RenderFeature for Holograms {
    fn name(&self) -> &'static str {
        "holograms"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        // The renderer's own modules are there; those of the 3D path come with its package.
        cx.shaders().add_package(&pragma_renderer::d3::SHADERS)?;
        cx.shaders().add_package(&SHADERS)?;
        let defs: &[_] = if self.scanlines {
            &[("SCANLINES", ShaderDef::Bool(true))]
        } else {
            &[]
        };
        let module = cx.shader_module_with("game::hologram", defs)?;
        let layouts = *cx.layouts();
        let (device, cache) = cx.pipeline_parts();
        // Groups 1 and 2 are the feature's own; this one needs neither.
        let empty = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("unused"),
            entries: &[],
        })?;
        self.unused = Some(device.create_bind_group(
            empty,
            &BindGroupDescriptor {
                label: Some("unused"),
                entries: &[],
            },
        )?);
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("holograms"),
            bind_group_layouts: &[layouts.view, empty, empty, layouts.draw],
        })?;
        let add = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        for (startup, compact) in self.startup.iter_mut().zip([true, false]) {
            *startup = Some(cache.startup_with(
                device,
                "game::hologram",
                defs,
                &RenderPipelineDescriptor {
                    label: Some("holograms"),
                    layout,
                    vertex: VertexState {
                        module,
                        entry_point: Some("vs"),
                        buffers: &[GpuMesh::layout_of(compact, false)],
                    },
                    primitive: PrimitiveState::default(),
                    depth_stencil: Some(DepthStencilState {
                        format: SCENE_DEPTH_FORMAT,
                        depth_write_enabled: false,
                        // Reversed-Z: nearer is greater.
                        depth_compare: CompareFunction::GreaterEqual,
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: MultisampleState::default(),
                    fragment: Some(FragmentState {
                        module,
                        entry_point: Some("fs"),
                        targets: &[Some(ColorTargetState {
                            blend: Some(BlendState {
                                color: add,
                                alpha: add,
                            }),
                            ..ColorTargetState::from(SCENE_COLOR_FORMAT)
                        })],
                    }),
                },
            )?);
        }
        // No more pipelines: the last user's release frees the module.
        cx.release_shader_module(module)
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        self.shown
            .extend(cx.commands::<Show>().map(|show| Hologram {
                instance: show.0,
                object: DrawObject::new(),
                mesh: None,
            }));
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.pipelines = self
            .startup
            .map(|startup| startup.map(|p| cx.current_pipeline(p)));
        self.draws.clear();
        for hologram in &mut self.shown {
            let Some(mesh) = cx.assets().mesh(hologram.instance.mesh).copied() else {
                continue; // Not uploaded yet.
            };
            // Once: neither a new frame nor a moving camera changes the object.
            if hologram.mesh != Some(mesh.revision) {
                hologram.object.update(cx, &hologram.instance, &mesh, 0)?;
                hologram.mesh = Some(mesh.revision);
            }
            let Some(listed) = hologram.object.listed() else {
                continue;
            };
            let bounds = hologram.instance.bounds(&mesh);
            for view in 0..cx.views().len() as u32 {
                let view = ViewIndex(view);
                // As the scene's own objects: only where it can be seen.
                if cx.sees(view, hologram.instance.frame, &bounds) {
                    let instances = cx.list_objects(view, &[listed])?;
                    self.draws.push(Draw {
                        view,
                        mesh,
                        instances,
                    });
                }
            }
        }
        Ok(())
    }

    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let ([Some(compact), Some(wide)], Some(unused)) = (self.pipelines, self.unused) else {
            return Ok(());
        };
        // The lists of one view work in that view alone.
        let index = view.index();
        let mine = self.draws.iter().filter(|draw| draw.view == index);
        let draws: Vec<Draw> = mine.cloned().collect();
        let color = graph.slot::<SceneColor>()?;
        let depth = graph.slot::<SceneDepth>()?;
        let mut pass = graph.raster_pass("holograms");
        let color = pass.write_color(color, ColorLoad::Load);
        let depth = pass.write_depth(depth, DepthLoad::Load);
        pass.record(move |ctx, rp| {
            let (group, offset) = ctx.view_bind_group();
            // Sets only what the draw before has not set: meshes share pages.
            let mut state = DrawState::new(ctx);
            state.bind_group(rp, 0, group, &[offset]);
            state.bind_group(rp, 1, unused, &[]);
            state.bind_group(rp, 2, unused, &[]);
            // One group for all draws: they find their objects by their first instance.
            state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
            for Draw {
                mesh, instances, ..
            } in &draws
            {
                state.pipeline(rp, if mesh.compact { compact } else { wide });
                state.vertex_buffer(rp, mesh.vertices, 0, None);
                state.index_buffer(rp, mesh.indices, mesh.index_format, 0, None);
                rp.draw_indexed(mesh.index_range(), mesh.base_vertex, instances.clone());
            }
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        graph.set_slot::<SceneDepth>(depth);
        Ok(())
    }
}

/// The capture hashes and the last picture. `scanlines` is `None` for the scene alone.
fn run(
    (gpu, adapter): (&Choice, &Adapter),
    workers: usize,
    scanlines: Option<bool>,
) -> Res<(Vec<u64>, Vec<u8>)> {
    let mut features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
    if let Some(scanlines) = scanlines {
        features.push(Box::new(Holograms::new(scanlines)));
    }
    let mut renderer = Renderer::new(adapter, &RendererDescriptor::default(), features)?;
    renderer.apply_settings(gpu.settings())?;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: SIZE,
        height: SIZE,
        ..SurfaceDesc::default()
    })?;
    let mut commands = renderer.commands();
    let cube = commands.add_mesh(MeshData::cube(1.0)?);
    // One with compact vertices and one with wide ones.
    let small = commands.add_mesh(MeshData::sphere(0.7, 32, 16)?);
    let large = commands.add_mesh(MeshData::sphere(1.0, 32, 16)?);
    let material = commands.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.05, 0.05, 0.06),
        ..MaterialDesc::default()
    });
    let at = |x, y, z| LargeTransform::from_translation(DVec3::new(x, y, z));
    let _ = commands.spawn_mesh(MeshInstance::new(cube, material, at(0.0, 0.0, 0.0)));
    if scanlines.is_some() {
        // One hologram stands partly behind the cube.
        for (object, mesh, x, z) in [(1, small, -0.9, -1.0), (2, large, 1.1, 0.3)] {
            let mut instance = MeshInstance::new(mesh, material, at(x, 0.1, z));
            instance.object = object;
            commands.push(Show(instance));
        }
    }
    let position = DVec3::new(0.0, 1.0, 4.0);
    let _ = commands.spawn_camera(Camera {
        position,
        rotation: Quat::from_rotation_x(-0.24),
        tonemapping: Tonemapping::None,
        ..Camera::new(RenderTarget::Surface(surface))
    });
    renderer.apply(commands)?;

    let pool = ThreadPool::new(PoolConfig::default().with_workers(workers))?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut hashes = Vec::new();
    for _ in 0..4 {
        let report = renderer.render(&pool, &input)?;
        if !report.presented() || !report.warnings.is_empty() {
            return Err(format!("frame {}: {:?}", hashes.len(), report.warnings).into());
        }
        hashes.push(report.capture_hash);
        input = input.next(1.0 / 60.0);
    }
    let pixels = renderer.read_surface(surface)?;
    Ok((hashes, pixels))
}

fn differing(a: &[u8], b: &[u8]) -> usize {
    a.chunks(4).zip(b.chunks(4)).filter(|(a, b)| a != b).count()
}

fn sample(gpu: &Choice, out: Option<PathBuf>) -> Res<()> {
    let (_instance, adapter) = gpu.open()?;
    let null = adapter.info().backend == Backend::Null;
    println!("{}", gpu.describe(&adapter));
    let (_, plain) = run((gpu, &adapter), 4, None)?;
    let mut pictures = vec![("scene", plain)];
    for (name, scanlines) in [("hologram", false), ("scanlines", true)] {
        let one = run((gpu, &adapter), 1, Some(scanlines))?;
        let many = run((gpu, &adapter), 4, Some(scanlines))?;
        if one != many {
            return Err(format!("{name}: 1 and 4 workers differ").into());
        }
        // The null backend executes no draws.
        for (other, pixels) in pictures.iter().filter(|_| !null) {
            let count = differing(pixels, &many.1);
            println!("{name}: {count} pixels differ from {other}");
            if count < 2_000 {
                return Err(format!("{name} looks like {other}").into());
            }
        }
        pictures.push((name, many.1));
    }
    if let Some(out) = out {
        std::fs::create_dir_all(&out)?;
        for (name, pixels) in &pictures {
            let mut file = format!("P6\n{SIZE} {SIZE}\n255\n").into_bytes();
            file.extend(pixels.chunks(4).flat_map(|p| p.iter().take(3)));
            std::fs::write(out.join(format!("{name}.ppm")), file)?;
        }
    }
    println!("captures and pixels: identical on 1 and 4 workers");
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
            eprintln!("custom_shader: {error}");
            ExitCode::FAILURE
        }
    }
}
