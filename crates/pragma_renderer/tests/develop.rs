//! An exposure that follows the light (DECISIONS.md #180), places brought nearer to each other (#181) and bloom
//! (#182), against the formulas of their documentation, worked out here from the light of the scene. On every
//! GPU adapter there is; what needs no picture also on the null backend.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    AutoExposure, ExposureCurve, FrameInput, FrameReport, LargeTransform, LinearRgba, MaterialDesc,
    MaterialId, MeshData, RenderFeature, RenderResolution, RenderSettings, RenderTarget,
    RenderWarning, Renderer, RendererDescriptor, SceneCommands, SurfaceDesc, SurfaceId,
    Tonemapping,
};
use pragma_renderer::d3::{
    Atmosphere, Background, Camera, CameraId, DirectionalLight, Environment, Exposure, Light,
    LightSettings, MeshInstance, PointLight, Projection, QualityStates, Scene3d, Scene3dCommands,
    Sky, SpotLight, Surroundings,
};
use pragma_renderer::post::{BloomSettings, Develop, LocalExposureSettings, Upscale};
use pragma_renderer::pragma_math::{DVec3, Quat, Rect, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIZE: u32 = 128;
/// One layer, and the mean of all of the picture.
const PLAIN: AutoExposure = AutoExposure {
    min_ev: -4.0,
    max_ev: 16.0,
    low: 0.0,
    high: 1.0,
    center: 0.0,
    to_light: 0.5,
    to_dark: 2.0,
    quick: 0.1,
    quick_range: 0.0,
    protect_highlights: 0.0,
    curve: ExposureCurve::FULL,
};
const STEP: f32 = 1.0 / 20.0;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    _executor: Executor,
    input: FrameInput,
    draws: bool,
    camera: (CameraId, Camera),
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize, develops: bool) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let mut features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene3d::new().with_executor(&executor)),
            Box::new(Upscale::new()),
        ];
        if develops {
            features.push(Box::new(Develop::new()));
        }
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let camera = Camera {
            // One unit for each pixel, from the lower left corner.
            position: DVec3::new(f64::from(SIZE) * 0.5, f64::from(SIZE) * 0.5, 10.0),
            projection: Projection::Orthographic {
                height: SIZE as f32,
                near: 0.1,
                far: 100.0,
            },
            exposure: Exposure::Auto(PLAIN),
            exposure_compensation: 2.0,
            tonemapping: Tonemapping::None,
            background: Background::Sky,
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let mut commands = renderer.commands();
        let id = commands.spawn_camera(camera);
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            surface,
            pool,
            _executor: executor,
            input: FrameInput::fixed(0, STEP),
            draws: adapter.info().backend != Backend::Null,
            camera: (id, camera),
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn look(&mut self, change: impl FnOnce(&mut Camera)) {
        change(&mut self.camera.1);
        let (id, camera) = self.camera;
        self.apply(|c| c.update_camera(id, camera));
    }

    fn light(&mut self, nits: f32) {
        self.apply(|c| c.set_environment(even(nits)));
    }

    /// Something that shines, from one corner to the other, in pixels.
    fn shine(&mut self, from: [f32; 2], to: [f32; 2], nits: f32) -> MaterialId {
        self.apply(|c| {
            let mesh = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
            let material = c.add_material(shining(nits));
            let middle = |i: usize| f64::from(from[i] + to[i]) * 0.5;
            let place = LargeTransform::new(
                DVec3::new(middle(0), middle(1), 0.0),
                Quat::IDENTITY,
                Vec3::new(to[0] - from[0], to[1] - from[1], 1.0),
            );
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
            material
        })
    }

    fn set(&mut self, bloom: Option<BloomSettings>, local: Option<LocalExposureSettings>) {
        let mut settings = RenderSettings::default();
        settings.set(bloom.unwrap_or_default());
        settings.set(local.unwrap_or_default());
        self.renderer.apply_settings(settings).unwrap();
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(STEP);
        assert!(report.presented() && report.quarantined.is_empty());
        report
    }

    /// A frame without a warning and what it shows.
    fn picture(&mut self) -> Vec<u8> {
        let report = self.frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        self.renderer.read_surface(self.surface).unwrap()
    }

    /// The same as display values.
    fn shown(&mut self) -> Vec<f64> {
        self.picture().chunks(4).map(|p| linear(p[1])).collect()
    }

    /// The exposure value of the next frame, from what it shows of `nits` in a pixel.
    fn ev(&mut self, pixel: [u32; 2], nits: f64) -> f64 {
        let shown = self.shown()[at(pixel)];
        assert!((0.02..0.98).contains(&shown), "{shown}");
        let compensation = f64::from(self.camera.1.exposure_compensation);
        (nits / (1.2 * shown)).log2() + compensation
    }
}

