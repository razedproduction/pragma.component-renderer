//! Settings that change while frames are drawn (DECISIONS.md #207), on every GPU adapter there is and on the null
//! backend: no pipeline is made on the thread of a frame, and the picture is the one from before until all of it
//! is there.
#![cfg(all(feature = "2d", feature = "3d", feature = "post"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

#[path = "../examples/support/faces.rs"]
mod faces;
#[path = "../examples/support/field.rs"]
mod field;
#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;
#[path = "../examples/support/kinds.rs"]
mod kinds;
#[path = "../examples/support/lit.rs"]
mod lit;
#[path = "../examples/support/models/mod.rs"]
mod models;
#[path = "../examples/support/rooms.rs"]
#[allow(dead_code)]
mod rooms;
#[path = "../examples/support/sprites.rs"]
mod sprites;

use std::error::Error;
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    AlphaMode, AntiAliasing, AutoExposure, DeviceRequirements, FrameInput, FrameReport,
    LargeTransform, LinearRgba, MaterialDesc, MeshData, ObjectId, QualityLevel, RenderFeature,
    RenderResolution, RenderSettings, RenderTarget, RenderWarning, Renderer, RendererDescriptor,
    SceneCommands, SettingNeeds, SettingsState, SurfaceDesc, SurfaceId,
};
use pragma_renderer::d2::{Scene2d, Shadow2dSettings};
use pragma_renderer::d3::{
    AmbientOcclusion, AmbientOcclusionQuality, AmbientOcclusionSettings, Camera, DirectionalLight,
    Environment, Exposure, Light, MeshInstance, NightSky, PatternSettings, PbrSettings, PbrTier,
    PointLight, ProbeRefresh, ProbeSettings, Projection, Scene3d, Scene3dCommands, ShadowSettings,
    Surroundings, SurroundingsSettings,
};
use pragma_renderer::post::{BloomSettings, Develop, LocalExposureSettings, Smooth, Upscale};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

type Res<T> = Result<T, Box<dyn Error>>;

const SIZE: u32 = 64;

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
    adapter: Adapter,
    surface: SurfaceId,
    pool: ThreadPool,
    executor: Executor,
    input: FrameInput,
    /// Whether the test has more shadows than there is room for.
    starves: bool,
}

impl Stage {
    fn new(
        adapter: &Adapter,
        workers: usize,
        settings: RenderSettings,
        setup: impl FnOnce(&mut SceneCommands, RenderTarget) -> Res<()>,
    ) -> Self {
        Self::sized(adapter, workers, settings, (SIZE, SIZE), setup)
    }

    fn sized(
        adapter: &Adapter,
        workers: usize,
        settings: RenderSettings,
        size: (u32, u32),
        setup: impl FnOnce(&mut SceneCommands, RenderTarget) -> Res<()>,
    ) -> Self {
        let desc = RendererDescriptor::default();
        Self::described(adapter, &desc, workers, settings, size, setup)
    }

    fn described(
        adapter: &Adapter,
        desc: &RendererDescriptor<'_>,
        workers: usize,
        settings: RenderSettings,
        (width, height): (u32, u32),
        setup: impl FnOnce(&mut SceneCommands, RenderTarget) -> Res<()>,
    ) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene3d::new().with_lighting_inputs()),
            Box::new(AmbientOcclusion::new()),
            Box::new(Scene2d::new().unwrap()),
            Box::new(Upscale::new()),
            Box::new(Develop::new()),
            Box::new(Smooth::new()),
        ];
        let mut renderer = Renderer::new(adapter, desc, features).unwrap();
        renderer.set_executor(Some(executor.clone()));
        renderer.apply_settings(settings).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width,
                height,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut commands = renderer.commands();
        setup(&mut commands, RenderTarget::Surface(surface)).unwrap();
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            adapter: adapter.clone(),
            surface,
            pool,
            executor,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            starves: false,
        }
    }

    fn frame(&mut self) -> FrameReport {
        self.after(1.0 / 60.0)
    }

    /// A frame so many seconds after the last one.
    fn after(&mut self, delta: f32) -> FrameReport {
        self.input = self.input.next(delta);
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        assert!(report.presented());
        // Only a test that asks for less than usual has the first, and for what a view cannot have the second.
        let bad = |w: &&RenderWarning| {
            use RenderWarning::{ContentSkipped, LimitsReduced, SettingIgnored};
            let starved = matches!(w, ContentSkipped { kind: "shadow", .. });
            !matches!(w, LimitsReduced { .. } | SettingIgnored { .. }) && !(self.starves && starved)
        };
        assert_eq!(report.warnings.iter().find(bad), None);
        report
    }

    fn picture(&mut self) -> Vec<u8> {
        self.renderer.read_surface(self.surface).unwrap()
    }

    /// Until nothing comes any more: probes, lamps and pipelines take their time.
    fn rest(&mut self) -> Vec<u8> {
        let mut quiet = 0;
        let start = Instant::now();
        while quiet < 25 {
            let report = self.frame();
            let busy =
                report.counters.pipeline_compiles > 0 || self.renderer.compiling_pipelines() > 0;
            quiet = if busy { 0 } else { quiet + 1 };
            assert!(start.elapsed() < Duration::from_secs(60), "it never rests");
            std::thread::sleep(Duration::from_millis(1));
        }
        self.picture()
    }

    /// Goes to other settings. `still`: the picture is the same in each frame before them.
    fn change(&mut self, name: &str, settings: RenderSettings, still: bool) {
        self.after(0.0);
        let before = self.picture();
        self.renderer.apply_settings(settings).unwrap();
        let (start, mut waited) = (Instant::now(), 0);
        loop {
            let report = self.after(0.0);
            assert_eq!(report.counters.pipeline_stalls, 0, "{name}: frame {waited}");
            match report.settings {
                SettingsState::Waiting => {
                    assert!(self.renderer.coming_settings().is_some());
                    if still && draws(&self.adapter) {
                        assert!(
                            self.picture() == before,
                            "{name}: another picture too early"
                        );
                    }
                }
                SettingsState::Changed => break,
                state => panic!("{name}: {state:?}"),
            }
            waited += 1;
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "{name}: for ever"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(self.renderer.coming_settings().is_none());
        println!("{name}: {waited} frames, {:?}", start.elapsed());
        for at in 0..30 {
            let stalls = self.frame().counters.pipeline_stalls;
            assert_eq!(stalls, 0, "{name}: frame {at} with them");
        }
    }
}

