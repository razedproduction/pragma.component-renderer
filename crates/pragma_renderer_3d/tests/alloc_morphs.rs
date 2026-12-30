//! Morph targets keep their memory: new weights in every frame allocate nothing for an instance. A test of its own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use pragma_math::{Affine3, DVec3, Vec3};
use pragma_renderer_3d::{Camera, DirectionalLight, Light, MeshInstance, Scene3d, Scene3dCommands};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, LargeTransform, MaterialDesc, MeshData, MorphTarget, RenderTarget, Renderer,
    RendererDescriptor, SurfaceDesc,
};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Allocations in 32 frames with `count` skinned instances that move and have weights, new ones in every frame if `shaped`.
fn allocations(count: usize, shaped: bool) -> usize {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let desc = RendererDescriptor::default();
    let mut renderer = Renderer::new(&adapter, &desc, vec![Box::new(Scene3d::new())]).unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 64,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut commands = renderer.commands();
    let ball = MeshData::sphere(0.5, 12, 8).unwrap();
    let vertices = ball.positions().len();
    let target = MorphTarget::between(&ball, &MeshData::sphere(0.8, 12, 8).unwrap()).unwrap();
    let ball = ball.with_morphs(vec![target]).unwrap();
    let ball = ball
        .with_skin(vec![[0; 4]; vertices], vec![[1.0, 0.0, 0.0, 0.0]; vertices])
        .unwrap();
    let mesh = commands.add_mesh(ball);
    let material = commands.add_material(MaterialDesc::default());
    let place = |i: usize, t: u16| {
        let up = f64::from(t % 7) * 0.01;
        let place = DVec3::new((i % 8) as f64 - 4.0, up, -((i / 8) as f64) - 3.0);
        LargeTransform::from_translation(place)
    };
    let ids: Vec<_> = (0..count)
        .map(|i| commands.spawn_mesh(MeshInstance::new(mesh, material, place(i, 0))))
        .collect();
    let _ = commands.spawn_light(Light::Directional(DirectionalLight {
        shadows: true,
        direction: Vec3::new(0.3, -1.0, -0.2),
        ..DirectionalLight::default()
    }));
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 1.0, 0.0),
        ..Camera::new(RenderTarget::Surface(surface))
    });
    for id in &ids {
        commands.set_morph_weights(*id, &[0.05]).unwrap();
    }
    renderer.apply(commands).unwrap();
    let pool = ThreadPool::new(PoolConfig::default().with_workers(2).with_watchdog(None)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let mut sum = 0;
    for t in 0..80u16 {
        let mut commands = renderer.commands();
        for (i, id) in ids.iter().enumerate() {
            // So that shadows are drawn in every frame in both cases.
            commands.set_mesh_transform(*id, place(i, t));
            if shaped {
                let weight = f32::from(t % 7) * 0.1 + 0.1;
                commands.set_morph_weights(*id, &[weight]).unwrap();
            }
            commands
                .set_joint_palette(*id, &[Affine3::IDENTITY])
                .unwrap();
        }
        renderer.apply(commands).unwrap();
        input = input.next(1.0 / 60.0);
        // The frame alone: the program's list of commands grows with what it says.
        let region = stats_alloc::Region::new(ALLOCATOR);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let change = region.change();
        let written = report.counters.morphed_vertices;
        // Nothing draws them before they have joints: the first time is in this loop.
        let new = shaped || t == 0;
        assert_eq!(written, if new { (count * vertices) as u64 } else { 0 });
        if t >= 48 {
            sum += change.allocations + change.reallocations;
        }
    }
    sum
}

#[test]
fn new_weights_allocate_nothing() {
    // The smaller of two: now and then another thread of the process allocates meanwhile.
    let least = |count, shaped| allocations(count, shaped).min(allocations(count, shaped));
    let [few, many] = [4, 200].map(|count| {
        let [still, shaped] = [least(count, false), least(count, true)];
        println!(
            "{count} instances: {still} allocations with the same weights, {shaped} with new ones"
        );
        shaped.saturating_sub(still)
    });
    // The lists of the RHI, which are new in every frame, double ten times more often for many: a buffer for each
    // page, a command for each dispatch. One more in a frame is ours, for example that of a sort that wants memory.
    assert!(2 * (many - few) < 21 * 32, "{many} instead of {few}");
}