/// `y` from below, as the world has it.
fn at([x, y]: [u32; 2]) -> usize {
    ((SIZE - 1 - y) * SIZE + x) as usize
}

fn linear(byte: u8) -> f64 {
    let c = f64::from(byte) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn gray(value: f32) -> LinearRgba {
    LinearRgba::rgb(value, value, value)
}

fn shining(nits: f32) -> MaterialDesc {
    MaterialDesc {
        base_color: LinearRgba::BLACK,
        emissive: gray(nits),
        // It mirrors little of what is around.
        roughness: 1.0,
        ..MaterialDesc::default()
    }
}

/// A sky that is the same everywhere, in nits.
fn even(nits: f32) -> Environment {
    Environment {
        sky: Sky {
            zenith: gray(nits),
            horizon: gray(nits),
            ground: gray(nits),
        },
        ..Environment::default()
    }
}

/// What a light meter says to a wall of so many nits: `log2(L · 100 / 12.5)`.
fn meter(nits: f64) -> f64 {
    (nits * 100.0 / 12.5).log2()
}

/// From starlight to snow in the sun, at once in the first frame of a camera and in the first after a cut.
#[test]
fn even_light() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter, 1, true);
        for (cut, nits) in (0..).zip([0.02f32, 0.7, 33.0, 250.0, 7_000.0]) {
            stage.light(nits);
            stage.look(|camera| camera.cuts = cut);
            let expected = meter(f64::from(nits));
            for _ in 0..3 {
                let found = stage.ev([9, 70], f64::from(nits));
                assert!(
                    (found - expected).abs() < 0.03,
                    "{nits}: {found}, not {expected}"
                );
            }
        }
        // Not farther than it may.
        stage.light(100.0);
        stage.look(|camera| {
            camera.cuts = 10;
            camera.exposure = Exposure::Auto(AutoExposure {
                min_ev: 10.0,
                ..PLAIN
            });
        });
        assert!((stage.ev([9, 9], 100.0) - 10.0).abs() < 0.03);
        // Of a night only a part is made up for: 4 stops less at -8, by degrees from 2 on.
        stage.light(0.03125);
        stage.look(|camera| {
            camera.cuts = 11;
            camera.exposure = Exposure::Auto(AutoExposure {
                curve: ExposureCurve {
                    ev: [-8.0, 2.0, 5.0, 9.0],
                    stops: [-4.0, 0.0, 0.0, 0.0],
                },
                ..PLAIN
            });
        });
        let expected = -2.0 + 4.0 * 0.4;
        let found = stage.ev([9, 9], 0.03125);
        assert!((found - expected).abs() < 0.04, "{found} {expected}");
    }
}

