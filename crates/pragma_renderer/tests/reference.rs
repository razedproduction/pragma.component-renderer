//! The color chart and the places of `docs/light-reference.md` (DECISIONS.md #139, #140): what the linear
//! capture has for surfaces whose light can be worked out by hand. On every GPU adapter there is.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;
#[path = "../examples/support/models/mod.rs"]
mod models;
#[path = "../examples/support/reference.rs"]
mod reference;

use std::f32::consts::PI;

use pragma_renderer::core::{
    FrameInput, HdrImage, LinearRgba, RenderTarget, Renderer, RendererDescriptor, SurfaceDesc,
    ViewIndex,
};
use pragma_renderer::d3::{Camera, Light, LightSettings, Projection, Scene3d, Scene3dCommands};
use pragma_renderer::pragma_math::Vec3;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter};
use reference::{CARD, Patch, Place, Scene};

const SIZE: (u32, u32) = (640, 360);

fn capture(adapter: &Adapter, scene: &Scene) -> (HdrImage, Camera) {
    let mut renderer = Renderer::new(
        adapter,
        &RendererDescriptor::default(),
        vec![Box::new(Scene3d::new())],
    )
    .unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: SIZE.0,
            height: SIZE.1,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let camera = scene.camera(RenderTarget::Surface(surface));
    let mut commands = renderer.commands();
    let _ = scene.spawn(&mut commands).unwrap();
    let _ = commands.spawn_camera(camera);
    renderer.apply(commands).unwrap();
    let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    renderer.capture(ViewIndex(0)).unwrap();
    for _ in 0..8 {
        let report = renderer.render(&pool, &input).unwrap();
        assert!(report.warnings.is_empty() && report.quarantined.is_empty());
        input = input.next(1.0 / 60.0);
        if let Some(image) = renderer.poll_capture() {
            return (image.unwrap(), camera);
        }
    }
    panic!("no image");
}

/// The light at the middle of a patch in the capture, in nits.
fn seen(image: &HdrImage, camera: &Camera, patch: &Patch) -> [f32; 3] {
    let Projection::Perspective { fov_y, .. } = camera.projection else {
        panic!("another projection");
    };
    let at = camera.rotation.inverse() * (patch.center - camera.position).as_vec3();
    let tan = (fov_y * 0.5).tan();
    let aspect = image.width as f32 / image.height as f32;
    let x = (at.x / -at.z / tan / aspect * 0.5 + 0.5) * image.width as f32;
    let y = (0.5 - at.y / -at.z / tan * 0.5) * image.height as f32;
    let first = (y as usize * image.width as usize + x as usize) * 8;
    [0, 2, 4].map(|c| half([image.pixels[first + c], image.pixels[first + c + 1]]))
}

fn half(bits: [u8; 2]) -> f32 {
    let bits = u32::from(u16::from_le_bytes(bits));
    let (exponent, mantissa) = (bits >> 10 & 31, bits & 1023);
    match exponent {
        0 => mantissa as f32 / 1024.0 / 16384.0,
        _ => (1.0 + mantissa as f32 / 1024.0) * 2f32.powi(exponent as i32 - 15),
    }
}

/// What a surface of roughness 1 that is no metal sends to the camera of a light that would give 1 lux to
/// a surface that faces it: the diffuse part and the highlight of the material model.
fn reflected(color: f32, normal: Vec3, view: Vec3, light: Vec3) -> f32 {
    let half = (view + light).normalize_or(Vec3::Y);
    let (ndl, ndv) = (normal.dot(light).max(0.0), normal.dot(view));
    // GGX with roughness 1 is the same in all directions; the visibility after Schlick.
    let visibility = 0.25 / ((ndl * 0.5 + 0.5) * (ndv * 0.5 + 0.5));
    let fresnel = 0.04 + 0.96 * (1.0 - view.dot(half)).powi(5);
    (color + visibility * fresnel) / PI * ndl
}

