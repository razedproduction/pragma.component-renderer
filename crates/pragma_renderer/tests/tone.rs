//! From light to the screen (DECISIONS.md #111 to #113): exposures against known values, light of any
//! size in scene color, tone curves for each view, and what is not light. On every GPU adapter there is,
//! and on the null backend.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    FrameInput, FrameRecorder, FrameReport, HdrImage, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, RenderFeature, RenderTarget, RenderTextureDesc, RenderWarning, Renderer,
    RendererDescriptor, SceneCommands, SurfaceDesc, SurfaceId, Tonemapping, ViewIndex,
};
use pragma_renderer::d2::{UiCommands, UiFrame, UiRenderer, UiTexture, UiVertex, ui_color};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DirectionalLight, Environment, Exposure, Fog, Light,
    MeshInstance, PhysicalCamera, PointLight, Scene3d, Scene3dCommands, Sky,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Rect, Vec2};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIZE: u32 = 128;

const CURVES: [Tonemapping; 4] = [
    Tonemapping::None,
    Tonemapping::Reinhard,
    Tonemapping::Aces,
    Tonemapping::AgX,
];

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize) -> Self {
        let features: Vec<Box<dyn RenderFeature>> =
            vec![Box::new(Scene3d::new()), Box::new(UiRenderer::new())];
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented() && report.quarantined.is_empty());
        report
    }

    /// A frame without a warning and what it shows.
    fn picture(&mut self) -> Vec<u8> {
        let report = self.frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        self.renderer.read_surface(self.surface).unwrap()
    }

    fn capture(&mut self) -> HdrImage {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            self.frame();
            if let Some(image) = self.renderer.poll_capture() {
                return image.unwrap();
            }
        }
        panic!("no image");
    }

    fn camera(&self) -> Camera {
        Camera::new(RenderTarget::Surface(self.surface))
    }
}

/// A sky that is the same everywhere, in nits.
fn even(nits: LinearRgba) -> Environment {
    Environment {
        sky: Sky {
            zenith: nits,
            horizon: nits,
            ground: nits,
        },
        ..Environment::default()
    }
}

fn gray(value: f32) -> LinearRgba {
    LinearRgba::rgb(value, value, value)
}

/// The mean of each channel.
fn mean(picture: &[u8]) -> [f32; 3] {
    let count = (picture.len() / 4) as f32;
    [0, 1, 2].map(|c| picture.chunks(4).map(|p| f32::from(p[c])).sum::<f32>() / count)
}

/// The part of the target in the quarter `n` of it.
fn quarter(picture: &[u8], n: usize) -> Vec<u8> {
    let (side, half) = (SIZE as usize, SIZE as usize / 2);
    let row = |y: usize| ((n / 2 * half + y) * side + n % 2 * half) * 4;
    (0..half)
        .flat_map(|y| picture[row(y)..row(y) + half * 4].to_vec())
        .collect()
}

fn half(bits: [u8; 2]) -> f32 {
    let bits = u32::from(u16::from_le_bytes(bits));
    let (exponent, mantissa) = (bits >> 10 & 31, bits & 1023);
    assert!(exponent < 31, "not finite");
    match exponent {
        0 => mantissa as f32 / 1024.0 / 16384.0,
        _ => (1.0 + mantissa as f32 / 1024.0) * 2f32.powi(exponent as i32 - 15),
    }
}

/// Models, lamps, the Sun and fog: something of everything that gives light.
fn scenery(c: &mut SceneCommands) {
    let mesh = c.add_mesh(MeshData::sphere(0.8, 24, 16).unwrap());
    for i in 0..9u8 {
        let part = f32::from(i) / 8.0;
        let material = c.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(part, 0.5, 1.0 - part),
            emissive: gray(if i == 4 { 9000.0 } else { 0.0 }),
            roughness: 0.2 + 0.7 * part,
            metallic: f32::from(i % 2),
            unlit: i == 7,
            ..MaterialDesc::default()
        });
        let at = DVec3::new(f64::from(i % 3) - 1.0, f64::from(i / 3) - 1.0, 0.0) * 2.0;
        let at = LargeTransform::from_translation(at - DVec3::Z * 7.0);
        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at));
    }
    let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
    let _ = c.spawn_light(Light::Point(PointLight {
        position: DVec3::new(1.0, 1.0, -5.0),
        color: LinearRgba::rgb(1.0, 0.6, 0.3),
        lumens: 400_000.0,
        ..PointLight::default()
    }));
    c.set_environment(Environment {
        fog: Some(Fog::from_visibility(60.0)),
        ..Environment::default()
    });
}