/// A day under the sky of air, on a plain with a card of gray: the exposure value that the meter alone gives,
/// and by how many stops the picture is brighter than that with `curve`.
fn day(adapter: &Adapter, degrees: f32, curve: ExposureCurve) -> (f64, f64) {
    let mut stage = Stage::new(adapter, 1, true);
    stage.apply(|c| {
        c.set_environment(Environment {
            atmosphere: Some(Atmosphere::default()),
            surroundings: Surroundings::Sky,
            ..Environment::default()
        });
        let up = degrees.to_radians();
        let _ = c.spawn_light(Light::Directional(DirectionalLight {
            direction: -Vec3::new(0.6 * up.cos(), up.sin(), 0.8 * up.cos()),
            illuminance: Atmosphere::SUN,
            ..DirectionalLight::default()
        }));
        let plain = c.add_mesh(MeshData::plane(Vec2::splat(4_000.0)).unwrap());
        let card = c.add_material(MaterialDesc {
            base_color: gray(0.18),
            roughness: 1.0,
            ..MaterialDesc::default()
        });
        let _ = c.spawn_mesh(MeshInstance::new(plain, card, LargeTransform::IDENTITY));
    });
    let auto = |curve| {
        Exposure::Auto(AutoExposure {
            min_ev: -14.0,
            max_ev: 18.0,
            curve,
            ..PLAIN
        })
    };
    stage.look(|camera| {
        camera.position = DVec3::new(0.0, 1.7, 0.0);
        camera.projection = Projection::default();
        camera.exposure = auto(ExposureCurve::FULL);
        camera.exposure_compensation = 1.0;
    });
    // The light of the card, from a picture with an exposure that is known.
    let pixel = at([64, 10]);
    let first = stage.shown()[pixel];
    let mut known = 0.0;
    for ev in -14..18 {
        stage.look(|camera| {
            camera.exposure = Exposure::Ev100(ev as f32);
            camera.cuts += 1;
        });
        let shown = stage.shown()[pixel];
        if (0.2..0.6).contains(&shown) {
            known = f64::from(ev) + (shown / first).log2();
            break;
        }
    }
    stage.look(|camera| {
        camera.exposure = auto(curve);
        camera.cuts += 1;
    });
    (known, (stage.shown()[pixel] / first).log2())
}

/// Noon, sunset, dusk and night: each is darker than the one before, by the stops of the default curve, and with
/// the full compensation they are all the same.
#[test]
fn a_day_gets_darker() {
    let default = AutoExposure::default().curve;
    for adapter in gpu::gpu_adapters() {
        let mut before = f64::INFINITY;
        // The height of the sun, and about what a meter shows: `docs/light-reference.md`.
        for (sun, light) in [(50.0, 15.2), (0.0, 10.7), (-6.0, 2.8), (-30.0, -8.9)] {
            let (ev, full) = day(&adapter, sun, ExposureCurve::FULL);
            assert!(
                (ev - light).abs() < 0.3 && full.abs() < 0.02,
                "{sun}: {ev}, {full}"
            );
            let (_, brighter) = day(&adapter, sun, default);
            let expected = f64::from(default.at(ev as f32));
            println!(
                "sun at {sun}: exposure value {ev:.2}, {brighter:.2} stops, {expected:.2} by the curve"
            );
            assert!(
                (brighter - expected).abs() < 0.06,
                "{sun}: {brighter}, not {expected}"
            );
            assert!(brighter < before - 0.7, "{sun}: {brighter} after {before}");
            before = brighter;
        }
    }
}

/// What a camera takes for a curve.
#[test]
fn curves() {
    let with = |ev, stops| AutoExposure {
        curve: ExposureCurve { ev, stops },
        ..AutoExposure::default()
    };
    let stops = [-2.0, -1.0, 0.0, 0.5];
    assert!(with([-8.0, 0.0, 8.0, 14.0], stops).validate().is_ok());
    for (ev, stops) in [
        ([-8.0, 0.0, 0.0, 14.0], stops),
        ([-8.0, 0.0, 14.0, 8.0], stops),
        ([-8.0, 0.0, 8.0, 31.0], stops),
        ([-8.0, 0.0, f32::NAN, 14.0], stops),
        ([-8.0, 0.0, 8.0, 14.0], [-2.0, f32::NAN, 0.0, 0.5]),
        // A little more light would give a darker picture.
        ([-8.0, 0.0, 1.0, 14.0], [-2.0, -2.0, 0.0, 0.5]),
    ] {
        assert!(with(ev, stops).validate().is_err(), "{ev:?} {stops:?}");
    }
}