/// The luminance of a patch in nits, from the lights of the scene and its even or upper sky.
fn worked_out(scene: &Scene, camera: &Camera, patch: &Patch) -> [f32; 3] {
    let view = (camera.position - patch.center)
        .as_vec3()
        .normalize_or(Vec3::Y);
    let base = [patch.color.r, patch.color.g, patch.color.b];
    let up = patch.normal.y * 0.5 + 0.5;
    let (sky, ground) = (scene.sky.zenith, scene.sky.ground);
    let around = [(sky.r, ground.r), (sky.g, ground.g), (sky.b, ground.b)];
    let mut nits = [0, 1, 2].map(|c| base[c] * (around[c].0 * up + around[c].1 * (1.0 - up)));
    let cutoff = LightSettings::default().light_cutoff;
    for light in &scene.lights {
        // Towards the light, and lux on a surface that faces it.
        let (to, lux, color) = match light {
            Light::Directional(sun) => (
                -sun.direction.normalize_or(Vec3::Y),
                sun.illuminance,
                sun.color,
            ),
            Light::Point(lamp) => {
                let to = (lamp.position - patch.center).as_vec3();
                let lux = falloff(lamp.lumens, lamp.color, to, cutoff);
                (to.normalize_or(Vec3::Y), lux, lamp.color)
            }
            Light::Spot(lamp) => {
                let to = (lamp.position - patch.center).as_vec3();
                let cos = -to
                    .normalize_or(Vec3::Y)
                    .dot(lamp.direction.normalize_or(Vec3::Y));
                let (inner, outer) = (lamp.inner_angle.cos(), lamp.outer_angle.cos());
                let cone = ((cos - outer) / (inner - outer)).clamp(0.0, 1.0);
                let lux = falloff(lamp.lumens, lamp.color, to, cutoff) * cone * cone;
                (to.normalize_or(Vec3::Y), lux, lamp.color)
            }
            _ => panic!("another light"),
        };
        for (c, color) in [color.r, color.g, color.b].into_iter().enumerate() {
            nits[c] += reflected(base[c], patch.normal, view, to) * lux * color;
        }
    }
    nits
}

/// Lumens in all directions at a distance, with the window that ends the light where its brightest channel
/// is down to the cutoff (DECISIONS.md #46).
fn falloff(lumens: f32, color: LinearRgba, to: Vec3, cutoff: f32) -> f32 {
    let candela = lumens / (4.0 * PI);
    let reach = (candela * color.r.max(color.g).max(color.b) / cutoff).sqrt();
    let window = (1.0 - (to.length() / reach).powi(4)).max(0.0);
    candela / to.length_squared() * window * window
}

#[test]
fn patches_and_gray_cards_have_the_light_that_is_worked_out() {
    for adapter in gpu::gpu_adapters() {
        for place in Place::ALL {
            let scene = place.scene();
            let (image, camera) = capture(&adapter, &scene);
            for (i, patch) in scene.patches.iter().enumerate() {
                let is = seen(&image, &camera, patch);
                let right = worked_out(&scene, &camera, patch);
                for (is, right) in is.into_iter().zip(right) {
                    let near = (is - right).abs() <= right * 0.01;
                    assert!(near, "{}, patch {i}: {is} nits, not {right}", place.name());
                }
            }
        }
    }
}

/// The numbers of the documentation: lux from the distance and the angle, and of these 0.18 / pi as nits.
/// The card mirrors a little too, most of all by the candle, which stands opposite of the camera. That is what
/// may be above.
#[test]
fn gray_cards_have_the_light_of_the_table() {
    for (place, lux, nits) in [
        // 1 cd / 0.5² m² * 0.6
        (Place::Candle, 2.4, 0.1375),
        // 1,521 lm / 4 pi / 1.5² m² + 10
        (Place::Room, 63.8, 3.655),
        // 6,960 lm / 2 pi / 10² m² * 0.8 + 0.1 * 0.8
        (Place::Street, 8.94, 0.512),
        // 100,000 * 0.8 + 20,000
        (Place::Noon, 100_000.0, 5_730.0),
    ] {
        let scene = place.scene();
        assert!((scene.lux / lux - 1.0).abs() < 0.01, "{}", place.name());
        assert!((lux * CARD / PI / nits - 1.0).abs() < 0.001);
        for adapter in gpu::gpu_adapters() {
            let (image, camera) = capture(&adapter, &scene);
            let [r, g, b] = seen(&image, &camera, &scene.patches[0]);
            let is = LinearRgba::rgb(r, g, b).luminance() / nits;
            assert!(
                (1.0..1.15).contains(&is),
                "{}: {is} of {nits}",
                place.name()
            );
        }
    }
}
