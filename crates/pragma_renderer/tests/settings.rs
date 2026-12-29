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
    AlphaMode, AntiAliasing, AutoExposure, FrameInput, FrameReport, LargeTransform, LinearRgba,
    MaterialDesc, MeshData, QualityLevel, RenderFeature, RenderResolution, RenderSettings,
    RenderTarget, Renderer, RendererDescriptor, SceneCommands, SettingsState, SurfaceDesc,
    SurfaceId,
};
use pragma_renderer::d2::{Scene2d, Shadow2dSettings};
use pragma_renderer::d3::{
    AmbientOcclusion, AmbientOcclusionQuality, AmbientOcclusionSettings, Camera, Environment,
    Exposure, MeshInstance, NightSky, PatternSettings, PbrSettings, PbrTier, ProbeRefresh,
    ProbeSettings, Projection, Scene3d, Scene3dCommands, ShadowSettings, Surroundings,
    SurroundingsSettings,
};
use pragma_renderer::post::{BloomSettings, Develop, LocalExposureSettings, Smooth, Upscale};
use pragma_renderer::pragma_math::{DVec3, Vec3};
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
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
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
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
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