/// After the light changed the slow layer goes to it as a capacitor does, faster to more light than to less, and
/// the quick one leaves it by no more than its range.
#[test]
fn two_layers() {
    for adapter in gpu::gpu_adapters() {
        for (range, from, to) in [
            (0.0f32, 40.0f32, 640.0f32),
            (0.0, 640.0, 40.0),
            (1.0, 40.0, 640.0),
        ] {
            let auto = AutoExposure {
                quick_range: range,
                ..PLAIN
            };
            let mut stage = Stage::new(&adapter, 1, true);
            stage.look(|camera| {
                camera.exposure = Exposure::Auto(auto);
                camera.exposure_compensation = 0.0;
            });
            stage.light(from);
            let _ = stage.picture();
            stage.light(to);
            let (mut slow, aim) = (meter(f64::from(from)), meter(f64::from(to)));
            let mut quick = slow;
            let seconds = if to > from {
                auto.to_light
            } else {
                auto.to_dark
            };
            let part = |seconds: f32| 1.0 - (-f64::from(STEP) / f64::from(seconds)).exp();
            for frame in 0..24 {
                let range = f64::from(range);
                slow += (aim - slow) * part(seconds);
                quick += (aim.clamp(slow - range, slow + range) - quick) * part(auto.quick);
                quick = quick.clamp(slow - range, slow + range);
                let shown = stage.shown()[at([64, 64])];
                let expected = f64::from(to) / (1.2 * quick.exp2());
                if expected < 0.98 && expected > 0.01 {
                    let away = (shown / expected).log2();
                    assert!(away.abs() < 0.07, "{frame}: {shown} is not {expected}");
                }
            }
            // By then it has left the slow one behind, or there is one alone.
            assert!(range == 0.0 || quick > slow + 0.01);
        }
    }
}

/// Dark corners and lamps do not count, and what is in the middle counts more. Where the brightest would be lost
/// the picture gets darker, but no more than it may.
#[test]
fn what_counts() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter, 1, true);
        stage.light(100.0);
        // A quarter is as good as black, and a sixteenth very bright.
        let _ = stage.shine([0.0, 0.0], [64.0, 64.0], 0.01);
        let lamp = stage.shine([96.0, 96.0], [128.0, 128.0], 50_000.0);
        let mut cuts = 0;
        let mut found = |stage: &mut Stage, auto: AutoExposure| {
            cuts += 1;
            stage.look(|camera| {
                camera.exposure = Exposure::Auto(auto);
                camera.cuts = cuts;
                camera.exposure_compensation = 0.0;
            });
            stage.ev([20, 100], 100.0)
        };
        let middle = AutoExposure {
            low: 0.3,
            high: 0.9,
            ..PLAIN
        };
        let ev = found(&mut stage, middle);
        assert!((ev - meter(100.0)).abs() < 0.1, "{ev}");
        // All of it: the mean of the logarithms.
        let mean = (meter(0.01) * 4.0 + meter(50_000.0) + meter(100.0) * 11.0) / 16.0;
        stage.look(|camera| camera.exposure_compensation = 0.0);
        let all = found(&mut stage, PLAIN);
        assert!((all - mean).abs() < 0.1, "{all} is not {mean}");
        // The lamp is 9 stops over the rest, of which 4 are shown: so much too dark that it stops at 1.5.
        let protects = AutoExposure {
            protect_highlights: 1.5,
            ..middle
        };
        let ev = found(&mut stage, protects);
        assert!((ev - meter(100.0) - 1.5).abs() < 0.1, "{ev}");
        // Another, 5 stops over it: one stop is enough.
        stage.apply(|c| c.replace_material(lamp, shining(3_200.0)));
        let ev = found(&mut stage, protects) - meter(100.0);
        assert!((ev - 1.0).abs() < 0.2, "{ev}");
        // One that is not: nothing.
        stage.apply(|c| c.replace_material(lamp, shining(800.0)));
        let ev = found(&mut stage, protects);
        assert!((ev - meter(100.0)).abs() < 0.1, "{ev}");
        // More of the middle, where the dark quarter has a corner and the lamp has none.
        let _ = stage.shine([32.0, 32.0], [96.0, 96.0], 400.0);
        let even = found(&mut stage, PLAIN);
        let center = found(
            &mut stage,
            AutoExposure {
                center: 1.0,
                ..PLAIN
            },
        );
        assert!(center > even + 0.5, "{center} {even}");
    }
}