/// The settings of a view that the tests change from frame to frame.
fn look(camera: Camera, step: u8) -> Camera {
    Camera {
        rotation: Quat::from_rotation_y(f32::from(step) * 0.02),
        exposure: Exposure::Ev100(16.0 - f32::from(step % 5)),
        exposure_compensation: f32::from(step % 3) * 0.5,
        tonemapping: CURVES[usize::from(step) % 4],
        fog: step.is_multiple_of(2),
        ..camera
    }
}

/// Values anyone can look up: the exposure at ISO 100 is `log2(N² / t)`, and the brightest light that is
/// not cut off is `1.2 * 2^EV` nits.
#[test]
fn exposures_have_the_values_of_the_books() {
    let camera = |aperture, shutter, iso| PhysicalCamera {
        aperture,
        shutter,
        iso,
    };
    for (camera, ev) in [
        (camera(1.0, 1.0, 100.0), 0.0),
        (camera(16.0, 1.0 / 125.0, 100.0), 14.966),
        (camera(2.8, 1.0 / 60.0, 100.0), 8.878),
        // Eight times the sensitivity is three stops.
        (camera(2.8, 1.0 / 60.0, 800.0), 5.878),
        (camera(1.4, 30.0, 3200.0), -8.936),
    ] {
        assert!((camera.ev100() - ev).abs() < 1.0e-3, "{camera:?}");
        let same = Exposure::Ev100(camera.ev100());
        assert_eq!(Exposure::Physical(camera).factor(), same.factor());
    }
    assert_eq!(1.0 / Exposure::Ev100(15.0).factor(), 39_321.6);
    for ev in [-12.0, -0.5, 0.0, 7.25, 21.0] {
        let factor = Exposure::Ev100(ev).factor();
        assert!((Exposure::Linear(factor).ev100() - ev).abs() < 1.0e-4);
    }
    // A stop more shows everything twice as bright.
    let mut look = Camera::new(RenderTarget::Surface(
        pragma_renderer::core::IdSpace::new().reserve(),
    ));
    let plain = look.exposure_factor();
    assert_eq!(plain, Exposure::default().factor());
    look.exposure_compensation = 1.0;
    assert_eq!(look.exposure_factor(), plain * 2.0);
    look.exposure_compensation = -3.0;
    assert_eq!(look.exposure_factor(), plain / 8.0);
}

/// A gray card in any light, with the camera set for it: from a hundred thousandth of a nit to more than
/// the Sun has, of which half floats hold the smallest and the largest parts not at all.
#[test]
fn any_light_is_shown_the_same_when_it_is_exposed_for() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        let look = stage.camera();
        let camera = stage.apply(|c| c.spawn_camera(look));
        for tonemapping in CURVES {
            for ev in [-17.0f32, -8.0, -3.3, 0.0, 6.1, 14.9, 15.0, 17.0, 24.0, 31.0] {
                let exposure = Exposure::Ev100(ev);
                let nits = 0.18 / exposure.factor();
                stage.apply(|c| {
                    c.set_environment(even(gray(nits)));
                    c.update_camera(
                        camera,
                        Camera {
                            exposure,
                            tonemapping,
                            ..look
                        },
                    );
                });
                let picture = stage.picture();
                if !draws(&adapter) {
                    continue;
                }
                let right = if tonemapping == Tonemapping::None {
                    118.0
                } else {
                    117.65
                };
                for mean in mean(&picture) {
                    let near = (mean - right).abs() < 0.2;
                    assert!(near, "{tonemapping:?} at {ev}: {mean}");
                }
            }
        }
    }
}

/// The light of lamps, the Sun, the sky, emissive materials and fog follows the exposure alike: the same
/// scene a thousand times brighter, seen by a camera set for it, is the same picture.
#[test]
fn all_light_is_in_the_same_unit() {
    for adapter in adapters() {
        let mut pictures = Vec::new();
        for power in [0, 10] {
            let scale = 2f32.powi(power);
            let mut stage = Stage::new(&adapter, 1);
            let camera = Camera {
                exposure: Exposure::Linear(1.0 / 512.0 / scale),
                ..stage.camera()
            };
            stage.apply(|c| {
                let mesh = c.add_mesh(MeshData::sphere(0.9, 24, 16).unwrap());
                for (x, emissive) in [(-1.0, 0.0), (1.0, 300.0)] {
                    let material = c.add_material(MaterialDesc {
                        emissive: LinearRgba::rgb(emissive, emissive * 0.5, 0.0).scaled(scale),
                        ..MaterialDesc::default()
                    });
                    let at = LargeTransform::from_translation(DVec3::new(x, 0.0, -4.0));
                    let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at));
                }
                let _ = c.spawn_light(Light::Directional(DirectionalLight {
                    illuminance: 700.0 * scale,
                    ..DirectionalLight::default()
                }));
                let _ = c.spawn_light(Light::Point(PointLight {
                    position: DVec3::new(0.0, 1.0, -2.5),
                    lumens: 9_000.0 * scale,
                    range: 20.0,
                    ..PointLight::default()
                }));
                let mut environment = even(LinearRgba::rgb(60.0, 90.0, 150.0).scaled(scale));
                environment.fog = Some(Fog::from_visibility(30.0));
                c.set_environment(environment);
                let _ = c.spawn_camera(camera);
            });
            pictures.push(stage.picture());
        }
        assert!(pictures[0] == pictures[1]);
        if draws(&adapter) {
            assert!(pictures[0].chunks(4).any(|p| p[..3] != pictures[0][..3]));
        }
    }
}

