//! Instance groups keep their memory: how often a frame allocates does not depend on how many instances there are
//! and how many of them are replaced. A test of its own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use pragma_math::{DVec3, Vec3};
use pragma_renderer_3d::{
    Camera, DirectionalLight, GroupInstance, InstanceGroup, Light, Scene3d, Scene3dCommands,
    VisibleObjects,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, LargeTransform, MaterialDesc, MeshData, MeshLod, RenderTarget, Renderer,
    RendererDescriptor, SurfaceDesc,
};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Allocations in 32 frames with `count` instances, of which a tenth is replaced in each frame, and once in a while
/// all of them.
fn allocations(count: usize, workers: usize) -> usize {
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
    let side = (count as f32).sqrt().ceil();
    let place = |i: usize, t: usize| {
        let (x, z) = ((i % side as usize) as f32, (i / side as usize) as f32);
        let by = side * 0.5;
        GroupInstance::at(Vec3::new(x - by, (t % 5) as f32 * 0.1, z - by))
    };
    let mut commands = renderer.commands();
    let cube = MeshData::cube(1.0).unwrap();
    let part = cube.indices()[..12].to_vec();
    let part = MeshData::new(cube.positions().to_vec(), part).unwrap();
    let mesh = commands.add_mesh(cube.with_lods(vec![MeshLod::new(part).below(3.0)]).unwrap());
    let material = commands.add_material(MaterialDesc::default());
    let group = |t: usize| {
        let place = DVec3::new(0.0, (t / 8 % 3) as f64 * 0.1, 0.0);
        InstanceGroup::new(mesh, material, LargeTransform::from_translation(place))
    };
    let id = commands.spawn_group(group(0));
    let mut all: Vec<_> = (0..count).map(|i| place(i, 0)).collect();
    commands.set_group_instances(id, 0, &all).unwrap();
    let _ = commands.spawn_light(Light::Directional(DirectionalLight {
        shadows: true,
        ..DirectionalLight::default()
    }));
    let camera = |t: usize| Camera {
        position: DVec3::new((t % 9) as f64, 4.0, 0.0),
        ..Camera::new(RenderTarget::Surface(surface))
    };
    let view = commands.spawn_camera(camera(0));
    renderer.apply(commands).unwrap();
    let pool = ThreadPool::new(
        PoolConfig::default()
            .with_workers(workers)
            .with_watchdog(None),
    )
    .unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let mut sum = 0;
    for t in 0..80 {
        let some = count / 10;
        let first = t * some % (count - some);
        for (i, one) in (first..).zip(&mut all[first..first + some]) {
            *one = place(i, t);
        }
        let region = stats_alloc::Region::new(ALLOCATOR);
        let mut commands = renderer.commands();
        commands
            .set_group_instances(id, first as u32, &all[first..first + some])
            .unwrap();
        commands.update_group(id, group(t));
        commands.update_camera(view, camera(t));
        renderer.apply(commands).unwrap();
        input = input.next(1.0 / 60.0);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let change = region.change();
        assert!(report.warnings.is_empty() || t < 8, "{:?}", report.warnings);
        let visible = renderer.frame_data::<VisibleObjects>().unwrap();
        let seen = visible.camera(view).unwrap().group_instances().count();
        assert!(seen > 0 && seen < count, "{seen}");
        if t >= 48 {
            sum += change.allocations + change.reallocations;
        }
    }
    sum
}

#[test]
fn a_frame_allocates_the_same_however_many_instances_there_are() {
    for workers in [1, 4] {
        // The smaller of two: now and then another thread of the process allocates meanwhile.
        let [few, many] = [1_000, 40_000]
            .map(|count| allocations(count, workers).min(allocations(count, workers)));
        println!("{workers} workers: {few} allocations with 1,000 instances, {many} with 40,000");
        // More levels in view are more draws, for which a list of commands may double.
        assert!(many <= few + 32, "{many} instead of {few}");
    }
}
