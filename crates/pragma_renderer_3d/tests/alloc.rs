//! Visibility keeps its memory: how often a frame allocates does not depend on how much it tests,
//! draws and leaves out. A test of its own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use pragma_math::{DQuat, DVec3, Quat};
use pragma_renderer_3d::{
    Camera, DepthPrepass, Light, MeshInstance, MeshInstanceId, PointLight, Scene3d,
    Scene3dCommands, VisibleObjects,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, LargeTransform, MaterialDesc, MeshData, RenderSettings, RenderTarget, Renderer,
    RendererDescriptor, SpatialFrame, SurfaceDesc,
};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Allocations inside 32 frames of `render`, with cameras, a spatial frame, eight objects and eight
/// lights that move.
fn allocations(objects: u32, lights: u32, workers: usize) -> usize {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut renderer = Renderer::new(
        &adapter,
        &RendererDescriptor::default(),
        vec![Box::new(Scene3d::new())],
    )
    .unwrap();
    // A pass allocates a little, and few lights do not reach a view in every frame: the same passes
    // in both runs.
    let mut settings = RenderSettings::default();
    settings.set(DepthPrepass::On);
    renderer.apply_settings(settings).unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 64,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut commands = renderer.commands();
    let mesh = commands.add_mesh(MeshData::cube(1.0).unwrap());
    let material = commands.add_material(MaterialDesc::default());
    let ship = commands.add_spatial_frame(SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY));
    let place = |i: u32, t: u32| {
        let (x, z) = (
            f64::from(i % 200) - 100.0,
            f64::from(i / 200) - f64::from(objects / 400),
        );
        LargeTransform::from_translation(DVec3::new(x * 30.0, f64::from(t % 5), z * 30.0))
    };
    let ids: Vec<MeshInstanceId> = (0..objects)
        .map(|i| {
            let mut instance = MeshInstance::new(mesh, material, place(i, 0));
            instance.always_draw = true;
            instance.frame = (i % 3 == 0).then_some(ship);
            commands.spawn_mesh(instance)
        })
        .collect();
    let lamp = |i: u32, t: u32| {
        Light::Point(PointLight {
            position: place(i, t).translation,
            frame: i.is_multiple_of(3).then_some(ship),
            range: 300.0,
            lumens: 1.0e7,
            ..PointLight::default()
        })
    };
    let lamps: Vec<_> = (0..lights)
        .map(|i| commands.spawn_light(lamp(i, 0)))
        .collect();
    let camera = |t: u32, i: u8| Camera {
        position: DVec3::new(f64::from(t % 9) * 11.0, 5.0, 0.0),
        rotation: Quat::from_rotation_y((t % 9) as f32 * 0.7 + f32::from(i)),
        ..Camera::new(RenderTarget::Surface(surface))
    };
    let cameras = [0u8, 1].map(|i| commands.spawn_camera(camera(0, i)));
    renderer.apply(commands).unwrap();
    let pool = ThreadPool::new(
        PoolConfig::default()
            .with_workers(workers)
            .with_watchdog(None),
    )
    .unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let (mut count, mut lit) = (0, 0);
    for t in 0..80 {
        let mut commands = renderer.commands();
        for (i, id) in (0u8..).zip(cameras) {
            commands.update_camera(id, camera(t, i));
        }
        for i in 0..8 {
            commands.set_mesh_transform(ids[i as usize * 7], place(i * 7, t));
            commands.update_light(lamps[i as usize * 3], lamp(i * 3, t));
        }
        let turn = DQuat::from_rotation_y(f64::from(t % 9) * 0.01);
        commands.update_spatial_frame(ship, SpatialFrame::new(DVec3::ZERO, turn));
        renderer.apply(commands).unwrap();
        input = input.next(1.0 / 60.0);
        let region = stats_alloc::Region::new(ALLOCATOR);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let seen = renderer.frame_data::<VisibleObjects>().unwrap();
        let visible = ids.iter().filter(|id| seen.contains(**id)).count();
        let change = region.change();
        assert!(visible > 0 && visible < ids.len(), "{visible} in frame {t}");
        lit += u32::from(report.counters.lights.visible > 0);
        if t >= 48 {
            count += change.allocations + change.reallocations;
        }
    }
    assert!(lit > 20, "{lit}");
    count
}

#[test]
fn a_frame_allocates_the_same_for_many_objects_as_for_few() {
    for workers in [1, 4] {
        // Now and then another thread of the process allocates once meanwhile: the smaller of two.
        let [few, many] = [(600, 40), (40_000, 2_000)].map(|(objects, lights)| {
            [0; 2]
                .map(|_| allocations(objects, lights, workers))
                .into_iter()
                .min()
                .unwrap()
        });
        println!(
            "{workers} workers: {few} allocations in 32 frames with 600 objects and 40 lights, {many} with 40,000 and 2,000"
        );
        assert!(many <= few, "{many} instead of {few}");
    }
}