/// An unlit material, the color of the background and the UI are colors for the display, whatever the
/// exposure and the curve.
#[test]
fn colors_for_the_display_stay_as_they_are() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        let look = Camera {
            background: Background::Color(LinearRgba::rgb(0.05, 0.4, 0.9)),
            ..stage.camera()
        };
        let camera = stage.apply(|c| {
            let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
            let material = c.add_material(MaterialDesc {
                base_color: LinearRgba::rgb(0.8, 0.3, 0.02),
                unlit: true,
                ..MaterialDesc::default()
            });
            let at = LargeTransform::from_translation(DVec3::new(-1.0, 0.0, -4.0));
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at));
            let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
            let mut frame = UiFrame::new(look.target);
            let color = ui_color(LinearRgba::new(0.2, 0.9, 0.5, 0.7));
            let corners = [(60.0, 20.0), (120.0, 20.0), (120.0, 90.0), (60.0, 90.0)]
                .map(|(x, y)| UiVertex::new(Vec2::new(x, y), Vec2::ZERO, color));
            let shape = &[0, 1, 2, 0, 2, 3];
            frame
                .push_mesh(UiTexture::White, None, &corners, shape)
                .unwrap();
            c.set_ui(frame);
            c.spawn_camera(look)
        });
        let mut pictures = Vec::new();
        for tonemapping in CURVES {
            for exposure in [Exposure::Ev100(15.0), Exposure::Ev100(2.0)] {
                stage.apply(|c| {
                    c.update_camera(
                        camera,
                        Camera {
                            tonemapping,
                            exposure,
                            ..look
                        },
                    );
                });
                pictures.push(stage.picture());
            }
        }
        for (i, picture) in pictures.iter().enumerate() {
            assert!(*picture == pictures[0], "look {i}");
        }
        if draws(&adapter) {
            // The cube, the background and the UI over it.
            let at = |x: u32, y: u32| &pictures[0][((y * SIZE + x) * 4) as usize..][..3];
            assert_eq!(at(33, 64), [231, 149, 39]);
            assert_eq!(at(10, 10), [63, 170, 243]);
            assert_ne!(at(100, 60), at(10, 10));
        }
    }
}

/// Four views at once show what each of them shows alone in its part of the target.
#[test]
fn views_with_other_settings_leave_each_other_alone() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2);
        let looks: [Camera; 4] = [0, 1, 2, 3].map(|n: u8| {
            let corner = Vec2::new(f32::from(n % 2), f32::from(n / 2)) * 0.5;
            Camera {
                viewport: Some(Rect::from_min_size(corner, Vec2::splat(0.5))),
                order: i32::from(n),
                ..look(stage.camera(), n)
            }
        });
        let cameras: Vec<CameraId> = stage.apply(|c| {
            scenery(c);
            looks.map(|look| c.spawn_camera(look)).to_vec()
        });
        let together = stage.picture();
        for (n, shown) in looks.iter().enumerate() {
            stage.apply(|c| {
                for (m, id) in cameras.iter().enumerate() {
                    let active = n == m;
                    c.update_camera(*id, Camera { active, ..looks[m] });
                }
            });
            let alone = stage.picture();
            assert!(quarter(&together, n) == quarter(&alone, n), "{shown:?}");
            for m in (0..4).filter(|m| *m != n && draws(&adapter)) {
                assert!(quarter(&together, n) != quarter(&together, m));
            }
        }
    }
}

/// A render texture gets the same picture as a surface.
#[test]
fn render_textures_have_the_curves_too() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        let look = look(stage.camera(), 3);
        assert_eq!(look.tonemapping, Tonemapping::AgX);
        let texture = stage.apply(|c| {
            scenery(c);
            let texture = c.add_render_texture(RenderTextureDesc::new(SIZE, SIZE));
            let _ = c.spawn_camera(look);
            let _ = c.spawn_camera(Camera {
                target: RenderTarget::Texture(texture),
                ..look
            });
            texture
        });
        let picture = stage.picture();
        assert!(stage.renderer.read_render_texture(texture).unwrap() == picture);
    }
}

