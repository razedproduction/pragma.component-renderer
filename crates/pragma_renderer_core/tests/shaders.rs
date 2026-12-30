//! The shader library, the vertex and instance indices the shaders get, and hot reload.
//! Tests that need the pinned `slangc` are ignored and named `slangc_…`:
//! `PRAGMA_SLANGC=<path> cargo test --all-features slangc_ -- --ignored`.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

#[path = "support/gpu.rs"]
mod gpu;

use pragma_renderer_core::pragma_rhi::{self as rhi, *};
use pragma_renderer_core::{RenderError, ShaderDef, ShaderError, ShaderLibrary, ShaderPackage};

/// The modules of `tests/shaders`.
static SHADERS: ShaderPackage = include!("shaders/package.rs");

const KEY: [(&str, ShaderDef); 2] = [
    ("SAMPLES", ShaderDef::Int(4)),
    ("SKIN", ShaderDef::Bool(true)),
];

fn null_device() -> Device {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    adapter
        .request_device(&DeviceDescriptor::default())
        .unwrap()
}

fn shader_error(result: Result<ShaderModule, RenderError>) -> ShaderError {
    match result {
        Err(RenderError::Shader(error)) => error,
        other => panic!("{other:?}"),
    }
}

#[test]
fn variants_are_a_fixed_list_found_by_their_definitions() {
    let mut library = ShaderLibrary::new();
    library.add_package(&SHADERS).unwrap();
    let mut device = null_device();
    // In any order of the definitions.
    let reversed = [KEY[1], KEY[0]];
    for defs in [&[][..], &KEY, &reversed] {
        assert!(library.has_variant("test::surface", defs));
        let made = library.create_module_with(&mut device, "test::surface", defs);
        device.destroy_shader_module(made.unwrap()).unwrap();
    }
    assert_eq!(
        library.dependencies("test::surface").collect::<Vec<_>>(),
        ["test::color", "test::surface"]
    );
    // The value counts, and its type.
    for defs in [
        &KEY[..1],
        &[("SAMPLES", ShaderDef::Int(8)), KEY[1]],
        &[KEY[0], ("SKIN", ShaderDef::Int(1))],
    ] {
        let made = library.create_module_with(&mut device, "test::surface", defs);
        assert!(matches!(
            shader_error(made),
            ShaderError::UnknownVariant { .. }
        ));
    }
    // A module without entry points has no SPIR-V.
    let made = library.create_module(&mut device, "test::color");
    assert!(matches!(
        shader_error(made),
        ShaderError::UnknownVariant { .. }
    ));
    let made = library.create_module(&mut device, "test::other");
    assert_eq!(
        shader_error(made),
        ShaderError::UnknownModule("test::other".to_owned())
    );
    let made = library.create_module_with(&mut device, "test::surface", &[KEY[0], KEY[0]]);
    assert!(matches!(made, Err(RenderError::Invalid { .. })));
    let made = library.create_module_with(&mut device, "test::surface", &[("A B", KEY[0].1)]);
    assert_eq!(
        shader_error(made),
        ShaderError::InvalidName("A B".to_owned())
    );
}

#[test]
fn spirv_from_other_sources_is_refused() {
    let mut library = ShaderLibrary::new();
    library.add_package(&SHADERS).unwrap();
    let mut device = null_device();
    // A newer text of an imported module, without the SPIR-V built from it.
    static NEWER: ShaderPackage = ShaderPackage::new(&[("test::color", "// changed")], &[]);
    library.add_package(&NEWER).unwrap();
    let made = library.create_module(&mut device, "test::surface");
    match shader_error(made) {
        ShaderError::Stale { root, module, .. } => {
            assert_eq!((&*root, &*module), ("test::surface", "test::color"));
        }
        other => panic!("{other}"),
    }

    // A package that imports a module nobody added.
    static ALONE: ShaderPackage = ShaderPackage::new(
        &[("game::a", "")],
        &[ShaderPackage::variant(
            "game::a",
            &[],
            &[("game::b", 1)],
            &[3, 2, 35, 7],
        )],
    );
    library.add_package(&ALONE).unwrap();
    assert_eq!(
        shader_error(library.create_module(&mut device, "game::a")),
        ShaderError::UnknownModule("game::b".to_owned())
    );

    // All or nothing: the good module of a bad package is not added.
    static BAD: ShaderPackage = ShaderPackage::new(
        &[("game::good", "")],
        &[ShaderPackage::variant("game::good", &[], &[], b"text")],
    );
    assert!(matches!(
        library.add_package(&BAD),
        Err(ShaderError::Rejected { .. })
    ));
    static PATH: ShaderPackage = ShaderPackage::new(&[("game::good", ""), ("../evil", "")], &[]);
    assert_eq!(
        library.add_package(&PATH),
        Err(ShaderError::InvalidName("../evil".to_owned()))
    );
    assert!(!library.contains("game::good"));
}