/// The same frames give the same pictures, whoever works on them and whatever was before the camera; what has
/// no light of a scene shows as it always did; a lost device and a camera that was away start anew.
#[test]
fn the_same_every_time() {
    for adapter in adapters() {
        let run = |workers: usize, lost: bool| {
            let mut stage = Stage::new(&adapter, workers, true);
            stage.set(
                Some(BloomSettings {
                    enabled: true,
                    ..BloomSettings::default()
                }),
                Some(LocalExposureSettings {
                    enabled: true,
                    ..LocalExposureSettings::default()
                }),
            );
            stage.look(|camera| camera.exposure = Exposure::Auto(AutoExposure::default()));
            let _ = stage.shine([10.0, 20.0], [50.0, 90.0], 3_000.0);
            let mut pictures = Vec::new();
            for step in 0..12u8 {
                stage.light(20.0 * f32::from(1 + step % 5));
                stage.look(|camera| camera.cuts = u32::from(step / 6));
                if lost && step == 6 {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                let picture = stage.picture();
                if stage.draws {
                    pictures.push(picture);
                }
            }
            pictures
        };
        let first = run(1, false);
        assert!(first == run(3, false));
        // It is lost where the camera cuts, which forgets as much.
        assert!(first == run(1, true));
    }
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter, 1, true);
        stage.light(50.0);
        let _ = stage.picture();
        stage.look(|camera| camera.active = false);
        stage.light(800.0);
        for _ in 0..8 {
            let _ = stage.renderer.render(&stage.pool, &stage.input).unwrap();
        }
        stage.look(|camera| camera.active = true);
        let found = stage.ev([5, 5], 800.0);
        assert!((found - meter(800.0)).abs() < 0.03, "{found}");
        // A color for the background is a color of the display.
        let color = |stage: &mut Stage, exposure| {
            stage.look(|camera| {
                camera.background = Background::Color(LinearRgba::rgb(0.2, 0.5, 0.7));
                camera.exposure = exposure;
            });
            stage.picture()
        };
        let auto = color(&mut stage, Exposure::Auto(PLAIN));
        assert!(auto == color(&mut stage, Exposure::Ev100(9.0)));
    }
}

/// Without any of the three there is no pass of it and the picture is that of a renderer without the feature. An
/// exposure that nothing measures is the middle one, and the report says so.
#[test]
fn turned_off() {
    for adapter in adapters() {
        let mut with = Stage::new(&adapter, 1, true);
        let mut without = Stage::new(&adapter, 1, false);
        for stage in [&mut with, &mut without] {
            stage.light(100.0);
            let _ = stage.shine([10.0, 20.0], [50.0, 90.0], 3_000.0);
            stage.look(|camera| camera.exposure = Exposure::Ev100(9.0));
        }
        assert!(with.picture() == without.picture());
        assert_eq!(
            with.frame().counters.passes,
            without.frame().counters.passes
        );
        // On, and changing nothing.
        with.set(
            Some(BloomSettings {
                enabled: true,
                intensity: 0.0,
                ..BloomSettings::default()
            }),
            Some(LocalExposureSettings {
                enabled: true,
                shadows: 0.0,
                highlights: 0.0,
            }),
        );
        assert!(with.picture() == without.picture());
        without.look(|camera| camera.exposure = Exposure::Auto(PLAIN));
        let _ = without.frame();
        let report = without.frame();
        assert!(
            matches!(
                &report.warnings[..],
                [RenderWarning::Feature {
                    feature: "output",
                    ..
                }]
            ),
            "{:?}",
            report.warnings
        );
        let middle = without.renderer.read_surface(without.surface).unwrap();
        without.look(|camera| camera.exposure = Exposure::Ev100(6.0));
        let _ = without.frame();
        assert!(middle == without.picture());
        // Numbers that make no sense.
        with.look(|camera| {
            camera.exposure = Exposure::Auto(AutoExposure {
                low: 0.9,
                high: 0.1,
                ..PLAIN
            });
        });
        let report = with.frame();
        assert!(!report.warnings.is_empty());
        for bloom in [-0.1, 1.5, f32::NAN] {
            let mut settings = RenderSettings::default();
            settings.set(BloomSettings {
                intensity: bloom,
                ..BloomSettings::default()
            });
            assert!(with.renderer.apply_settings(settings).is_err());
            let mut settings = RenderSettings::default();
            settings.set(LocalExposureSettings {
                shadows: bloom,
                ..LocalExposureSettings::default()
            });
            assert!(with.renderer.apply_settings(settings).is_err());
        }
    }
}

