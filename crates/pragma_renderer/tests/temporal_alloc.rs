//! What a frame that is smoothed over time allocates is what its passes need to be recorded, however much moves
//! in it. A test of its own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use pragma_renderer::core::{
    AntiAliasing, FrameInput, LargeTransform, MaterialDesc, MeshData, RenderResolution,
    RenderSettings, RenderTarget, Renderer, RendererDescriptor, SurfaceDesc,
};
use pragma_renderer::d3::{
    Camera, DepthPrepass, DirectionalLight, Light, MeshInstance, QualityStates, Scene3d,
    Scene3dCommands, ShadowSettings,
};
use pragma_renderer::post::{Smooth, Upscale};
use pragma_renderer::pragma_math::DVec3;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// The passes of a frame, and the allocations in 32 frames of `render` with so many objects that all move.
fn frames(
    mode: AntiAliasing,
    half: bool,
    objects: u32,
    workers: usize,
    soft_sun: Option<bool>,
) -> (usize, usize) {
    let background = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    let executor = Executor::new(&background, AsyncConfig::default()).unwrap();
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut renderer = Renderer::new(
        &adapter,
        &RendererDescriptor::default(),
        vec![
            Box::new(Scene3d::new().with_executor(&executor)),
            Box::new(Upscale::new()),
            Box::new(Smooth::new()),
        ],
    )
    .unwrap();
    let mut settings = RenderSettings::default();
    settings.set(DepthPrepass::On);
    settings.set(mode);
    if half {
        settings.set(RenderResolution::Scale(0.5));
    }
    settings.set(ShadowSettings {
        soft_sun: soft_sun == Some(true),
        ..ShadowSettings::default()
    });
    renderer.apply_settings(settings).unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 64,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let place = |i: u32, t: u32| {
        let (x, z) = (f64::from(i % 50) - 25.0, -f64::from(i / 50) - 5.0);
        LargeTransform::from_translation(DVec3::new(x, f64::from(t % 5) * 0.1, z))
    };
    let mut commands = renderer.commands();
    let mesh = commands.add_mesh(MeshData::cube(0.5).unwrap());
    let material = commands.add_material(MaterialDesc::default());
    let ids: Vec<_> = (0..objects)
        .map(|i| {
            let mut instance = MeshInstance::new(mesh, material, place(i, 0));
            instance.always_draw = true;
            commands.spawn_mesh(instance)
        })
        .collect();
    if soft_sun.is_some() {
        let _ = commands.spawn_light(Light::Directional(DirectionalLight {
            shadows: true,
            ..DirectionalLight::default()
        }));
    }
    let camera = commands.spawn_camera(Camera::new(RenderTarget::Surface(surface)));
    renderer.apply(commands).unwrap();
    let pool = ThreadPool::new(
        PoolConfig::default()
            .with_workers(workers)
            .with_watchdog(None),
    )
    .unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    loop {
        let states = renderer.frame_data::<QualityStates>().unwrap();
        let drawn = states.drawn(camera).unwrap();
        if drawn.mode.anti_aliasing == mode && (drawn.scene_size.0 == 32) == half {
            break;
        }
        input = input.next(1.0 / 60.0);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let mut sum = 0;
    for t in 0..80 {
        let mut commands = renderer.commands();
        for (i, id) in (0u32..).zip(&ids) {
            commands.set_mesh_transform(*id, place(i, t));
        }
        renderer.apply(commands).unwrap();
        input = input.next(1.0 / 60.0);
        let region = stats_alloc::Region::new(ALLOCATOR);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let change = region.change();
        assert!(report.presented() && report.warnings.is_empty());
        if t >= 48 {
            sum += change.allocations + change.reallocations;
        }
    }
    (report.counters.passes as usize, sum)
}

#[test]
fn a_frame_over_time_allocates_what_its_passes_do() {
    for workers in [1, 4] {
        for half in [false, true] {
            let off = frames(AntiAliasing::Off, half, 60, workers, None);
            {
                let mode = AntiAliasing::Temporal;
                let few = frames(mode, half, 60, workers, None);
                let many = frames(mode, half, 500, workers, None);
                println!(
                    "{workers} workers, half {half}, {mode:?}: {off:?} without, {few:?}, {many:?}"
                );
                assert_eq!(few.0, many.0);
                // No more for more things that move.
                assert!(many.1 <= few.1 + 32, "{few:?} {many:?}");
                // And for a pass no more than others take.
                // It takes the place of the pass that upscales.
                let instead = usize::from(half && mode == AntiAliasing::Temporal);
                let passes = few.0.saturating_sub(off.0) + instead;
                let own = few.1.saturating_sub(off.1) as f64 / 32.0 / passes as f64;
                println!(
                    "{own:.1} for a pass in a frame, {:.1} for others",
                    off.1 as f64 / 32.0 / off.0 as f64
                );
                assert!(own <= off.1 as f64 / 32.0 / off.0 as f64 + 10.0, "{own}");
            }
        }
        // And with soft shadows of the sun: they have a pass and a table of their own.
        let mode = AntiAliasing::Temporal;
        let usual = frames(mode, false, 60, workers, Some(false));
        let few = frames(mode, false, 60, workers, Some(true));
        let many = frames(mode, false, 500, workers, Some(true));
        println!("{workers} workers: {usual:?} with a sun, {few:?} and {many:?} with a soft one");
        assert_eq!((few.0, many.0), (usual.0 + 1, usual.0 + 1));
        assert!(many.1 <= few.1 + 32, "{few:?} {many:?}");
        let (own, others) = (few.1.saturating_sub(usual.1) / 32, usual.1 / 32 / usual.0);
        assert!(
            own <= others + 10,
            "{own} for the pass, {others} for others"
        );
    }
}
