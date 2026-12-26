//! Long runs that create and drop things, on every adapter there is: what lives on the device
//! and the memory of the process stay bounded, and a lost device comes back with the same
//! picture. lavapipe keeps device memory in the process, so there the memory covers both.
#![cfg(all(feature = "2d", feature = "3d"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    FrameInput, FrameReport, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc,
    MaterialId, MeshData, MeshId, RenderFeature, RenderTarget, RenderTextureDesc, Renderer,
    RendererDescriptor, SurfaceDesc, SurfaceId, TextureId, Tonemapping,
};
use pragma_renderer::d2::UiRenderer;
use pragma_renderer::d3::{
    Camera, DebugLines, DirectionalLight, Light, MeshInstance, MeshInstanceId, Scene3d,
    Scene3dCommands, SelectionOutline,
};
use pragma_renderer::pragma_math::DVec3;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};
use rhi::ResourceKind;

const KINDS: [ResourceKind; 10] = [
    ResourceKind::Buffer,
    ResourceKind::Texture,
    ResourceKind::TextureView,
    ResourceKind::Sampler,
    ResourceKind::ShaderModule,
    ResourceKind::BindGroupLayout,
    ResourceKind::BindGroup,
    ResourceKind::PipelineLayout,
    ResourceKind::RenderPipeline,
    ResourceKind::ComputePipeline,
];

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

fn features() -> Vec<Box<dyn RenderFeature>> {
    vec![
        Box::new(Scene3d::new()),
        Box::new(SelectionOutline::new()),
        Box::new(DebugLines::new()),
        Box::new(UiRenderer::new()),
    ]
}

/// The resident memory of this process, where the system tells.
fn resident() -> Option<u64> {
    let pages = std::fs::read_to_string("/proc/self/statm").ok()?;
    pages
        .split(' ')
        .nth(1)?
        .parse::<u64>()
        .ok()?
        .checked_mul(4096)
}

/// Device memory in use, where the provider tells (native does since S11, Null never).
fn device_memory(renderer: &Renderer) -> Option<u64> {
    renderer.device().memory_report().map(|m| m.allocated)
}

struct Content {
    mesh: MeshId,
    texture: TextureId,
    target: TextureId,
    material: MaterialId,
    instance: MeshInstanceId,
}

struct World {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    content: Option<Content>,
}

impl World {
    fn new(adapter: &Adapter) -> Self {
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features()).unwrap();
        let desc = SurfaceDesc {
            width: 64,
            height: 48,
            ..SurfaceDesc::default()
        };
        let surface = renderer.add_offscreen_surface(&desc).unwrap();
        let mut commands = renderer.commands();
        let _ = commands.spawn_camera(Camera {
            position: DVec3::new(0.0, 0.0, 3.0),
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(surface))
        });
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            content: None,
        }
    }

    /// Replaces everything that is drawn. `step` changes the sizes and the colors.
    fn replace(&mut self, step: u32) {
        let mut commands = self.renderer.commands();
        if let Some(old) = self.content.take() {
            commands.despawn_mesh(old.instance);
            commands.remove_material(old.material);
            commands.remove_texture(old.texture);
            commands.remove_texture(old.target);
            commands.remove_mesh(old.mesh);
        }
        let size = 16 << (step % 4);
        let texels = [90, 160, (step % 251) as u8, 255].repeat((size * size) as usize);
        let mesh = commands.add_mesh(MeshData::sphere(1.0, 8 + step % 9, 6).unwrap());
        let texture = commands
            .add_texture(ImageData::new(ImageFormat::Rgba8UnormSrgb, size, size, texels).unwrap());
        let target = commands.add_render_texture(RenderTextureDesc::new(size, size));
        let material = commands.add_material(MaterialDesc {
            base_color_texture: Some(texture),
            emissive: LinearRgba::rgb(4000.0, 3000.0, 2000.0),
            ..MaterialDesc::default()
        });
        let instance =
            commands.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
        self.renderer.apply(commands).unwrap();
        self.content = Some(Content {
            mesh,
            texture,
            target,
            material,
            instance,
        });
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented());
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(report.counters.instances, u32::from(self.content.is_some()));
        report
    }

    /// What lives on the device, without the staging chunks of the upload belt: their number
    /// depends on which submissions are still running.
    fn live(&self) -> [usize; 10] {
        let device = self.renderer.device();
        KINDS.map(|kind| match kind {
            ResourceKind::Buffer => device.live(kind) - device.upload_stats().chunks,
            _ => device.live(kind),
        })
    }

    fn pixels(&mut self) -> Vec<u8> {
        self.renderer.read_surface(self.surface).unwrap()
    }
}

