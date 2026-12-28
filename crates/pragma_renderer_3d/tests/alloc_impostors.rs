//! Impostors keep their memory: once their pictures are taken, a frame allocates as often however many objects are
//! drawn as pictures. A test of its own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use pragma_math::DVec3;
use pragma_renderer_3d::{
    Camera, DirectionalLight, Light, LodSettings, MeshInstance, Scene3d, Scene3dCommands,
    VisibleObjects,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, LargeTransform, MaterialDesc, MeshData, RenderSettings, RenderTarget, Renderer,
    RendererDescriptor, SurfaceDesc,
};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Allocations in 32 frames of `count` objects that go to and fro, so that some become pictures in every frame.
fn allocations(count: usize, workers: usize) -> usize {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let desc = RendererDescriptor::default();
    let mut renderer = Renderer::new(&adapter, &desc, vec![Box::new(Scene3d::new())]).unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 256,
            height: 256,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut settings = RenderSettings::default();
    settings.set(LodSettings {
        fade: 0.1,
        ..LodSettings::default()
    });
    renderer.apply_settings(settings).unwrap();
    let mut commands = renderer.commands();
    let ball = MeshData::sphere(0.5, 12, 8).unwrap();
    let mesh = commands.add_mesh(ball.with_impostor(20.0).unwrap());
    let material = commands.add_material(MaterialDesc::default());
    let at = |i: usize, t: usize| {
        let (x, z) = ((i % 32) as f64 - 16.0, (i / 32) as f64 * -1.5 - 8.0);
        let place = DVec3::new(x, 0.0, z + (t % 16) as f64 * 0.4);
        MeshInstance::new(mesh, material, LargeTransform::from_translation(place))
    };
    let all: Vec<_> = (0..count).map(|i| commands.spawn_mesh(at(i, 0))).collect();
    let _ = commands.spawn_light(Light::Directional(DirectionalLight {
        shadows: true,
        ..DirectionalLight::default()
    }));
    let camera = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 3.0, 0.0),
        ..Camera::new(RenderTarget::Surface(surface))
    });
    renderer.apply(commands).unwrap();
    let config = PoolConfig::default().with_workers(workers);
    let pool = ThreadPool::new(config.with_watchdog(None)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let (mut sum, mut pictures) = (0, 0);
    for t in 0..96 {
        let mut commands = renderer.commands();
        for (i, id) in all.iter().enumerate() {
            commands.update_mesh(*id, at(i, t));
        }
        // The list of commands grows with the objects; what is made of it does not.
        let region = stats_alloc::Region::new(ALLOCATOR);
        renderer.apply(commands).unwrap();
        input = input.next(1.0 / 60.0);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let change = region.change();
        if t >= 64 {
            assert!(report.warnings.is_empty(), "{:?}", report.warnings);
            assert_eq!(report.counters.impostors.ready, 1);
            sum += change.allocations + change.reallocations;
            let visible = renderer.frame_data::<VisibleObjects>().unwrap();
            let view = visible.camera(camera).unwrap();
            let far = all.iter().filter(|id| view.level(**id) == Some(1));
            pictures += far.count();
        }
    }
    assert!(pictures > 32 && pictures < 32 * count, "{pictures}");
    sum
}

#[test]
fn a_frame_allocates_the_same_however_many_pictures_there_are() {
    for workers in [1, 4] {
        // The smaller of two: now and then another thread of the process allocates meanwhile.
        let [few, many] =
            [1024, 8192].map(|count| allocations(count, workers).min(allocations(count, workers)));
        println!("{workers} workers: {few} allocations with 1,024 objects, {many} with 8,192");
        assert!(many <= few + 32, "{many} instead of {few}");
    }
}
