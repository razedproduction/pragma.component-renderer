//! What the light does in `soft_materials`: a hard and thick thing is the built-in one, a soft edge gives no
//! light that did not arrive, and thin parts let it through.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use gallery::pool;
use pragma_renderer::core::{
    FrameInput, LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderFeature, RenderTarget,
    Renderer, RendererDescriptor, SurfaceDesc, Tonemapping,
};
use pragma_renderer::d3::{
    Background, Camera, DirectionalLight, Environment, Exposure, Light, MeshInstance, Projection,
    Scene3d, Scene3dCommands, Sky,
};
use pragma_renderer::pragma_math::{DVec3, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter};
use soft_materials::{Soft, SoftTypes};

#[path = "../../../crates/pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

const SIZE: usize = 64;

/// A ball in the light of a Sun that shines along `direction`, in display values without a curve.
fn ball(adapter: &Adapter, direction: Vec3, soft: Option<Soft>) -> Vec<u8> {
    let mut scene = Scene3d::new();
    let types = SoftTypes::add_to(&mut scene);
    let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene)];
    let mut renderer = Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: SIZE as u32,
            height: SIZE as u32,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut c = renderer.commands();
    let (mut points, mut indices) = (Vec::new(), Vec::new());
    let (rings, sides) = (48u32, 96u32);
    for ring in 0..=rings {
        for side in 0..=sides {
            let (a, b) = (
                ring as f32 / rings as f32 * std::f32::consts::PI,
                side as f32 / sides as f32 * std::f32::consts::TAU,
            );
            points.push(Vec3::new(a.sin() * b.sin(), a.cos(), a.sin() * b.cos()));
            if ring > 0 && side > 0 {
                let at = ring * (sides + 1) + side;
                let above = at - sides - 1;
                indices.extend([above - 1, at - 1, at, above - 1, at, above]);
            }
        }
    }
    let mesh = MeshData::new(points.clone(), indices).unwrap();
    let mesh = c.add_mesh(mesh.with_normals(points).unwrap());
    let material = c.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.6, 0.6, 0.6),
        ..MaterialDesc::default()
    });
    if let Some(soft) = soft {
        c.set_material_shading(material, Some(soft.shading(types.solid)));
    }
    let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
    let _ = c.spawn_light(Light::Directional(DirectionalLight {
        direction,
        illuminance: 3.0,
        ..DirectionalLight::default()
    }));
    c.set_environment(Environment {
        sky: Sky {
            zenith: LinearRgba::BLACK,
            horizon: LinearRgba::BLACK,
            ground: LinearRgba::BLACK,
        },
        ..Environment::default()
    });
    let _ = c.spawn_camera(Camera {
        position: DVec3::Z * 4.0,
        projection: Projection::Orthographic {
            height: 2.2,
            near: 0.1,
            far: 10.0,
        },
        exposure: Exposure::Linear(1.0),
        background: Background::Color(LinearRgba::BLACK),
        tonemapping: Tonemapping::None,
        ..Camera::new(RenderTarget::Surface(surface))
    });
    renderer.apply(c).unwrap();
    let keys: Vec<_> = renderer.pipeline_keys().collect();
    let pool = pool(2).unwrap();
    let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
    renderer.prewarm(&keys, &executor).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut frame = |renderer: &mut Renderer| {
        let report = renderer.render(&pool, &input).unwrap();
        input = input.next(1.0 / 60.0);
        assert!(report.presented());
    };
    while renderer.prewarm_progress(&keys).pending > 0 {
        frame(&mut renderer);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    frame(&mut renderer);
    renderer.read_surface(surface).unwrap()
}

/// Linear light of a channel of a pixel, from the middle.
fn light(picture: &[u8], x: i32, y: i32, channel: usize) -> f32 {
    let at = |v: i32| (SIZE as i32 / 2 + v) as usize;
    let value = f32::from(picture[(at(y) * SIZE + at(x)) * 4 + channel]) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Neither soft nor thin.
const HARD: Soft = Soft {
    edge: LinearRgba::BLACK,
    thickness: 1e6,
    depth: LinearRgba::rgb(0.1, 0.1, 0.1),
    bend: 0.0,
};

#[test]
fn a_hard_thick_thing_is_the_built_in_one() {
    for adapter in gpu::gpu_adapters() {
        for direction in [Vec3::new(-0.7, -0.2, -0.6), Vec3::new(0.3, 0.0, 1.0)] {
            let expected = ball(&adapter, direction, None);
            let shown = ball(&adapter, direction, Some(HARD));
            let mut off: Vec<_> = expected
                .iter()
                .zip(&shown)
                .enumerate()
                .filter(|(_, (a, b))| a.abs_diff(**b) > 1)
                .map(|(at, _)| [at / 4 % SIZE, at / 4 / SIZE].map(|v| v as f32 - 31.5))
                // At the rim the normal turns within a pixel, and types with maps get rougher there
                // (DECISIONS.md #119).
                .filter(|[x, y]| x.hypot(*y) < 26.0)
                .collect();
            off.dedup();
            assert!(off.is_empty(), "{direction:?}: {off:?}");
        }
    }
}

#[test]
fn a_soft_edge_is_tinted_and_adds_no_light() {
    for adapter in gpu::gpu_adapters() {
        // From the right: the left half is dark.
        let direction = Vec3::new(-1.0, 0.0, 0.0);
        let hard = ball(&adapter, direction, Some(HARD));
        let soft = ball(
            &adapter,
            direction,
            Some(Soft {
                edge: LinearRgba::rgb(0.6, 0.2, 0.0),
                ..HARD
            }),
        );
        assert!(light(&hard, -4, 0, 0) < 0.001);
        let [r, g, b] = [0, 1, 2].map(|channel| light(&soft, -4, 0, channel));
        assert!(r > g && g > b && b < 0.001, "{r} {g} {b}");
        // Where it was brightest there is less: the light is spread, not made.
        assert!(light(&soft, 24, 0, 0) < light(&hard, 24, 0, 0) * 0.8);
        // Far around the edge there is none.
        assert!(light(&soft, -24, 0, 0) < 0.001);
    }
}

#[test]
fn thin_things_let_light_through() {
    for adapter in gpu::gpu_adapters() {
        // Towards the camera: it sees the side in the dark.
        let direction = Vec3::new(0.0, 0.0, 1.0);
        let middle = |thickness: f32| {
            let soft = Soft {
                thickness,
                depth: LinearRgba::rgb(0.2, 0.1, 0.05),
                ..HARD
            };
            let picture = ball(&adapter, direction, Some(soft));
            [0, 1, 2].map(|channel| light(&picture, 0, 0, channel))
        };
        let (thin, thick, wall) = (middle(0.02), middle(0.1), middle(10.0));
        assert!(wall[0] < 0.001, "{wall:?}");
        assert!(thick[0] > thick[1] && thick[1] > thick[2], "{thick:?}");
        assert!((0..3).all(|i| thin[i] > thick[i]), "{thin:?} {thick:?}");
        // As the law says: E / pi * color * exp(-thickness / depth).
        let expected = 3.0 / std::f32::consts::PI * 0.6 * (-0.1f32 / 0.2).exp();
        assert!(
            (thick[0] - expected).abs() < 0.01,
            "{} {expected}",
            thick[0]
        );
    }
}