/// `SV_VulkanVertexID` and `SV_VulkanInstanceID` count from the draw's first vertex and
/// instance (RHI migration L-27); `SV_VertexID` and `SV_InstanceID` would start at 0.
#[test]
fn shader_indices_include_the_first_vertex_and_instance() {
    let mut library = ShaderLibrary::new();
    library.add_package(&SHADERS).unwrap();
    for adapter in gpu::gpu_adapters() {
        let mut device = adapter
            .request_device(&DeviceDescriptor::default())
            .unwrap();
        let module = library.create_module(&mut device, "test::ids").unwrap();
        let layout = device
            .create_pipeline_layout(&PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[],
            })
            .unwrap();
        let format = TextureFormat::Rgba8Unorm;
        let pipeline = device
            .create_render_pipeline(&RenderPipelineDescriptor {
                label: None,
                layout,
                vertex: VertexState {
                    module,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs"),
                    targets: &[Some(ColorTargetState::from(format))],
                }),
            })
            .unwrap();
        let size = Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        };
        let texture = device
            .create_texture(&TextureDescriptor {
                size,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                ..Default::default()
            })
            .unwrap();
        let view = device
            .create_texture_view(texture, &TextureViewDescriptor::default())
            .unwrap();
        let mut encoder = CommandEncoder::new(None);
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
        });
        pass.set_pipeline(pipeline);
        pass.draw(6..9, 5..6);
        pass.end();
        device.submit([encoder.finish()]).unwrap();
        let pixels = device
            .read_texture(TexelCopyTextureInfo::new(texture), size)
            .unwrap();
        for pixel in pixels.as_chunks::<4>().0 {
            assert_eq!(pixel, &[6, 5, 0, 255], "{:?}", adapter.info());
        }
    }
}