/// The linear image of a view is in nits, whatever the camera is set to.
#[test]
fn a_capture_is_in_nits() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        let mut stage = Stage::new(adapter, 1);
        let look = stage.camera();
        let light = LinearRgba::rgb(3.0, 700.0, 21_000.0);
        let camera = stage.apply(|c| {
            c.set_environment(even(light));
            c.spawn_camera(look)
        });
        for ev in [2.0, 9.7, 16.0, 25.0] {
            let exposure = Exposure::Ev100(ev);
            stage.apply(|c| c.update_camera(camera, Camera { exposure, ..look }));
            let image = stage.capture();
            assert_eq!((image.width, image.height), (SIZE, SIZE));
            let texel: Vec<f32> = image.pixels[..8]
                .chunks(2)
                .map(|bits| half([bits[0], bits[1]]))
                .collect();
            for (got, right) in texel.iter().zip([light.r, light.g, light.b, 1.0]) {
                // The smallest steps of a half float are 2^-24 of what is shown white.
                let step = 2.0 / Exposure::Ev100(ev).factor() / 16_777_216.0;
                let near = (got - right).abs() < right * 2.0e-3 + step;
                assert!(near, "{ev}: {texel:?}");
            }
        }
    }
}

/// An exposure that is no number shows the scene with the default one, and says so.
#[test]
fn an_exposure_that_is_no_number_is_replaced() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        let look = stage.camera();
        let camera = stage.apply(|c| {
            scenery(c);
            c.spawn_camera(look)
        });
        let right = stage.picture();
        let broken = PhysicalCamera {
            aperture: 0.0,
            ..PhysicalCamera::default()
        };
        for exposure in [
            Exposure::Ev100(f32::NAN),
            Exposure::Ev100(f32::NEG_INFINITY),
            Exposure::Linear(-1.0),
            Exposure::Physical(broken),
        ] {
            stage.apply(|c| c.update_camera(camera, Camera { exposure, ..look }));
            let report = stage.frame();
            let told = |w: &RenderWarning| format!("{w:?}").contains("exposure");
            assert!(report.warnings.iter().any(told), "{exposure:?}");
            assert!(stage.renderer.read_surface(stage.surface).unwrap() == right);
        }
        // Black is an exposure.
        let exposure = Exposure::Linear(0.0);
        stage.apply(|c| c.update_camera(camera, Camera { exposure, ..look }));
        let _ = stage.picture();
    }
}

/// Curves, exposures and fog that change in every frame: the same on any number of workers, after a lost
/// device and in a replay.
#[test]
fn runs_are_the_same() {
    for adapter in adapters() {
        let start = |workers| {
            let mut stage = Stage::new(&adapter, workers);
            let look = stage.camera();
            let camera = stage.apply(|c| {
                scenery(c);
                c.spawn_camera(look)
            });
            (stage, camera, look)
        };
        let play = |workers, loses: bool| -> Vec<Vec<u8>> {
            let (mut stage, camera, base) = start(workers);
            let frame = |step: u8| {
                stage.apply(|c| c.update_camera(camera, look(base, step)));
                if loses && step == 5 {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                stage.picture()
            };
            (0..10).map(frame).collect()
        };
        let first = play(1, false);
        for (workers, loses) in [(2, false), (4, false), (1, true)] {
            assert!(play(workers, loses) == first, "{workers} workers, {loses}");
        }

        let (mut live, camera, base) = start(1);
        live.renderer.start_recording();
        for step in 0..10 {
            live.renderer.record_input(&[step]).unwrap();
            live.apply(|c| c.update_camera(camera, look(base, step)));
            live.frame();
        }
        let bytes = live.renderer.finish_recording().unwrap().write().unwrap();
        let recording = FrameRecorder::read(&bytes).unwrap();
        // One stop more is another run.
        for (more, same) in [(0.0, true), (1.0, false)] {
            let (mut other, camera, base) = start(4);
            let result = recording.replay(&mut other.renderer, &other.pool, |renderer, frame| {
                for event in &frame.events {
                    if let pragma_renderer::core::ReplayEvent::Payload(step) = event {
                        let mut camera_now = look(base, step[0]);
                        camera_now.exposure_compensation += more;
                        let mut commands = renderer.commands();
                        commands.update_camera(camera, camera_now);
                        renderer.apply(commands)?;
                    }
                }
                Ok(())
            });
            assert_eq!(result.is_ok(), same, "{:?}", result.err());
        }
    }
}
