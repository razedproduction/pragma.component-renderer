//! Worlds with more places than any camera sees. On the null backend.
#![cfg(feature = "3d")]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use pragma_renderer::core::{
    FrameInput, LargeTransform, MaterialDesc, MeshData, RenderTarget, Renderer, RendererDescriptor,
    SurfaceDesc,
};
use pragma_renderer::d3::{Camera, MeshInstance, Scene3d, Scene3dCommands};
use pragma_renderer::pragma_math::{DVec3, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor};

/// Each rock is in a cell of its own. What comes last, right in front of the camera, is drawn all the same.
#[test]
fn far_rocks_leave_room_for_what_is_near() {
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
    let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    let mut commands = renderer.commands();
    let _ = commands.spawn_camera(Camera::new(RenderTarget::Surface(surface)));
    let mesh = commands.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
    let material = commands.add_material(MaterialDesc::default());
    let at = |place| MeshInstance::new(mesh, material, LargeTransform::from_translation(place));
    for i in 0..70_000u32 {
        // Behind the camera, which looks along -Z.
        let (x, z) = (f64::from(i % 300) - 150.0, f64::from(i / 300) + 1.0);
        let _ = commands.spawn_mesh(at(DVec3::new(x, 0.0, z) * 2048.0));
    }
    renderer.apply(commands).unwrap();
    let mut input = FrameInput::fixed(0, 0.1);
    assert_eq!(renderer.render(&pool, &input).unwrap().warnings, []);

    let mut commands = renderer.commands();
    let _ = commands.spawn_mesh(at(DVec3::NEG_Z * 5.0));
    renderer.apply(commands).unwrap();
    input = input.next(0.1);
    let report = renderer.render(&pool, &input).unwrap();
    assert_eq!(report.warnings, []);
    assert_eq!(report.counters.culling.drawn, 1);
}
