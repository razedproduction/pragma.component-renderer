//! A projection of the program's own, as a matrix: off centre, as for a wall of screens or a headset.
#![cfg(all(feature = "3d", feature = "post"))]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    AntiAliasing, FrameInput, FrameReport, LargeTransform, LinearRgba, MaterialDesc, MeshData,
    RenderTarget, RenderWarning, Renderer, RendererDescriptor, SurfaceDesc,
};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Light, MeshInstance, PointLight, Projection, Scene3d, Scene3dCommands,
};
use pragma_renderer::post::Smooth;
use pragma_renderer::pragma_math::{DVec3, Mat4, Quat, Vec3, Vec4};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

/// The picture after some frames, and the last report.
fn shot(
    adapter: &Adapter,
    size: (u32, u32),
    projection: Projection,
    smooths: AntiAliasing,
) -> (Vec<u8>, FrameReport) {
    let mut renderer = Renderer::new(
        adapter,
        &RendererDescriptor::default(),
        vec![Box::new(Scene3d::new()), Box::new(Smooth::new())],
    )
    .unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: size.0,
            height: size.1,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut commands = renderer.commands();
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 3.0, 9.0),
        rotation: Quat::from_rotation_x(-0.3),
        projection,
        anti_aliasing: Some(smooths),
        ..Camera::new(RenderTarget::Surface(surface))
    });
    let _ = commands.spawn_light(Light::Directional(DirectionalLight {
        shadows: true,
        ..DirectionalLight::default()
    }));
    let _ = commands.spawn_light(Light::Point(PointLight {
        position: DVec3::new(-4.0, 1.5, 2.0),
        color: LinearRgba::rgb(1.0, 0.2, 0.1),
        lumens: 4.0e6,
        ..PointLight::default()
    }));
    let material = commands.add_material(MaterialDesc::default());
    let floor = commands.add_mesh(MeshData::cuboid(Vec3::new(30.0, 0.2, 30.0)).unwrap());
    let cube = commands.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
    let mut put = |mesh, at| {
        let place = LargeTransform::from_translation(at);
        let _ = commands.spawn_mesh(MeshInstance::new(mesh, material, place));
    };
    put(floor, DVec3::new(0.0, -0.1, 0.0));
    for i in 0..45 {
        let (x, z) = (f64::from(i % 9) - 4.0, f64::from(i / 9) - 3.0);
        put(cube, DVec3::new(x * 2.0, 0.5, z * 2.0));
    }
    renderer.apply(commands).unwrap();
    let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    for _ in 0..24 {
        renderer.render(&pool, &input).unwrap();
        input = input.next(1.0 / 60.0);
    }
    let report = renderer.render(&pool, &input).unwrap();
    (renderer.read_surface(surface).unwrap(), report)
}

/// The part of `whole` from `left` to `right`, each -1 to 1 across the picture.
fn part(whole: Mat4, left: f32, right: f32) -> Projection {
    let scale = 2.0 / (right - left);
    let shift = -(right + left) / (right - left);
    let window = Mat4::from_cols(
        Vec4::X * scale,
        Vec4::Y,
        Vec4::Z,
        Vec4::new(shift, 0.0, 0.0, 1.0),
    );
    Projection::Matrix(window * whole)
}

/// Three screens side by side show what one wide screen does: with shadows, lamps, culling and smoothing over time.
#[test]
fn a_wall_of_screens_shows_one_picture() {
    const EDGE: u32 = 120;
    let ways = [
        (Projection::default(), AntiAliasing::Off),
        (Projection::default(), AntiAliasing::Temporal),
        (
            Projection::Orthographic {
                height: 8.0,
                near: 0.1,
                far: 60.0,
            },
            AntiAliasing::Off,
        ),
    ];
    for adapter in gpu::gpu_adapters() {
        assert_ne!(adapter.info().backend, Backend::Null);
        for (projection, smooths) in ways {
            let (wide, report) = shot(&adapter, (3 * EDGE, EDGE), projection, smooths);
            assert!(report.warnings.is_empty(), "{:?}", report.warnings);
            let whole = projection.matrix(3.0);
            for screen in 0..3u32 {
                let left = screen as f32 * 2.0 / 3.0 - 1.0;
                let own = part(whole, left, left + 2.0 / 3.0);
                let (picture, report) = shot(&adapter, (EDGE, EDGE), own, smooths);
                assert!(report.warnings.is_empty(), "{:?}", report.warnings);
                let rows = wide.chunks_exact(4 * 3 * EDGE as usize);
                let from = (4 * EDGE * screen) as usize;
                let expected = rows.flat_map(|row| &row[from..from + 4 * EDGE as usize]);
                let far = picture
                    .iter()
                    .zip(expected)
                    .filter(|(a, b)| a.abs_diff(**b) > 12);
                let far = far.count() as f64 / picture.len() as f64;
                println!("{projection:?} {smooths:?} {screen}: {far:.4}");
                // The edges of shadows are on other texels.
                assert!(far < 0.02, "{projection:?} {smooths:?} {screen}: {far}");
            }
        }
    }
}

/// A matrix that is no projection as the shaders know it leaves its camera out, with the reason.
#[test]
fn a_matrix_that_is_no_projection_is_told() {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let good = Projection::default().matrix(1.0);
    let finite = Mat4::perspective_rh(1.0, 1.0, 50.0, 0.1);
    let mut oblique = good;
    oblique.x_axis.z = 0.2;
    let mut broken = good;
    broken.w_axis.z = f32::NAN;
    let mut mirrored = good;
    mirrored.x_axis.x = -mirrored.x_axis.x;
    let cases = [
        (good, true),
        (finite, true),
        (Mat4::orthographic_rh(-2.0, 1.0, -1.0, 1.0, 50.0, 0.1), true),
        (Mat4::ZERO, false),
        // Depth 0 at the near plane.
        (Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0), false),
        (oblique, false),
        (broken, false),
        (mirrored, false),
    ];
    for (matrix, fits) in cases {
        let projection = Projection::Matrix(matrix);
        let (_, report) = shot(&adapter, (32, 32), projection, AntiAliasing::Off);
        let told = report.warnings.iter().any(|w| {
            matches!(
                w,
                RenderWarning::ContentSkipped {
                    kind: "camera",
                    count: 1,
                    ..
                }
            )
        });
        assert_eq!(told, !fits, "{matrix:?}: {:?}", report.warnings);
        assert_eq!(report.counters.culling.drawn > 0, fits);
    }
}