/// Two rooms with a teapot and Suzanne in many materials, a leaf with holes and a pane of glass.
fn home(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let all = rooms::Rooms {
        still: true,
        pattern: true,
        shadows: true,
        probes: Some(ProbeRefresh::Once),
        layers: true,
        ..rooms::Rooms::default()
    };
    rooms::build(c, all)?;
    let pane = c.add_mesh(MeshData::cuboid(Vec3::new(1.0, 1.0, 0.02))?);
    for (at, alpha, opacity) in [
        ([-0.6, 1.6, 1.6], AlphaMode::Mask { cutoff: 0.5 }, 1.0),
        ([0.8, 1.7, 1.7], AlphaMode::Blend, 0.4),
    ] {
        let material = c.add_material(MaterialDesc {
            base_color: LinearRgba {
                a: opacity,
                ..LinearRgba::rgb(0.3, 0.5, 0.6)
            },
            alpha,
            ..MaterialDesc::default()
        });
        let at = LargeTransform::from_translation(DVec3::from_array(at));
        let _ = c.spawn_mesh(MeshInstance::new(pane, material, at));
    }
    c.set_environment(Environment {
        surroundings: Surroundings::Sky,
        ..Environment::default()
    });
    let (position, rotation, fov_y) = rooms::view();
    let _ = c.spawn_camera(Camera {
        position,
        rotation,
        projection: Projection::Perspective { fov_y, near: 0.1 },
        exposure: Exposure::Ev100(9.0),
        ..Camera::new(target)
    });
    Ok(())
}

/// Nothing of all that can be switched off.
fn bare() -> RenderSettings {
    let mut settings = RenderSettings::default();
    settings.set(ShadowSettings {
        enabled: false,
        ..ShadowSettings::default()
    });
    settings.set(Shadow2dSettings {
        enabled: false,
        ..Shadow2dSettings::default()
    });
    settings.set(SurroundingsSettings {
        enabled: false,
        ..SurroundingsSettings::default()
    });
    settings.set(ProbeSettings {
        enabled: false,
        ..rooms::settings()
    });
    settings.set(PatternSettings {
        enabled: false,
        ..PatternSettings::default()
    });
    settings
}

const ALONE: [&str; 4] = ["surroundings", "probes", "samples", "temporal"];