/// Bloom takes light from where it is and gives as much to what is around, the less the farther away; an even
/// picture stays as it is.
#[test]
fn bloom_keeps_the_light() {
    let bloom = BloomSettings {
        enabled: true,
        intensity: 0.5,
        width: 0.6,
        limit: 60_000.0,
    };
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter, 1, true);
        stage.look(|camera| {
            camera.exposure = Exposure::Linear(1.0);
            camera.exposure_compensation = 0.0;
        });
        stage.light(0.4);
        let plain = stage.picture();
        stage.set(Some(bloom), None);
        let same = stage.picture();
        let away = plain.iter().zip(&same).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(away <= Some(1), "{away:?}");
        // A bright square in the dark.
        stage.light(0.0);
        let _ = stage.shine([56.0, 56.0], [72.0, 72.0], 0.9);
        stage.set(None, None);
        let sharp = stage.shown();
        stage.set(Some(bloom), None);
        let soft = stage.shown();
        let sum = |picture: &[f64]| picture.iter().sum::<f64>();
        let part = sum(&soft) / sum(&sharp);
        assert!((part - 1.0).abs() < 0.06, "{part}");
        assert!(soft[at([64, 64])] < 0.9 * sharp[at([64, 64])]);
        let right = [76, 84, 100, 120].map(|x| soft[at([x, 64])]);
        assert!(right.is_sorted_by(|a, b| a > b), "{right:?}");
        // The same to all sides.
        for (a, b) in [
            ([76, 64], [51, 64]),
            ([64, 84], [64, 43]),
            ([84, 64], [64, 84]),
        ] {
            assert!((soft[at(a)] - soft[at(b)]).abs() < 0.004);
        }
        // A light of which no more than the limit counts.
        stage.set(
            Some(BloomSettings {
                limit: 1.0,
                ..bloom
            }),
            None,
        );
        let few = stage.shown()[at([80, 64])];
        let lamp = stage.shine([56.0, 56.0], [72.0, 72.0], 1.0);
        stage.apply(|c| c.replace_material(lamp, shining(9_000.0)));
        let many = stage.shown()[at([80, 64])];
        // By its limit, and by its edge that is taken as bright as it.
        assert!((1.0..1.5).contains(&(many / few)), "{many} {few}");
    }
}

/// Two halves of a picture come nearer to its middle by the part that the settings say, and what is in each of
/// them keeps its contrast.
#[test]
fn places_nearer_to_each_other() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter, 1, true);
        stage.look(|camera| {
            camera.exposure = Exposure::Linear(1.0);
            camera.exposure_compensation = 0.0;
        });
        // 0.18 is the middle: one half 3 stops below, one 1.5 above.
        let (dark, bright) = (0.18 / 8.0, 0.18 * 2.0f32.powf(1.5));
        stage.light(bright);
        let _ = stage.shine([0.0, 0.0], [64.0, 128.0], dark);
        // A small thing in the dark half, half a stop brighter.
        let _ = stage.shine([30.0, 60.0], [34.0, 64.0], dark * 1.414);
        let (left, small, right) = (at([12, 30]), at([32, 62]), at([110, 30]));
        let before = stage.shown();
        for (shadows, highlights) in [(0.5f32, 0.0f32), (0.0, 0.5), (0.4, 0.8)] {
            stage.set(
                None,
                Some(LocalExposureSettings {
                    enabled: true,
                    shadows,
                    highlights,
                }),
            );
            let after = stage.shown();
            let stops = |pixel: usize| (after[pixel] / before[pixel]).log2();
            let expected = [3.0 * f64::from(shadows), -1.5 * f64::from(highlights)];
            assert!(
                (stops(left) - expected[0]).abs() < 0.12,
                "{} {expected:?}",
                stops(left)
            );
            assert!(
                (stops(right) - expected[1]).abs() < 0.12,
                "{} {expected:?}",
                stops(right)
            );
            // The thing goes with what is around it.
            assert!((stops(small) - stops(left)).abs() < 0.2, "{}", stops(small));
            // No halo at the edge between the halves.
            for x in [58, 62, 63] {
                assert!((stops(at([x, 30])) - stops(left)).abs() < 0.15, "{x}");
            }
            for x in [64, 65, 70] {
                assert!((stops(at([x, 30])) - stops(right)).abs() < 0.15, "{x}");
            }
        }
    }
}

