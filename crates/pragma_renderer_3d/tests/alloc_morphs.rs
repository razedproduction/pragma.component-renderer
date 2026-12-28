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

/// Allocations in 32 frames with `count` skinned instances, which get new weights if `shaped`.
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
    let ids: Vec<_> = (0..count)
        .map(|i| {
            let place = DVec3::new((i % 8) as f64 - 4.0, 0.0, -((i / 8) as f64) - 3.0);
            let place = LargeTransform::from_translation(place);
            commands.spawn_mesh(MeshInstance::new(mesh, material, place))
        })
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
    renderer.apply(commands).unwrap();
    let pool = ThreadPool::new(PoolConfig::default().with_workers(2).with_watchdog(None)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let mut sum = 0;
    for t in 0..80u16 {
        let region = stats_alloc::Region::new(ALLOCATOR);
        let mut commands = renderer.commands();
        for id in &ids {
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
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let change = region.change();
        let written = report.counters.morphed_vertices;
        assert_eq!(written, if shaped { (count * vertices) as u64 } else { 0 });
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
    let [few, many] = [4, 480].map(|count| {
        let [plain, shaped] = [least(count, false), least(count, true)];
        println!("{count} instances: {plain} allocations without weights, {shaped} with");
        shaped - plain
    });
    // Each shaped instance is a draw of its own in each of six passes, for which lists of commands double: far less
    // than one allocation for an instance.
    assert!(many - few < 480 * 32 / 8, "{many} instead of {few}");
}