/// One thing after the other, each for the first time.
#[test]
fn nothing_is_made_on_the_thread_of_a_frame() {
    type Set = fn(&mut RenderSettings);
    let steps: [(&str, Set); 10] = [
        ("shadows", |s| {
            s.change::<ShadowSettings>(|s| s.enabled = true)
        }),
        ("occlusion", |s| {
            s.set(AmbientOcclusionSettings {
                quality: AmbientOcclusionQuality::Medium,
                ..AmbientOcclusionSettings::default()
            });
        }),
        ("surroundings", |s| {
            s.change::<SurroundingsSettings>(|s| s.enabled = true);
        }),
        ("patterns", |s| {
            s.change::<PatternSettings>(|s| s.enabled = true)
        }),
        ("probes", |s| {
            s.change::<ProbeSettings>(|s| s.enabled = true)
        }),
        ("bloom", |s| {
            s.change::<BloomSettings>(|s| s.enabled = true);
            s.change::<LocalExposureSettings>(|s| s.enabled = true);
        }),
        ("scale", |s| s.set(RenderResolution::Scale(0.5))),
        ("samples", |s| s.set(AntiAliasing::Msaa4)),
        ("high", |s| {
            // It needs something to mirror.
            s.change::<SurroundingsSettings>(|s| s.enabled = true);
            s.change::<PbrSettings>(|s| s.tier = PbrTier::High);
        }),
        ("temporal", |s| s.set(AntiAliasing::Temporal)),
    ];
    for adapter in adapters() {
        // Each after all before it, and then those that bring the most alone.
        let mut stage = Stage::new(&adapter, 2, bare(), home);
        let mut before = stage.rest();
        for (at, (name, _)) in steps.into_iter().enumerate() {
            let mut settings = bare();
            for (_, set) in steps.iter().take(at + 1) {
                set(&mut settings);
            }
            stage.change(name, settings, true);
            let after = stage.rest();
            assert!(after != before || !draws(&adapter), "{name} does nothing");
            before = after;
        }
        for (name, set) in steps.into_iter().filter(|(name, _)| ALONE.contains(name)) {
            let mut stage = Stage::new(&adapter, 2, bare(), home);
            stage.rest();
            let mut settings = bare();
            set(&mut settings);
            stage.change(&format!("{name} alone"), settings, true);
        }
    }
}

/// From each level to each other one.
#[test]
fn levels_change_without_a_pause() {
    for adapter in adapters() {
        for workers in [1, 4] {
            let mut stage = Stage::new(&adapter, workers, RenderSettings::default(), home);
            stage.rest();
            let mut still = true;
            for at in [0, 1, 2, 3, 1, 3, 0, 2, 0] {
                let level = QualityLevel::ALL[at];
                let settings = stage.renderer.quality_settings(level);
                stage.change(level.name(), settings, still);
                stage.rest();
                // What is smoothed over time is never quite the same twice.
                still = AntiAliasing::from(level) != AntiAliasing::Temporal;
            }
        }
    }
}

/// Lamps in a yard get shadows.
#[test]
fn flat_scenes_too() {
    for adapter in adapters() {
        let yard = |c: &mut SceneCommands, target| {
            lit::yard(c, target, (4, 12), true)?;
            Ok(())
        };
        let mut stage = Stage::new(&adapter, 2, bare(), yard);
        let before = stage.rest();
        stage.change("2D shadows", RenderSettings::default(), true);
        assert!(stage.rest() != before || !draws(&adapter));
    }
}

/// What is said last counts, also while something waits, over a lost device, and when nobody waits.
#[test]
fn the_last_settings_count() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2, bare(), home);
        let before = stage.rest();
        let best = |stage: &Stage| stage.renderer.quality_settings(QualityLevel::Ultra);
        let settings = best(&stage);
        stage.renderer.apply_settings(settings).unwrap();
        stage.frame();
        // The first frame can only begin with them.
        assert!(stage.renderer.coming_settings().is_some());
        stage.renderer.apply_settings(bare()).unwrap();
        stage.rest();
        assert!(stage.renderer.coming_settings().is_none());
        assert!(
            stage.picture() == before,
            "something of the first ones is left"
        );
        // A new device has nothing of the old picture: it starts with the new ones.
        let settings = best(&stage);
        stage.renderer.apply_settings(settings).unwrap();
        stage.frame();
        stage.renderer.simulate_device_loss();
        stage.renderer.recover(&adapter).unwrap();
        assert!(stage.renderer.coming_settings().is_none());
        assert_eq!(stage.frame().settings, SettingsState::Current);
        let tier = |stage: &Stage| stage.renderer.settings().get::<PbrSettings>().unwrap().tier;
        assert_eq!(tier(&stage), PbrTier::High);
        // Without threads for that they are there in the next frame.
        stage.renderer.set_executor(None);
        let low = stage.renderer.quality_settings(QualityLevel::Low);
        stage.renderer.apply_settings(low).unwrap();
        assert_eq!(stage.frame().settings, SettingsState::Current);
        assert_eq!(tier(&stage), PbrTier::Low);
    }
}

/// Faces with shapes, some with joints, teapots that are pictures, by day and by night.
fn outside(c: &mut SceneCommands, target: RenderTarget, night: bool) -> Res<()> {
    faces::Faces::new(c, 6)?;
    faces::light(c);
    if night {
        c.set_environment(Environment {
            surroundings: Surroundings::Sky,
            night: Some(NightSky::default()),
            ..Environment::default()
        });
    }
    let teapot = c.add_mesh(models::teapot(4)?.with_impostor(100.0)?);
    let red = c.add_material(MaterialDesc::lit(LinearRgba::rgb(0.6, 0.1, 0.1)));
    for x in -3..3 {
        let place = LargeTransform::from_translation(DVec3::new(f64::from(x) * 4.0, 1.0, -30.0));
        let _ = c.spawn_mesh(MeshInstance::new(teapot, red, place));
    }
    let _ = c.spawn_camera(faces::camera(target));
    Ok(())
}