/// Frames until the scene has three quarters of the size.
fn scaled(stage: &mut Stage) {
    let drawn = |stage: &Stage| {
        let states = stage.renderer.frame_data::<QualityStates>();
        states.and_then(|states| Some(states.drawn(stage.camera.0)?.scene_size))
    };
    for _ in 0..200 {
        stage.frame();
        if drawn(stage) == Some((96, 96)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(drawn(stage), Some((96, 96)));
}

/// A smaller scene is brought to full size in the light that is shown, not in that of the middle of the range:
/// at noon an edge has nothing that is darker or brighter than both of its sides.
#[test]
fn edges_of_a_smaller_scene() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter, 1, true);
        // Of two colors: the lightest channel of the one is not that of the other.
        let blue = LinearRgba::rgb(3_000.0, 5_000.0, 9_000.0);
        stage.apply(|c| {
            c.set_environment(Environment {
                sky: Sky {
                    zenith: blue,
                    horizon: blue,
                    ground: blue,
                },
                ..Environment::default()
            });
            let mesh = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
            let material = c.add_material(MaterialDesc {
                emissive: LinearRgba::rgb(9_000.0, 5_000.0, 3_000.0),
                ..shining(0.0)
            });
            let place = LargeTransform::new(
                DVec3::new(64.0, 64.0, 0.0),
                Quat::from_rotation_z(0.3),
                Vec3::new(30.0, 300.0, 1.0),
            );
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
        });
        stage.look(|camera| {
            camera.exposure = Exposure::Auto(AutoExposure::default());
            camera.exposure_compensation = 1.0;
            camera.resolution = Some(RenderResolution::Scale(0.75));
        });
        scaled(&mut stage);
        for _ in 0..4 {
            stage.frame();
        }
        // Green is the same on both sides. Between them the tone curve takes a little of it, as with any exposure.
        let shown = stage.shown();
        let green = shown[at([64, 64])];
        assert!((0.1..0.9).contains(&green), "{green}");
        for (i, value) in shown.iter().enumerate() {
            assert!(
                (value / green - 1.0).abs() < 0.2,
                "{i}: {value}, not {green}"
            );
        }
    }
}

/// After a cut nothing is left of the light before it, not even in how a smaller scene is brought to full size:
/// the exposure is measured in that picture, and would keep it for seconds.
#[test]
fn a_cut_forgets_the_light() {
    for adapter in gpu::gpu_adapters() {
        let pictures = [0.01, 60_000.0].map(|before| {
            let mut stage = Stage::new(&adapter, 1, true);
            stage.look(|camera| {
                camera.exposure = Exposure::Auto(AutoExposure::default());
                camera.resolution = Some(RenderResolution::Scale(0.75));
            });
            stage.light(before);
            scaled(&mut stage);
            stage.light(1.0);
            for i in 0..8 {
                let x = 16.0 * i as f32;
                stage.shine([x, 8.0 + x * 0.5], [x + 5.0, 40.0 + x], 5_000.0);
            }
            stage.look(|camera| camera.cuts += 1);
            [(); 5].map(|()| stage.picture())
        });
        let [dark, bright] = &pictures;
        for (frame, (a, b)) in dark.iter().zip(bright).enumerate() {
            let differ = a.iter().zip(b).filter(|(a, b)| a != b).count();
            assert_eq!(differ, 0, "values of frame {frame} after the cut");
        }
    }
}

