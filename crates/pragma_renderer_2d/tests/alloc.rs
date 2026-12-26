//! Sprites keep their memory: how often a frame allocates does not depend on how many there are. A test
//! of its own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use pragma_math::{DVec2, Vec2};
use pragma_renderer_2d::{
    Camera2d, CameraSize, Layer, LayerDesc, Scene2d, Scene2dCommands, Sprite, SpriteOrder,
    SpriteTransform,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, RenderTarget, Renderer, RendererDescriptor, SceneCommands, SurfaceDesc,
};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Allocations inside 32 frames of `render`. A tenth of the sprites moves up and down past others, some
/// are given anew for each frame, and the camera moves.
fn allocations(sprites: u32, workers: usize) -> usize {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut renderer = Renderer::new(
        &adapter,
        &RendererDescriptor::default(),
        vec![Box::new(Scene2d::new().unwrap())],
    )
    .unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 64,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut commands = renderer.commands();
    let camera = |t: u32| Camera2d {
        position: DVec2::new(f64::from(t % 7), 0.0),
        size: CameraSize::Height(32.0),
        ..Camera2d::new(RenderTarget::Surface(surface))
    };
    let view = commands.spawn_camera_2d(camera(0));
    commands.set_layer(
        Layer(0),
        LayerDesc {
            order: SpriteOrder::Y,
            ..LayerDesc::default()
        },
    );
    let place = |i: u32, t: u32| {
        let y = f64::from(i / 100) * 0.1 - 10.0 + f64::from(t % 5);
        SpriteTransform::at(f64::from(i % 100) - 50.0, y)
    };
    let sprite = |i, t| Sprite::new(None, Vec2::ONE).with_transform(place(i, t));
    let ids: Vec<_> = (0..sprites)
        .map(|i| commands.spawn_sprite(sprite(i, 0)))
        .collect();
    renderer.apply(commands).unwrap();
    let config = PoolConfig::default().with_workers(workers);
    let pool = ThreadPool::new(config.with_watchdog(None)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let mut count = 0;
    for t in 0..96u32 {
        let mut commands: SceneCommands = renderer.commands();
        commands.update_camera_2d(view, camera(t));
        for (i, id) in (0u32..).zip(&ids).step_by(10) {
            commands.set_sprite_transform(*id, place(i, t));
        }
        for i in 0..sprites / 10 {
            commands.draw_sprite(sprite(i, t / 3));
        }
        renderer.apply(commands).unwrap();
        input = input.next(1.0 / 60.0);
        let region = stats_alloc::Region::new(ALLOCATOR);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let change = region.change();
        let (seen, culled) = (report.counters.sprites, report.counters.culled_sprites);
        assert!(
            seen > 0 && culled > 0,
            "{seen} and {culled}: {:?}",
            report.warnings
        );
        if t >= 64 {
            count += change.allocations + change.reallocations;
        }
    }
    count
}

#[test]
fn a_frame_allocates_the_same_whatever_it_shows() {
    for workers in [1, 4] {
        // Now and then another thread of the process allocates once meanwhile: the smaller of two.
        let [few, many] = [500, 40_000].map(|sprites| {
            [0; 2]
                .map(|_| allocations(sprites, workers))
                .into_iter()
                .min()
                .unwrap()
        });
        println!("{workers} workers: {few} allocations with 500 sprites, {many} with 40,000");
        assert!(many <= few + 8, "{many} instead of {few}");
    }
}