/// What a loading screen made ahead is there when a scene needs it: light, skies, stars, probes, patterns, shapes
/// of meshes and pictures of them.
#[test]
fn prewarmed_scenes_start_without_a_pause() {
    type Scene = fn(&mut SceneCommands, RenderTarget) -> Res<()>;
    let scenes: [(&str, Scene); 3] = [
        ("home", home),
        ("day", |c, target| outside(c, target, false)),
        ("night", |c, target| outside(c, target, true)),
    ];
    for (adapter, (name, scene)) in adapters().iter().flat_map(|a| scenes.map(|s| (a, s))) {
        let mut stage = Stage::new(adapter, 2, RenderSettings::default(), |_, _| Ok(()));
        let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
        stage.renderer.prewarm(&keys, &stage.executor).unwrap();
        let start = Instant::now();
        while stage.renderer.prewarm_progress(&keys).ready < keys.len() {
            stage.frame();
            assert_eq!(stage.renderer.prewarm_progress(&keys).failed, 0);
            assert!(
                start.elapsed() < Duration::from_secs(120),
                "{name}: for ever"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("{name}: {} pipelines, {:?}", keys.len(), start.elapsed());
        let mut commands = stage.renderer.commands();
        scene(&mut commands, RenderTarget::Surface(stage.surface)).unwrap();
        stage.renderer.apply(commands).unwrap();
        for at in 0..40 {
            let stalls = stage.frame().counters.pipeline_stalls;
            assert_eq!(stalls, 0, "{name}: frame {at}");
        }
    }
}

/// A camera wants an exposure that follows the light, and the settings for bloom come in the same moment: what measures the
/// light is there in the first frame, so none is shown with another brightness.
#[test]
fn exposure_does_not_wait_for_settings() {
    for adapter in adapters() {
        let mut spawned = None;
        let mut stage = Stage::new(&adapter, 2, RenderSettings::default(), |c, target| {
            let camera = Camera::new(target);
            spawned = Some((c.spawn_camera(camera), camera));
            Ok(())
        });
        stage.rest();
        let (id, camera) = spawned.unwrap();
        let mut commands = stage.renderer.commands();
        commands.update_camera(
            id,
            Camera {
                exposure: Exposure::Auto(AutoExposure::default()),
                ..camera
            },
        );
        let mut settings = RenderSettings::default();
        settings.set(BloomSettings {
            enabled: true,
            ..BloomSettings::default()
        });
        settings.set(LocalExposureSettings {
            enabled: true,
            ..LocalExposureSettings::default()
        });
        stage.renderer.apply_settings(settings).unwrap();
        // The settings begin on their way in a frame before the camera asks.
        stage.frame();
        stage.renderer.apply(commands).unwrap();
        // It says so in a warning when nothing measures the light.
        stage.rest();
    }
}

/// From `High` to `Ultra` while frames are on their way, with things that change their shape and the eye: the shadow
/// map, the sky's light and its probes are made anew, and no picture on the way shows anything else than the scene.
#[test]
fn no_picture_breaks_when_the_maps_grow() {
    const WIDE: (u32, u32) = (240, 136);
    let run = |adapter: &Adapter, to: QualityLevel| {
        let mut faces = None;
        let level = QualityLevel::High;
        let with_eye = |renderer: &Renderer, level| {
            let mut settings = renderer.quality_settings(level);
            settings.change::<BloomSettings>(|bloom| bloom.enabled = true);
            settings.change::<LocalExposureSettings>(|local| local.enabled = true);
            settings
        };
        let mut stage = Stage::sized(adapter, 2, RenderSettings::default(), WIDE, |c, target| {
            faces::light(c);
            faces = Some(faces::Faces::new(c, 60)?);
            let _ = c.spawn_camera(Camera {
                exposure: Exposure::Auto(AutoExposure::default()),
                ..faces::camera(target)
            });
            Ok(())
        });
        let faces = faces.unwrap();
        let settings = with_eye(&stage.renderer, level);
        stage.renderer.apply_settings(settings).unwrap();
        stage.rest();
        let frame = |stage: &mut Stage, at: u32| {
            let mut commands = stage.renderer.commands();
            faces.pose(&mut commands, at as f32 / 60.0).unwrap();
            stage.renderer.apply(commands).unwrap();
            stage.frame()
        };
        for at in 0..20 {
            frame(&mut stage, at);
        }
        let settings = with_eye(&stage.renderer, to);
        stage.renderer.apply_settings(settings).unwrap();
        let mut waited = 0;
        while frame(&mut stage, 20).settings == SettingsState::Waiting {
            waited += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("{}: {waited} frames", to.name());
        // Some of them without a wait for the GPU between them.
        let mut pictures = vec![stage.picture()];
        for at in 21..50 {
            frame(&mut stage, at);
            if at % 4 == 0 || at < 26 {
                pictures.push(stage.picture());
            }
        }
        pictures
    };
    for adapter in gpu::gpu_adapters() {
        let wanted = run(&adapter, QualityLevel::High);
        let pictures = run(&adapter, QualityLevel::Ultra);
        for (at, (a, b)) in wanted.iter().zip(&pictures).enumerate() {
            let away = a.iter().zip(b).map(|(a, b)| f64::from(a.abs_diff(*b)));
            let mean = away.sum::<f64>() / a.len() as f64;
            println!("picture {at}: {mean:.3}");
            assert!(mean < 4.0, "picture {at} is another one: {mean}");
        }
    }
}

/// A post and a ball in low sun, so that the end of their shadows is far from what casts it.
fn low_sun(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let gray = c.add_material(MaterialDesc::default());
    let ground = c.add_mesh(MeshData::cuboid(Vec3::new(40.0, 0.2, 40.0))?);
    let post = c.add_mesh(MeshData::cuboid(Vec3::new(0.3, 5.0, 0.3))?);
    let ball = c.add_mesh(MeshData::sphere(0.6, 32, 16)?);
    for (mesh, at) in [
        (ground, [0.0, -0.1, 0.0]),
        (post, [-2.5, 2.5, -1.0]),
        (ball, [1.0, 1.6, 0.0]),
    ] {
        let at = LargeTransform::from_translation(DVec3::from_array(at));
        let _ = c.spawn_mesh(MeshInstance::new(mesh, gray, at));
    }
    let _ = c.spawn_light(Light::Directional(DirectionalLight {
        direction: Vec3::new(0.8, -0.6, 0.1),
        shadows: true,
        ..DirectionalLight::default()
    }));
    let _ = c.spawn_camera(Camera {
        position: DVec3::new(0.5, 4.0, 7.0),
        rotation: Quat::from_rotation_x(-0.5),
        exposure: Exposure::Ev100(14.0),
        ..Camera::new(target)
    });
    Ok(())
}

/// Shadows of the sun that get softer with the distance (DECISIONS.md #240) come and go without a pause, and leave
/// nothing behind, also after a lost device. The tier `Low` and views that are not smoothed over time do not have them.
#[test]
fn the_sun_gets_soft_and_sharp() {
    // At the same place of the noise and of the jitter.
    let settle = |stage: &mut Stage| {
        stage.rest();
        for _ in 0..64 {
            stage.frame();
        }
        while !stage.input.frame().is_multiple_of(64) {
            stage.frame();
        }
        stage.picture()
    };
    let largest = |a: &[u8], b: &[u8]| {
        assert_eq!(a.len(), b.len());
        a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
    };
    let of = |renderer: &Renderer, level, soft| {
        let mut settings = renderer.quality_settings(level);
        settings.change::<ShadowSettings>(|shadows| {
            assert!(!shadows.soft_sun, "it is in no level");
            shadows.soft_sun = soft;
        });
        // The jitter then repeats with the noise.
        settings.set(RenderResolution::Native);
        settings
    };
    for adapter in adapters() {
        let draws = draws(&adapter);
        for workers in [1, 4] {
            let start = || {
                Stage::sized(
                    &adapter,
                    workers,
                    RenderSettings::default(),
                    (160, 120),
                    low_sun,
                )
            };
            let mut stage = start();
            stage.rest();
            let modes = [
                (QualityLevel::Low, AntiAliasing::Temporal),
                (QualityLevel::Medium, AntiAliasing::Temporal),
                (QualityLevel::High, AntiAliasing::Off),
                (QualityLevel::High, AntiAliasing::Msaa4),
                (QualityLevel::High, AntiAliasing::Temporal),
            ];
            for (level, samples) in modes.into_iter().filter(|_| workers == 1) {
                let mut pictures = Vec::new();
                for soft in [false, true, false] {
                    let mut settings = of(&stage.renderer, level, soft);
                    settings.set(samples);
                    let name = format!("{} {samples:?} {soft}", level.name());
                    stage.change(&name, settings, false);
                    pictures.push(settle(&mut stage));
                }
                if !draws {
                    continue;
                }
                let name = format!("{} {samples:?}", level.name());
                let (changed, back) = (
                    largest(&pictures[0], &pictures[1]),
                    largest(&pictures[0], &pictures[2]),
                );
                println!("{name}: {changed} with it, {back} without it again");
                let near = u8::from(samples == AntiAliasing::Temporal) * 2;
                if level != QualityLevel::Low && samples == AntiAliasing::Temporal {
                    assert!(changed > 20, "{name} does not have it: {changed}");
                } else {
                    assert!(changed <= near, "{name} has it: {changed}");
                }
                assert!(back <= near, "{name} keeps something of it: {back}");
            }
            // As a program that begins with it, also on a new device.
            let end = |renderer: &Renderer| {
                let mut settings = of(renderer, QualityLevel::High, true);
                settings.set(AntiAliasing::Temporal);
                settings
            };
            let settings = end(&stage.renderer);
            stage.change("at last", settings, false);
            let last = settle(&mut stage);
            let mut fresh = start();
            let settings = end(&fresh.renderer);
            fresh.renderer.apply_settings(settings).unwrap();
            let wanted = settle(&mut fresh);
            stage.renderer.simulate_device_loss();
            stage.input = stage.input.next(1.0 / 60.0);
            let lost = stage.renderer.render(&stage.pool, &stage.input);
            assert!(lost.unwrap_err().is_device_lost());
            stage.renderer.recover(&adapter).unwrap();
            let again = settle(&mut stage);
            if draws {
                let (fresh, lost) = (largest(&last, &wanted), largest(&last, &again));
                assert!(fresh <= 2, "another picture than of a new program: {fresh}");
                assert!(lost <= 2, "another picture after a lost device: {lost}");
            }
            // And with the least that the renderer needs of a device.
            let mut limits = DeviceRequirements::minimum().limits;
            // The meshes, what smooths over time, and the maps of `High`.
            limits.max_storage_buffer_binding_size = 1 << 20;
            limits.max_buffer_size = 16 << 20;
            limits.max_color_attachments = 3;
            limits.max_texture_dimension_2d = 4096;
            // As few places for a shader as shadows need.
            limits.max_sampled_textures_per_shader_stage = 12;
            limits.max_samplers_per_shader_stage = 3;
            limits.max_uniform_buffers_per_shader_stage = 4;
            let desc = RendererDescriptor {
                required_limits: Some(limits),
                ..RendererDescriptor::default()
            };
            let first = RenderSettings::default();
            let mut least = Stage::described(&adapter, &desc, workers, first, (160, 120), low_sun);
            let settings = end(&least.renderer);
            least.renderer.apply_settings(settings).unwrap();
            let least = settle(&mut least);
            if draws {
                let least = largest(&last, &least);
                assert!(least <= 2, "another picture with the least limits: {least}");
            }
        }
    }
}

/// A chosen setting that does nothing for a camera is said once, with what is missing, and again after it was otherwise
/// (DECISIONS.md #242).
#[test]
fn a_setting_that_does_nothing_is_said_once() {
    const SOFT: &str = "ShadowSettings::soft_sun";
    const WIDE: &str = "ShadowSettings::wide_lamps";
    let look = |target, tier, smooth| Camera {
        tier: Some(tier),
        anti_aliasing: Some(smooth),
        ..Camera::new(target)
    };
    let settings = |on| {
        let mut settings = RenderSettings::default();
        settings.set(ShadowSettings {
            soft_sun: on,
            wide_lamps: on,
            ..ShadowSettings::default()
        });
        settings
    };
    let said = |stage: &mut Stage| {
        let mut said = Vec::new();
        let mut quiet = 0;
        // Until all is there, and a while after it.
        while quiet < 20 {
            let report = stage.frame();
            let waits = report.settings == SettingsState::Waiting
                || stage.renderer.compiling_pipelines() > 0;
            quiet = if waits { 0 } else { quiet + 1 };
            for warning in report.warnings {
                if let RenderWarning::SettingIgnored {
                    setting,
                    camera,
                    needs,
                } = warning
                {
                    said.push((setting, camera, needs));
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        said
    };
    for adapter in adapters() {
        let mut cameras = None;
        let mut stage = Stage::new(&adapter, 2, settings(true), |c, target| {
            low_sun(c, target)?;
            let first = c.spawn_camera(look(target, PbrTier::Low, AntiAliasing::Temporal));
            let second = c.spawn_camera(look(target, PbrTier::Medium, AntiAliasing::Off));
            let third = c.spawn_camera(look(target, PbrTier::Medium, AntiAliasing::Temporal));
            cameras = Some([first, second, third]);
            Ok(())
        });
        // Four suns with four cascades fill the atlas: nothing is left for the lamp below, and that is said.
        stage.starves = true;
        let target = RenderTarget::Surface(stage.surface);
        let [low, sharp, fine] = cameras.unwrap();
        // The camera of the scene has the defaults: neither `Low` nor smoothed over time.
        let mut first = said(&mut stage);
        first.retain(|(_, camera, _)| [low, sharp, fine].iter().any(|id| id.raw() == *camera));
        let at_first = [
            (SOFT, low.raw(), SettingNeeds::HigherTier),
            (SOFT, sharp.raw(), SettingNeeds::Temporal),
        ];
        assert_eq!(first, at_first);
        assert_eq!(said(&mut stage), []);
        // A lamp with a shadow, and a camera that loses what it had.
        let mut commands = stage.renderer.commands();
        let _ = commands.spawn_light(Light::Point(PointLight {
            position: DVec3::new(0.0, 2.0, 1.0),
            shadows: Some(1.0),
            ..PointLight::default()
        }));
        commands.update_camera(fine, look(target, PbrTier::Medium, AntiAliasing::Off));
        stage.renderer.apply(commands).unwrap();
        let second = said(&mut stage);
        let mut then = vec![
            (WIDE, low.raw(), SettingNeeds::HigherTier),
            (SOFT, fine.raw(), SettingNeeds::Temporal),
        ];
        assert_eq!(second, then);
        // Off, nothing is missing; on again, all of it is.
        stage.renderer.apply_settings(settings(false)).unwrap();
        assert_eq!(said(&mut stage), []);
        stage.renderer.apply_settings(settings(true)).unwrap();
        let mut again = said(&mut stage);
        again.retain(|(_, camera, _)| [low, sharp, fine].iter().any(|id| id.raw() == *camera));
        then.splice(0..0, at_first);
        assert_eq!(again.len(), then.len(), "{again:?}");
        assert!(then.iter().all(|of| again.contains(of)), "{again:?}");

        // A device whose shaders cannot read the maps.
        let mut limits = DeviceRequirements::minimum().limits;
        limits.max_storage_buffer_binding_size = 1 << 20;
        limits.max_buffer_size = 16 << 20;
        let desc = RendererDescriptor {
            required_limits: Some(limits),
            ..RendererDescriptor::default()
        };
        let mut renderer = Renderer::new(&adapter, &desc, vec![Box::new(Scene3d::new())]).unwrap();
        renderer.apply_settings(settings(true)).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut commands = renderer.commands();
        low_sun(&mut commands, RenderTarget::Surface(surface)).unwrap();
        renderer.apply(commands).unwrap();
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        let mut times = 0;
        for _ in 0..10 {
            let report = renderer.render(&stage.pool, &input).unwrap();
            input = input.next(1.0 / 60.0);
            let of = |w: &&RenderWarning| {
                matches!(
                    w,
                    RenderWarning::SettingIgnored {
                        setting: SOFT,
                        needs: SettingNeeds::Bindings,
                        ..
                    }
                )
            };
            times += report.warnings.iter().filter(of).count();
        }
        assert_eq!(times, 1);
    }
}

/// What stands in the light: things that change their shapes, or groups of things, far ones as pictures.
enum Things {
    Faces(faces::Faces),
    Field(field::Field),
}

impl Things {
    fn new(c: &mut SceneCommands, number: usize) -> Res<Self> {
        Ok(match number {
            0 => Self::Faces(faces::Faces::new(c, 6)?),
            1 => Self::Field(field::Field::plant(c, 60, field::Made::Groups, true, true)?),
            _ => Self::Faces(faces::Faces::new(c, 2)?),
        })
    }

    fn pose(&mut self, c: &mut SceneCommands, time: f32) {
        match self {
            Self::Faces(faces) => faces.pose(c, time).unwrap(),
            Self::Field(field) => field.hop(c, 4, time).unwrap(),
        }
    }

    fn remove(self, c: &mut SceneCommands) {
        match self {
            Self::Faces(faces) => faces.remove(c),
            Self::Field(field) => field.remove(c),
        }
    }
}

/// Levels of quality, sizes of the window and scenes that change in any order while frames are on their way, with the eye
/// and without, on a device with little memory: nothing is refused, and at the end the picture is the one of a program
/// that began with these settings. `PRAGMA_CHANGES` says how many; each milestone ends with hundreds of them, under
/// `tools/validated.py`.
#[test]
fn many_changes_leave_nothing_behind() {
    const LEVELS: [QualityLevel; 4] = [
        QualityLevel::High,
        QualityLevel::Ultra,
        QualityLevel::Low,
        QualityLevel::Medium,
    ];
    const SIZES: [(u32, u32); 3] = [(120, 68), (200, 112), (64, 96)];
    // Enough for `Ultra`, and too little for its shadow maps beside those of another level.
    const MEMORY: u64 = 600 << 20;
    let changes = std::env::var("PRAGMA_CHANGES").map_or(8, |n| n.parse().unwrap());
    let settings = |renderer: &Renderer, level: QualityLevel, eye: bool, soft: bool| {
        let mut settings = renderer.quality_settings(level);
        settings.change::<ShadowSettings>(|shadows| shadows.soft_sun = soft);
        settings.change::<BloomSettings>(|bloom| bloom.enabled = eye);
        settings.change::<LocalExposureSettings>(|local| local.enabled = eye);
        settings
    };
    let look = |target, eye, at: u32| Camera {
        position: DVec3::new(f64::from(at % 60) * 0.1, 4.2, 8.0),
        exposure: if eye {
            Exposure::Auto(AutoExposure::default())
        } else {
            Exposure::Ev100(14.0)
        },
        ..faces::camera(target)
    };
    // The cache of the shadow maps may be missing: that is said, and is no refusal.
    let frame = |stage: &mut Stage, delta: f32| {
        stage.input = stage.input.next(delta);
        let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
        assert!(report.presented());
        assert!(!report.makes_room, "{:?}", report.warnings);
        assert!(!report.is_out_of_memory(), "{:?}", report.warnings);
        let only_the_cache = report.warnings.iter().all(|warning| {
            matches!(warning, RenderWarning::ContentSkipped { kind, .. } if *kind == "shadow cache")
                || matches!(warning, RenderWarning::SettingIgnored { .. })
        });
        assert!(only_the_cache, "{:?}", report.warnings);
        report
    };
    // At the same place of the jitter, and with an eye that is used to the light.
    let settle = |stage: &mut Stage| {
        let mut start = Instant::now();
        let mut quiet = 0;
        while quiet < 80 || !stage.input.frame().is_multiple_of(64) {
            let report = frame(stage, 0.5);
            let waits = stage.renderer.compiling_pipelines() > 0
                || report.settings == SettingsState::Waiting;
            if waits {
                quiet = 0;
            } else {
                (quiet, start) = (quiet + 1, Instant::now());
            }
            let time = start.elapsed();
            assert!(time < Duration::from_secs(120), "it never rests");
        }
    };
    // What nearly has the size for another level of detail keeps the one that it had: so all is out of sight once.
    let rest = |stage: &mut Stage, camera, here: Camera| {
        let mut away = here;
        away.position.z = -9000.0;
        for at in [here, away, here] {
            let mut commands = stage.renderer.commands();
            commands.update_camera(camera, at);
            stage.renderer.apply(commands).unwrap();
            settle(stage);
        }
        stage.picture()
    };
    let begin = |adapter: &Adapter, size, scene, eye, at| {
        let mut made = None;
        let stage = Stage::sized(adapter, 2, RenderSettings::default(), size, |c, target| {
            faces::light(c);
            let camera = c.spawn_camera(look(target, eye, at));
            made = Some((Things::new(c, scene)?, camera));
            Ok(())
        });
        (stage, made.unwrap())
    };
    for adapter in adapters() {
        let adapter = adapter.with_memory_limit(MEMORY);
        let (mut stage, (mut things, camera)) = begin(&adapter, SIZES[0], 0, true, 0);
        let target = RenderTarget::Surface(stage.surface);
        let (mut time, mut most) = (0u32, 0);
        for at in 0..=changes {
            // Every pair of levels, and each with other sizes and scenes than the last time.
            let level = LEVELS[(at + at / 4 * (at / 16 % 3)) % 4];
            let size = SIZES[at / 2 % 3];
            let (eye, scene) = (at / 3 % 2 == 0, (at + 2) / 5 % 3);
            let soft = (at + at / 7) % 3 != 1;
            stage
                .renderer
                .resize_surface(stage.surface, size.0, size.1)
                .unwrap();
            let new = settings(&stage.renderer, level, eye, soft);
            stage.renderer.apply_settings(new).unwrap();
            if at % 5 == 3 {
                let mut commands = stage.renderer.commands();
                let new = Things::new(&mut commands, scene).unwrap();
                std::mem::replace(&mut things, new).remove(&mut commands);
                stage.renderer.apply(commands).unwrap();
            }
            let mut left = 4;
            while left > 0 {
                time += 1;
                let mut commands = stage.renderer.commands();
                things.pose(&mut commands, time as f32 / 60.0);
                commands.update_camera(camera, look(target, eye, time));
                stage.renderer.apply(commands).unwrap();
                let report = frame(&mut stage, 1.0 / 60.0);
                let now = stage.renderer.device().memory_budget().unwrap();
                most = most.max(now.allocated);
                if report.settings == SettingsState::Waiting {
                    std::thread::sleep(Duration::from_millis(1));
                } else {
                    left -= 1;
                }
            }
            if at % 100 != 0 && at != changes {
                continue;
            }
            let picture = rest(&mut stage, camera, look(target, eye, time));
            let (mut fresh, (mut others, viewer)) = begin(&adapter, size, scene, eye, time);
            let new = settings(&fresh.renderer, level, eye, soft);
            fresh.renderer.apply_settings(new).unwrap();
            let mut commands = fresh.renderer.commands();
            others.pose(&mut commands, time as f32 / 60.0);
            fresh.renderer.apply(commands).unwrap();
            let here = look(RenderTarget::Surface(fresh.surface), eye, time);
            let wanted = rest(&mut fresh, viewer, here);
            if draws(&adapter) {
                assert_eq!(picture.len(), wanted.len());
                let away = picture.iter().zip(&wanted).map(|(a, b)| a.abs_diff(*b));
                let largest = away.clone().max().unwrap();
                let mean = away.map(f64::from).sum::<f64>() / picture.len() as f64;
                println!(
                    "{at} changes, {}, soft {soft}: {mean:.4}, at most {largest}",
                    level.name()
                );
                assert!(
                    largest < 10 && mean < 0.1,
                    "after {at} changes another picture: {mean}, {largest}"
                );
            }
        }
        println!("at most {} MiB", most >> 20);
    }
}