/// Lamps that nobody sees are left out, by what each view shows (DECISIONS.md #234): two views of one place, in one
/// of which the exposure follows a sky that gets darker by day and by night, and in the other it is fixed at that of
/// the night. No picture is more than a step from the one with all lamps, also with local exposure and after a cut.
#[test]
fn lamps_that_nobody_sees() {
    let run = |adapter: &Adapter, all: bool, local: bool| {
        let mut stage = Stage::new(adapter, 2, true);
        let mut settings = RenderSettings::default();
        settings.set(LightSettings {
            // So little that no lamp ends earlier by it.
            light_cutoff: if all { 0.0 } else { 1e-9 },
            ..LightSettings::default()
        });
        settings.set(LocalExposureSettings {
            enabled: local,
            ..LocalExposureSettings::default()
        });
        stage.renderer.apply_settings(settings).unwrap();
        let view = |from: f32| Rect::from_min_max(Vec2::new(from, 0.0), Vec2::new(from + 0.5, 1.0));
        stage.look(|camera| {
            camera.position = DVec3::new(0.0, 5.0, 12.0);
            camera.rotation = Quat::from_rotation_x(-0.4);
            camera.projection = Projection::default();
            camera.exposure = Exposure::Auto(AutoExposure::default());
            camera.exposure_compensation = 0.0;
            camera.viewport = Some(view(0.0));
        });
        let night = Camera {
            exposure: Exposure::Ev100(1.0),
            viewport: Some(view(0.5)),
            ..stage.camera.1
        };
        stage.apply(|c| {
            let _ = c.spawn_camera(night);
            let ball = c.add_mesh(MeshData::sphere(1.0, 32, 16).unwrap());
            let cube = c.add_mesh(MeshData::cuboid(Vec3::new(40.0, 0.2, 40.0)).unwrap());
            for i in 0..10u8 {
                let material = c.add_material(MaterialDesc {
                    base_color: LinearRgba::rgb(0.7, 0.5, 0.3),
                    metallic: f32::from(i % 2),
                    roughness: 0.1 * f32::from(i),
                    ..MaterialDesc::default()
                });
                let at = DVec3::new(f64::from(i) * 1.2 - 5.4, 0.8, f64::from(i % 3) * 2.0);
                let mesh = if i == 9 { cube } else { ball };
                let at = if i == 9 { DVec3::ZERO } else { at };
                let _ = c.spawn_mesh(MeshInstance::new(
                    mesh,
                    material,
                    LargeTransform::new(at, Quat::IDENTITY, Vec3::splat(1.0)),
                ));
            }
            for i in 0..12u8 {
                let position = DVec3::new(
                    f64::from(i) - 6.0,
                    3.0 + f64::from(i % 4),
                    f64::from(i % 5) * 2.0 - 3.0,
                );
                let lumens = 3.0f32.powi(i32::from(i));
                let _ = c.spawn_light(if i % 2 == 0 {
                    Light::Point(PointLight {
                        position,
                        lumens,
                        range: 30.0,
                        ..PointLight::default()
                    })
                } else {
                    Light::Spot(SpotLight {
                        position,
                        lumens,
                        range: 30.0,
                        direction: Vec3::NEG_Y,
                        shadows: Some(0.1),
                        ..SpotLight::default()
                    })
                });
            }
        });
        (0..48u8)
            .map(|frame| {
                stage.light(3_000.0 * 0.75f32.powi(i32::from(frame)));
                stage.look(|camera| {
                    camera.position.x += 0.02;
                    camera.cuts = u32::from(frame / 20);
                });
                stage.frame();
                stage.renderer.read_surface(stage.surface).unwrap()
            })
            .collect::<Vec<_>>()
    };
    for adapter in gpu::gpu_adapters() {
        for local in [false, true] {
            let [some, all] = [false, true].map(|all| run(&adapter, all, local));
            let mut differ = [0; 2];
            for (frame, (some, all)) in some.iter().zip(&all).enumerate() {
                for (i, (a, b)) in some.iter().zip(all).enumerate() {
                    assert!(a.abs_diff(*b) <= 1, "value {i} of frame {frame}: {a}, {b}");
                    let right = i / 4 % SIZE as usize >= SIZE as usize / 2;
                    differ[usize::from(right)] += usize::from(a != b);
                }
            }
            // By rounding: so some are left out.
            assert!(differ.iter().all(|n| *n > 0), "{differ:?}");
            println!("{differ:?}");
        }
    }
}