/// The memory is that of the process, so one test at a time.
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Memory may grow by a tenth and 16 MiB between the two halves of a run: allocators keep some.
fn assert_bounded(what: &str, middle: Option<u64>, end: Option<u64>) {
    if let (Some(middle), Some(end)) = (middle, end) {
        println!("{what}: {} KiB, then {} KiB", middle >> 10, end >> 10);
        assert!(end <= middle + middle / 10 + (16 << 20), "{what} grows");
    }
}

#[test]
fn replacing_the_content_in_every_frame_leaks_nothing() {
    let _turn = alone();
    for adapter in adapters() {
        let mut world = World::new(&adapter);
        let (mut most, mut middle, mut device) = ([0; 10], None, None);
        // The first half shows how much is alive at once. A pool may still
        // grow by a buffer or two later (seen on a GTX 650); a leak goes past that at once.
        for step in 0..1200 {
            world.replace(step);
            world.frame();
            let live = world.live();
            if step < 600 {
                most = std::array::from_fn(|i| most[i].max(live[i]));
                middle = resident();
                device = device.max(device_memory(&world.renderer));
            } else {
                assert!(
                    (0..10).all(|i| live[i] <= most[i] + 2),
                    "{live:?} over {most:?}"
                );
            }
        }
        println!("at most {most:?} of {KINDS:?}");
        assert_bounded("replacing content", middle, resident());
        assert_bounded("device memory", device, device_memory(&world.renderer));
    }
}

#[test]
fn creating_and_dropping_renderers_leaks_nothing() {
    let _turn = alone();
    for adapter in adapters() {
        let mut first = None;
        let mut middle = None;
        for step in 0..24 {
            let mut world = World::new(&adapter);
            world.replace(step % 4);
            world.frame();
            let live = world.live();
            assert_eq!(*first.get_or_insert(live), live);
            if step == 11 {
                drop(world);
                middle = resident();
            }
        }
        assert_bounded("dropping renderers", middle, resident());
    }
}

/// Every kind of object has ids of its own: those of removed lights and cameras do not come back as
/// ids of mesh instances that are still there.
#[test]
fn removed_lights_and_cameras_leave_the_objects_alone() {
    let _turn = alone();
    let adapter = &Instance::new(&InstanceDescriptor::null()).adapters()[0];
    let mut world = World::new(adapter);
    let mut commands = world.renderer.commands();
    let mesh = commands.add_mesh(MeshData::cube(1.0).unwrap());
    let material = commands.add_material(MaterialDesc::default());
    let cube = MeshInstance::new(mesh, material, LargeTransform::IDENTITY);
    let mut lights = [0; 4].map(|_| {
        let _ = commands.spawn_mesh(cube);
        commands.spawn_light(Light::Directional(DirectionalLight::default()))
    });
    let hidden = Camera {
        active: false,
        tonemapping: Tonemapping::None,
        ..Camera::new(RenderTarget::Surface(world.surface))
    };
    let mut camera = commands.spawn_camera(hidden);
    world.renderer.apply(commands).unwrap();
    for round in 1..5 {
        let mut commands = world.renderer.commands();
        for light in &mut lights {
            commands.despawn_light(*light);
            *light = commands.spawn_light(Light::Directional(DirectionalLight::default()));
        }
        commands.despawn_camera(camera);
        camera = commands.spawn_camera(hidden);
        world.renderer.apply(commands).unwrap();
        world.renderer.render(&world.pool, &world.input).unwrap();
        // Ids that were free by now.
        let mut commands = world.renderer.commands();
        for _ in 0..3 {
            let _ = commands.spawn_mesh(cube);
        }
        world.renderer.apply(commands).unwrap();
        let report = world.renderer.render(&world.pool, &world.input).unwrap();
        assert_eq!(report.counters.instances, 4 + 3 * round);
    }
}