#[cfg(feature = "hot-reload")]
mod reload {
    use super::*;
    use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat};
    use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
    use pragma_renderer_core::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
    use pragma_renderer_core::{
        ColorLoad, FrameInput, FrameReport, InitContext, LinearRgba, PrepareContext, RenderFeature,
        RenderGraphBuilder, RenderTarget, RenderWarning, Renderer, RendererDescriptor,
        SCENE_COLOR_FORMAT, SceneColor, SlangCompiler, SurfaceDesc, SurfaceId, ViewDesc,
    };
    use std::time::{Duration, Instant};

    const GOOD: &str = "module test_color;\npublic float value() { return 0.8; }\n";
    const BROKEN: &str = "module test_color;\npublic float value() { return nothing; }\n";

    /// Fills the left half with the plain variant of `test::surface` and the right half with
    /// the other one.
    #[derive(Default)]
    struct Halves {
        surface: Option<SurfaceId>,
        startup: Vec<RenderPipeline>,
        /// A compute pipeline that depends on the same module, as each frame had it.
        step: Option<pragma_renderer_core::PipelineKey>,
        steps: std::sync::Arc<std::sync::Mutex<Vec<ComputePipeline>>>,
        current: Vec<RenderPipeline>,
    }

    struct Show(SurfaceId);

    impl RenderFeature for Halves {
        fn name(&self) -> &'static str {
            "halves"
        }
        fn criticality(&self) -> pragma_renderer_core::Criticality {
            pragma_renderer_core::Criticality::Essential
        }
        fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
            cx.shaders().add_package(&SHADERS)?;
            self.startup.clear();
            for defs in [&[][..], &KEY] {
                let module = cx.shader_module_with("test::surface", defs)?;
                let (device, cache) = cx.pipeline_parts();
                let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                    label: None,
                    bind_group_layouts: &[],
                })?;
                let targets = [Some(ColorTargetState::from(SCENE_COLOR_FORMAT))];
                let desc = RenderPipelineDescriptor {
                    label: None,
                    layout,
                    vertex: VertexState {
                        module,
                        entry_point: Some("vs"),
                        buffers: &[],
                    },
                    primitive: PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: MultisampleState::default(),
                    fragment: Some(FragmentState {
                        module,
                        entry_point: Some("fs"),
                        targets: &targets,
                    }),
                };
                self.startup
                    .push(cache.startup_with(device, "test::surface", defs, &desc)?);
            }
            let (device, cache) = cx.pipeline_parts();
            let group = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries: &[BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                }],
            })?;
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[group],
            })?;
            let step = cache.register_compute("test::steps", &[], layout, Some("fill"))?;
            self.step = Some(step);
            Ok(())
        }
        fn extract(
            &mut self,
            cx: &mut pragma_renderer_core::ExtractContext<'_>,
        ) -> Result<(), RenderError> {
            if let Some(Show(surface)) = cx.commands::<Show>().last() {
                self.surface = Some(surface);
            }
            Ok(())
        }
        fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
            self.current = self
                .startup
                .iter()
                .map(|&p| cx.current_pipeline(p))
                .collect();
            if let Some(key) = self.step {
                let [step] = cx.require_compute_pipelines([key])?;
                self.steps.lock().unwrap().push(step);
            }
            if let Some(surface) = self.surface {
                cx.add_view(ViewDesc::new(
                    RenderTarget::Surface(surface),
                    DVec3::ZERO,
                    Quat::IDENTITY,
                    Mat4::perspective_infinite_reverse_rh(1.0, 1.0, 0.1),
                ));
            }
            Ok(())
        }
        fn build(&self, graph: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
            let color = graph.slot::<SceneColor>()?;
            let mut pass = graph.raster_pass("halves");
            let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::BLACK));
            let pipelines = self.current.clone();
            pass.record(move |_, rp| {
                for (x, &pipeline) in [0, 4].into_iter().zip(&pipelines) {
                    rp.set_pipeline(pipeline);
                    rp.set_scissor_rect(x, 0, 4, 8);
                    rp.draw(0..3, 0..1);
                }
                Ok(())
            });
            graph.set_slot::<SceneColor>(color);
            Ok(())
        }
    }

    struct World {
        renderer: Renderer,
        surface: SurfaceId,
        pool: ThreadPool,
        executor: Executor,
        input: FrameInput,
        steps: std::sync::Arc<std::sync::Mutex<Vec<ComputePipeline>>>,
    }

    impl World {
        fn new(adapter: &Adapter) -> Self {
            let halves = Halves::default();
            let steps = halves.steps.clone();
            let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(halves)];
            let desc = RendererDescriptor::default();
            let mut renderer = Renderer::new(adapter, &desc, features).unwrap();
            let surface = renderer
                .add_offscreen_surface(&SurfaceDesc {
                    width: 8,
                    height: 8,
                    ..SurfaceDesc::default()
                })
                .unwrap();
            let mut commands = renderer.commands();
            commands.push(Show(surface));
            renderer.apply(commands).unwrap();
            let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
            let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
            Self {
                renderer,
                surface,
                pool,
                executor,
                input: FrameInput::fixed(0, 1.0 / 60.0),
                steps,
            }
        }

        fn frame(&mut self) -> FrameReport {
            let report = self.renderer.render(&self.pool, &self.input).unwrap();
            self.input = self.input.next(1.0 / 60.0);
            assert!(report.presented());
            report
        }

        /// The red channel of the left and the right half.
        fn pixels(&mut self) -> [u8; 2] {
            let pixels = self.renderer.read_surface(self.surface).unwrap();
            let row = &pixels[..8 * 4];
            assert!(
                row[..16]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[..] == row[..4])
            );
            assert!(
                row[16..]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[..] == row[16..20])
            );
            [row[0], row[16]]
        }

        fn reload(&mut self, compiler: &SlangCompiler, source: &str) -> Result<(), RenderError> {
            self.renderer
                .reload_shader_module(compiler, "test::color", source, &self.executor)
        }

        /// Renders until the reload ends; returns the error of a failed one. Every frame on the
        /// way must show both halves of the same version.
        fn finish(&mut self) -> Option<RenderError> {
            let before = self.pixels();
            let start = Instant::now();
            loop {
                let report = self.frame();
                let now = self.pixels();
                if let Some(error) = report.warnings.iter().find_map(|w| match w {
                    RenderWarning::PipelineFailed { error } => Some(error.clone()),
                    _ => None,
                }) {
                    assert_eq!(now, before);
                    return Some(error);
                }
                let keys: Vec<_> = self.renderer.pipeline_keys().collect();
                let compiled = report.counters.pipeline_compiles > 0;
                if compiled && self.renderer.prewarm_progress(&keys).pending == 0 {
                    return None;
                }
                if !compiled {
                    assert!(now == before || now[0] != before[0] && now[1] != before[1]);
                }
                assert!(start.elapsed() < Duration::from_secs(60), "no completion");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// Files that stand in for the compiler: no `slangc` is needed to test how one fails.
    #[cfg(unix)]
    #[test]
    fn a_compiler_that_disappears_or_fails_keeps_the_working_version() {
        use std::os::unix::fs::PermissionsExt;
        let directory = std::env::temp_dir().join(format!("pragma-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("slangc");
        let script = |version: &str| {
            let text = format!(
                "#!/bin/sh\nif [ \"$1\" = -v ]; then echo {version}; exit 0; fi\n\
                 echo \"$PWD/test/color.slang:2:31: error: made up\" >&2\nexit 1\n"
            );
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        script("2020.1");
        assert!(matches!(
            SlangCompiler::new(&path),
            Err(ShaderError::CompilerVersion { found, .. }) if found == "2020.1"
        ));

        script(pragma_renderer_core::SLANG_VERSION);
        let compiler = SlangCompiler::new(&path).unwrap();
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let mut world = World::new(&adapter);
        world.frame();
        let unknown =
            world
                .renderer
                .reload_shader_module(&compiler, "test::other", GOOD, &world.executor);
        assert_eq!(
            unknown,
            Err(ShaderError::UnknownModule("test::other".to_owned()).into())
        );
        // The refusal is also in the next report.
        assert!(!world.frame().warnings.is_empty());

        world.reload(&compiler, GOOD).unwrap();
        // One at a time.
        assert!(world.reload(&compiler, GOOD).is_err());
        assert!(matches!(
            world.finish(),
            Some(RenderError::Invalid { .. } | RenderError::Shader(_))
        ));
        world.renderer.wait_idle().unwrap();
        let mut world = World::new(&adapter);
        world.frame();
        world.reload(&compiler, GOOD).unwrap();
        match world.finish() {
            Some(RenderError::Shader(ShaderError::Compile { diagnostics, .. })) => {
                assert_eq!(diagnostics, "test/color.slang:2:31: error: made up\n");
            }
            other => panic!("{other:?}"),
        }

        std::fs::remove_dir_all(&directory).unwrap();
        world.reload(&compiler, GOOD).unwrap();
        match world.finish() {
            Some(RenderError::Shader(ShaderError::CompilerMissing { .. })) => {}
            other => panic!("{other:?}"),
        }
        let old = world.renderer.shaders().source("test::color").unwrap();
        assert!(old.contains("return 0.1"));
        assert!(world.frame().warnings.is_empty());
    }

    #[test]
    #[ignore = "needs the pinned slangc in PRAGMA_SLANGC"]
    fn slangc_reload_keeps_the_old_version_until_every_dependent_is_new() {
        let path = std::env::var_os("PRAGMA_SLANGC").expect("PRAGMA_SLANGC");
        let compiler = SlangCompiler::new(path).unwrap();
        let mut adapters = gpu::gpu_adapters();
        adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
        for adapter in adapters {
            let gpu = adapter.info().backend != Backend::Null;
            let mut world = World::new(&adapter);
            world.frame();
            let old = world.pixels();

            // A broken source: the location is the module's, the picture stays.
            world.reload(&compiler, BROKEN).unwrap();
            match world.finish() {
                Some(RenderError::Shader(ShaderError::Compile { diagnostics, .. })) => {
                    assert!(diagnostics.contains("test/color.slang:2"), "{diagnostics}");
                    assert!(diagnostics.contains("nothing"), "{diagnostics}");
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(world.pixels(), old);
            let live = world.renderer.device().live(ResourceKind::ComputePipeline);

            // A fixed one: both variants change, in the same frame.
            world.renderer.start_recording();
            world.reload(&compiler, GOOD).unwrap();
            assert_eq!(world.finish(), None);
            world.frame();
            let recording = world.renderer.finish_recording().unwrap();
            let new = world.pixels();
            {
                // The compute pipeline is another one from that frame on, and the old one is gone.
                let mut steps = world.steps.lock().unwrap().clone();
                steps.dedup();
                assert_eq!(steps.len(), 2, "{steps:?}");
                let device = world.renderer.device();
                assert_eq!(device.live(ResourceKind::ComputePipeline), live);
            }
            if gpu {
                assert!(new[0] != old[0] && new[1] != old[1], "{old:?} {new:?}");
                assert_eq!(new[0], new[1]);
            }
            assert_eq!(world.renderer.shaders().source("test::color"), Some(GOOD));

            // The same reload in a replay: the pipelines arrive in the recorded frame.
            let mut other = World::new(&adapter);
            other.frame();
            let executor = other.executor.clone();
            recording
                .replay(&mut other.renderer, &other.pool, |renderer, frame| {
                    for event in &frame.events {
                        if let pragma_renderer_core::ReplayEvent::Shader(name, source) = event {
                            renderer.reload_shader_module(&compiler, name, source, &executor)?;
                        }
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!(other.pixels(), new);

            // A new device gets the reloaded version, not the package's.
            world.renderer.simulate_device_loss();
            world.renderer.recover(&adapter).unwrap();
            assert_eq!(world.renderer.shaders().source("test::color"), Some(GOOD));
            world.frame();
            assert_eq!(world.pixels(), new);
        }
    }
}