#[test]
fn a_lost_device_comes_back_with_the_same_picture() {
    let _turn = alone();
    for adapter in adapters() {
        let mut world = World::new(&adapter);
        world.replace(1);
        world.frame();
        let (before, live) = (world.pixels(), world.live());
        if adapter.info().backend != Backend::Null {
            assert!(before.as_chunks::<4>().0.iter().any(|p| p[..3] != [0; 3]));
        }
        let mut middle = None;
        for round in 0..16 {
            world.renderer.simulate_device_loss();
            let lost = world.renderer.render(&world.pool, &world.input);
            assert!(lost.unwrap_err().is_device_lost());
            world.renderer.recover(&adapter).unwrap();
            world.frame();
            assert!(world.pixels() == before, "round {round}");
            assert_eq!(world.live(), live, "round {round}");
            if round == 7 {
                middle = resident();
            }
        }
        assert_bounded("losing devices", middle, resident());
    }
}

/// `PRAGMA_SLANGC=<path> cargo test --all-features slangc_ -- --ignored`.
#[cfg(feature = "hot-reload")]
#[test]
#[ignore = "needs the pinned slangc in PRAGMA_SLANGC"]
fn slangc_reloading_the_lit_shader_many_times_leaks_nothing() {
    let _turn = alone();
    use pragma_renderer::core::SlangCompiler;
    use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};

    const ROUNDS: u32 = 12;
    let compiler = SlangCompiler::new(std::env::var_os("PRAGMA_SLANGC").unwrap()).unwrap();
    for adapter in adapters() {
        let mut world = World::new(&adapter);
        let executor = Executor::new(&world.pool, AsyncConfig::default()).unwrap();
        world.replace(0);
        world.frame();
        let shipped = world
            .renderer
            .shaders()
            .source("pragma::lit")
            .unwrap()
            .to_owned();
        let end = "return color;";
        assert!(shipped.contains(end));
        let (mut live, mut middle, mut entries) = (None, None, None);
        let mut seen = std::collections::BTreeSet::from([world.pixels()]);
        for round in 1..=ROUNDS {
            let scale = 1.0 / f64::from(round + 1);
            let source = shipped.replace(end, &format!("return color * {scale:.4};"));
            world
                .renderer
                .reload_shader_module(&compiler, "pragma::lit", &source, &executor)
                .unwrap();
            let start = std::time::Instant::now();
            while world.renderer.shaders().source("pragma::lit") != Some(source.as_str()) {
                assert!(start.elapsed().as_secs() < 60, "round {round} does not end");
                world.frame();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            for _ in 0..4 {
                world.frame();
            }
            seen.insert(world.pixels());
            // One that outlives its module would stay in the RHI's cache.
            let cached = world.renderer.device().pipeline_cache_stats().entries;
            assert_eq!(*entries.get_or_insert(cached), cached, "round {round}");
            assert_eq!(
                *live.get_or_insert(world.live()),
                world.live(),
                "round {round}"
            );
            if round == ROUNDS / 2 {
                middle = resident();
            }
        }
        if adapter.info().backend != Backend::Null {
            assert_eq!(seen.len() as u32, ROUNDS + 1);
        }
        assert_bounded("reloading", middle, resident());
    }
}
