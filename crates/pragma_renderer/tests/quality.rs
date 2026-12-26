//! Quality tiers, multisampling and another resolution for the scene (DECISIONS.md #128 to #133): on
//! every GPU adapter there is, and on the null backend.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    AntiAliasing, DeviceRequirements, FrameInput, FrameRecorder, FrameReport, ImageData,
    ImageFormat, LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId,
    RenderFeature, RenderResolution, RenderSettings, RenderTarget, RenderWarning, Renderer,
    RendererDescriptor, ReplayEvent, ResolutionScale, SceneCommands, ShaderPackage, SurfaceDesc,
    SurfaceId, Tonemapping,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DebugCommands, DebugLines, DebugView, DepthPrepass,
    DirectionalLight, DrawnQuality, Environment, Exposure, Light, LightId, MaterialProgram,
    MaterialShading, MaterialType, MaterialTypeId, MaterialTypeStates, MeshInstance,
    MeshInstanceId, PbrSettings, PbrTier, PointLight, QualityMode, QualityStates, Scene3d,
    Scene3dCommands,
};
use pragma_renderer::post::{Upscale, UpscaleSettings};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Backend, Instance, InstanceDescriptor, Limits, ResourceKind,
};

static TOON: ShaderPackage = include!("../../../samples/toon_material/shaders/package.rs");
const SHEET: MaterialType = MaterialType::new(&TOON, "toon::sheet").with_two_sides();

const SIZE: u32 = 64;
const LOW: PbrTier = PbrTier::Low;
const MEDIUM: PbrTier = PbrTier::Medium;
const OFF: AntiAliasing = AntiAliasing::Off;
const FOUR: AntiAliasing = AntiAliasing::Msaa4;

fn null() -> Adapter {
    let mut adapters = Instance::new(&InstanceDescriptor::null()).adapters();
    adapters.remove(0)
}

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.push(null());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

/// The bytes of a picture; a failed comparison does not print them all.
#[derive(Clone, PartialEq)]
struct Picture(Vec<u8>, u32);

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a picture with {:?}", self.at(self.1 / 2, self.1 / 2))
    }
}

impl Picture {
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.1 + x) * 4) as usize;
        self.0[at..at + 4].try_into().unwrap()
    }

    /// The mean and the largest difference of a channel.
    fn difference(&self, other: &Self) -> (f64, u8) {
        let all = self.0.iter().zip(&other.0).map(|(a, b)| a.abs_diff(*b));
        let sum: u64 = all.clone().map(u64::from).sum();
        (sum as f64 / self.0.len() as f64, all.max().unwrap())
    }

    /// How many different greens a line across has.
    fn shades(&self, y: u32) -> usize {
        let mut all: Vec<_> = (0..self.1).map(|x| self.at(x, y)[1]).collect();
        all.sort_unstable();
        all.dedup();
        all.len()
    }
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    executor: Executor,
    input: FrameInput,
    size: u32,
    cube: MeshId,
    material: MaterialId,
    object: MeshInstanceId,
    camera: CameraId,
    sun: LightId,
    view: Camera,
    /// For each frame.
    scale: Option<ResolutionScale>,
}

impl Stage {
    fn new(adapter: &Adapter) -> Self {
        Self::with(adapter, 2, None, |scene| scene, Vec::new())
    }

    fn with(
        adapter: &Adapter,
        workers: usize,
        limits: Option<Limits>,
        change: impl FnOnce(Scene3d) -> Scene3d,
        more: Vec<Box<dyn RenderFeature>>,
    ) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let scene = change(Scene3d::new().with_executor(&executor));
        let mut features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene)];
        features.extend(more);
        let desc = RendererDescriptor {
            required_limits: limits,
            ..RendererDescriptor::default()
        };
        let mut renderer = Renderer::new(adapter, &desc, features).unwrap();
        let desc = SurfaceDesc {
            width: SIZE,
            height: SIZE,
            ..SurfaceDesc::default()
        };
        let surface = renderer.add_offscreen_surface(&desc).unwrap();
        let mut c = renderer.commands();
        let cube = c.add_mesh(MeshData::cube(1.0).unwrap());
        let material = c.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.6, 0.5, 0.4),
            ..MaterialDesc::default()
        });
        let object = c.spawn_mesh(MeshInstance::new(cube, material, turned(0.0)));
        let view = Camera {
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let camera = c.spawn_camera(view);
        let sun = c.spawn_light(Light::Directional(DirectionalLight::default()));
        c.set_environment(Environment::default());
        renderer.apply(c).unwrap();
        let mut stage = Self {
            renderer,
            surface,
            pool,
            executor,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            size: SIZE,
            cube,
            material,
            object,
            camera,
            sun,
            view,
            scale: None,
        };
        stage.prewarm();
        stage
    }

    fn prewarm(&mut self) {
        let keys: Vec<_> = self.renderer.pipeline_keys().collect();
        self.renderer.prewarm(&keys, &self.executor).unwrap();
        self.until("prewarmed", |s| {
            s.renderer.prewarm_progress(&keys).pending == 0
        });
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn look(&mut self, change: impl FnOnce(&mut Camera)) {
        change(&mut self.view);
        let (camera, view) = (self.camera, self.view);
        self.apply(|c| c.update_camera(camera, view));
    }

    fn set(&mut self, tier: PbrTier, anti_aliasing: AntiAliasing, resolution: RenderResolution) {
        self.look(|camera| {
            camera.tier = Some(tier);
            camera.anti_aliasing = Some(anti_aliasing);
            camera.resolution = Some(resolution);
        });
    }

    fn frame(&mut self) -> FrameReport {
        if let Some(scale) = self.scale {
            self.input = self.input.with_resolution_scale(scale);
        }
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(
            report.presented() && report.quarantined.is_empty(),
            "{report:?}"
        );
        report
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let (start, mut warned) = (Instant::now(), Vec::new());
        loop {
            let report = self.frame();
            warned.extend(report.warnings);
            if done(self) {
                return;
            }
            let states = self.renderer.frame_data::<QualityStates>();
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "never {what}: {states:?} {:?}",
                warned
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn drawn(&self) -> DrawnQuality {
        let states = self.renderer.frame_data::<QualityStates>().unwrap();
        states.drawn(self.camera).unwrap()
    }

    /// Frames until the camera is drawn as it is set, and a picture of that.
    fn settled(&mut self) -> Picture {
        let wanted = QualityMode::new(
            self.view.tier.unwrap_or_default(),
            self.view.anti_aliasing.unwrap_or_default(),
        );
        self.until("in its mode", |s| s.drawn().mode == wanted);
        if let Some(RenderResolution::Scale(_)) = self.view.resolution {
            self.until("scaled", |s| s.drawn().scene_size != (s.size, s.size));
        }
        self.picture()
    }

    fn picture(&mut self) -> Picture {
        self.frame();
        Picture(self.renderer.read_surface(self.surface).unwrap(), self.size)
    }
}

fn turned(turn: f32) -> LargeTransform {
    LargeTransform::new(
        DVec3::new(0.0, 0.0, -2.5),
        Quat::from_rotation_y(0.6 + turn) * Quat::from_rotation_x(0.3),
        Vec3::ONE,
    )
}

/// Every tier with every number of samples and with a smaller scene: each has a picture of its own, all of
/// them look alike, and going back gives the first one again.
#[test]
fn every_mode_draws_the_scene() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter);
        let first = stage.picture();
        assert_eq!(stage.drawn().mode, QualityMode::default());
        let mut pictures = vec![first.clone()];
        for resolution in [RenderResolution::Native, RenderResolution::Scale(0.5)] {
            for (tier, samples) in [(MEDIUM, OFF), (MEDIUM, FOUR), (LOW, OFF), (LOW, FOUR)] {
                stage.set(tier, samples, resolution);
                let picture = stage.settled();
                let half = resolution != RenderResolution::Native;
                let size = if half { SIZE / 2 } else { SIZE };
                assert_eq!(stage.drawn().scene_size, (size, size));
                if !draws(&adapter) {
                    continue;
                }
                let (mean, _) = picture.difference(&first);
                assert!(mean < 12.0, "{tier:?} {samples:?} {resolution:?}: {mean}");
                pictures.push(picture);
            }
        }
        if draws(&adapter) {
            assert_eq!(pictures[0], pictures[1]);
            for (i, picture) in pictures.iter().enumerate().skip(2) {
                assert!(!pictures[..i].contains(picture), "{i}");
            }
            // More samples, more shades at an edge.
            for (one, four) in [(1, 2), (3, 4)] {
                let [one, four] = [one, four]
                    .map(|i: usize| (0..SIZE).map(|y| pictures[i].shades(y)).sum::<usize>());
                assert!(four > one + SIZE as usize / 4, "{one} {four}");
            }
        }
        stage.set(MEDIUM, OFF, RenderResolution::Native);
        assert_eq!(stage.settled(), first);
    }
}

const MODES: [(PbrTier, AntiAliasing); 4] =
    [(MEDIUM, OFF), (LOW, OFF), (MEDIUM, FOUR), (LOW, FOUR)];
const NATIVE: RenderResolution = RenderResolution::Native;
const HALF: RenderResolution = RenderResolution::Scale(0.5);

fn upscaler() -> Vec<Box<dyn RenderFeature>> {
    vec![Box::new(Upscale::new())]
}

/// A switch never waits: every frame on the way shows the old picture, the new one, or that of a mode
/// between them, and nothing is drawn with a stand-in or left out.
#[test]
fn a_switch_leaves_no_hole() {
    for adapter in adapters() {
        let mut known = Stage::new(&adapter);
        let pictures = MODES.map(|(tier, samples)| {
            known.set(tier, samples, NATIVE);
            known.settled()
        });
        let mut stage = Stage::new(&adapter);
        assert_eq!(stage.picture(), pictures[0]);
        for (tier, samples) in [(LOW, FOUR), (MEDIUM, OFF), (LOW, OFF), (MEDIUM, FOUR)] {
            stage.set(tier, samples, NATIVE);
            let mut waited = 0;
            loop {
                let report = stage.frame();
                let counters = report.counters;
                assert_eq!(
                    (counters.pipeline_fallbacks, counters.pipeline_skips),
                    (0, 0)
                );
                assert!(report.warnings.is_empty(), "{:?}", report.warnings);
                let mode = stage.drawn().mode;
                let at = MODES
                    .iter()
                    .position(|m| *m == (mode.tier, mode.anti_aliasing));
                let shown = stage.renderer.read_surface(stage.surface).unwrap();
                assert_eq!(Picture(shown, SIZE), pictures[at.unwrap()]);
                if mode == QualityMode::new(tier, samples) {
                    break;
                }
                waited += 1;
                assert!(waited < 10_000);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        // All of them are there now: a switch takes no frame at all.
        for (at, (tier, samples)) in MODES.into_iter().enumerate() {
            stage.set(tier, samples, NATIVE);
            assert_eq!(stage.picture(), pictures[at]);
            assert_eq!(stage.drawn().mode, QualityMode::new(tier, samples));
        }
    }
}

/// Modes in `PbrSettings::prepare` are made before a view wants them.
#[test]
fn prepared_modes_are_there_at_once() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter);
        let mode = QualityMode::new(LOW, FOUR);
        let mut settings = RenderSettings::default();
        settings.set(PbrSettings {
            prepare: vec![mode],
            ..PbrSettings::default()
        });
        stage.renderer.apply_settings(settings).unwrap();
        let ready = |s: &Stage| {
            let states = s.renderer.frame_data::<QualityStates>().unwrap();
            states
                .modes()
                .iter()
                .any(|state| state.mode == mode && state.ready)
        };
        stage.until("prepared", ready);
        assert_eq!(stage.drawn().mode, QualityMode::default());
        stage.set(LOW, FOUR, NATIVE);
        stage.frame();
        assert_eq!(stage.drawn().mode, mode);
    }
}

/// What the settings say holds for cameras that say nothing; what makes no sense is refused.
#[test]
fn settings_are_the_default_and_are_checked() {
    let mut stage = Stage::new(&null());
    let mut settings = RenderSettings::default();
    settings.set(PbrSettings {
        tier: LOW,
        ..PbrSettings::default()
    });
    settings.set(FOUR);
    settings.set(HALF);
    stage.renderer.apply_settings(settings).unwrap();
    stage.until("in its mode", |s| {
        s.drawn().mode == QualityMode::new(LOW, FOUR) && s.drawn().scene_size == (32, 32)
    });
    let refused = |fill: fn(&mut RenderSettings)| {
        let mut stage = Stage::with(&null(), 1, None, |scene| scene, upscaler());
        let mut settings = RenderSettings::default();
        fill(&mut settings);
        assert!(stage.renderer.apply_settings(settings).is_err());
        stage.frame();
    };
    refused(|s| s.set(RenderResolution::Scale(0.4)));
    refused(|s| {
        s.set(RenderResolution::Dynamic {
            least: 0.9,
            most: 0.6,
        })
    });
    refused(|s| {
        s.set(PbrSettings {
            low_lights_per_cluster: 0,
            ..PbrSettings::default()
        });
    });
    refused(|s| {
        s.set(UpscaleSettings {
            sharpness: f32::NAN,
        })
    });
}

/// `Msaa2` is not in the RHI: the next lower mode, said once.
#[test]
fn a_missing_mode_is_reported_once() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter);
        stage.set(MEDIUM, AntiAliasing::Msaa2, NATIVE);
        let reduced = |report: FrameReport| {
            let is = |w: &&RenderWarning| {
                matches!(
                    w,
                    RenderWarning::AntiAliasingReduced {
                        requested: AntiAliasing::Msaa2,
                        enabled: OFF
                    }
                )
            };
            report.warnings.iter().filter(is).count()
        };
        assert_eq!(reduced(stage.frame()), 1);
        assert_eq!(reduced(stage.frame()), 0);
        assert_eq!(stage.drawn().mode, QualityMode::default());
    }
}

/// Without an executor nothing is made while frames are drawn: the default mode stays.
#[test]
fn without_an_executor_the_default_stays() {
    let mut stage = Stage::with(&null(), 1, None, |_| Scene3d::new(), Vec::new());
    stage.set(LOW, FOUR, HALF);
    for _ in 0..5 {
        stage.frame();
    }
    let drawn = stage.drawn();
    assert_eq!(drawn.mode, QualityMode::default());
    assert_eq!(drawn.scene_size, (SIZE, SIZE));
}

/// A new size, and a lost device, in every mode and at another resolution.
#[test]
fn modes_live_through_a_resize_and_a_lost_device() {
    for adapter in adapters() {
        let mut stage = Stage::with(&adapter, 2, None, |scene| scene, upscaler());
        for (tier, samples, resolution) in
            [(LOW, FOUR, HALF), (MEDIUM, FOUR, NATIVE), (LOW, OFF, HALF)]
        {
            stage.set(tier, samples, resolution);
            let before = stage.settled();
            stage
                .renderer
                .resize_surface(stage.surface, 97, 97)
                .unwrap();
            stage.size = 97;
            stage.frame();
            let half = if resolution == HALF { 49 } else { 97 };
            assert_eq!(stage.drawn().scene_size, (half, half));
            assert_eq!(stage.drawn().mode, QualityMode::new(tier, samples));
            stage
                .renderer
                .resize_surface(stage.surface, SIZE, SIZE)
                .unwrap();
            stage.size = SIZE;
            stage.frame();
            assert_eq!(stage.picture(), before);

            stage.renderer.simulate_device_loss();
            let lost = stage.renderer.render(&stage.pool, &stage.input);
            assert!(lost.unwrap_err().is_device_lost());
            stage.renderer.recover(&adapter).unwrap();
            stage.prewarm();
            assert_eq!(stage.settled(), before);
        }
    }
}

/// One, two and four workers, the least limits and a recording give the same frames.
#[test]
fn runs_are_the_same() {
    fn step(stage: &mut Stage, at: u32) {
        let (tier, samples) = MODES[(at as usize / 3) % 4];
        let dynamic = RenderResolution::Dynamic {
            least: 0.5,
            most: 1.0,
        };
        stage.set(tier, samples, if at % 4 < 2 { dynamic } else { NATIVE });
        let object = stage.object;
        stage.apply(|c| c.set_mesh_transform(object, turned(at as f32 * 0.1)));
        let scale = ResolutionScale::nearest(0.5 + (at % 5) as f32 * 0.1);
        stage.scale = Some(scale);
    }
    for adapter in adapters() {
        let play = |workers, limits: Option<Limits>| {
            let mut stage = Stage::with(&adapter, workers, limits, |scene| scene, upscaler());
            for (tier, samples) in MODES {
                stage.set(tier, samples, HALF);
                stage.settled();
            }
            let mut out = Vec::new();
            for at in 0..24 {
                step(&mut stage, at);
                stage.frame();
                out.push(stage.renderer.read_surface(stage.surface).unwrap());
            }
            out
        };
        let first = play(1, None);
        let least = DeviceRequirements::minimum().limits;
        for (workers, limits) in [(2, None), (4, None), (2, Some(least))] {
            assert!(play(workers, limits) == first, "{workers} workers");
        }

        let mut live = Stage::with(&adapter, 2, None, |scene| scene, upscaler());
        let _ = live.renderer.start_recording();
        let mut steps = 0u32;
        let last = QualityMode::new(LOW, FOUR);
        while steps < 48 || live.drawn().mode != last || !steps.is_multiple_of(12) {
            live.renderer.record_input(&steps.to_le_bytes()).unwrap();
            step(&mut live, steps);
            live.frame();
            steps += 1;
            assert!(steps < 10_000);
            std::thread::sleep(Duration::from_millis(1));
        }
        let bytes = live.renderer.finish_recording().unwrap().write().unwrap();
        let recording = FrameRecorder::read(&bytes).unwrap();
        for workers in [1, 4] {
            let mut other = Stage::with(&adapter, workers, None, |scene| scene, upscaler());
            let (camera, object, mut view) = (other.camera, other.object, other.view);
            recording
                .replay(&mut other.renderer, &other.pool, |renderer, frame| {
                    for event in &frame.events {
                        if let ReplayEvent::Payload(at) = event {
                            let at = u32::from_le_bytes(at[..4].try_into().unwrap());
                            let (tier, samples) = MODES[(at as usize / 3) % 4];
                            view.tier = Some(tier);
                            view.anti_aliasing = Some(samples);
                            view.resolution = Some(if at % 4 < 2 {
                                RenderResolution::Dynamic {
                                    least: 0.5,
                                    most: 1.0,
                                }
                            } else {
                                NATIVE
                            });
                            let mut commands = renderer.commands();
                            commands.update_camera(camera, view);
                            renderer.apply(commands)?;
                            let mut commands = renderer.commands();
                            commands.set_mesh_transform(object, turned(at as f32 * 0.1));
                            renderer.apply(commands)?;
                        }
                    }
                    Ok(())
                })
                .unwrap();
            let [a, b] =
                [&mut other, &mut live].map(|s| s.renderer.read_surface(s.surface).unwrap());
            assert!(a == b, "{workers} workers");
        }
    }
}

/// Edges against something far brighter than white are smooth *after* the tone curve, and inside of
/// surfaces several samples change nothing.
#[test]
fn bright_edges_are_smooth_after_the_curve() {
    for adapter in adapters().into_iter().filter(draws) {
        let mut stage = Stage::new(&adapter);
        let material = stage.material;
        stage.apply(|c| {
            // 200 times brighter than white, in front of nearly nothing.
            c.replace_material(
                material,
                MaterialDesc {
                    base_color: LinearRgba::rgb(0.0, 0.0, 0.0),
                    emissive: LinearRgba::rgb(200.0, 200.0, 200.0),
                    ..MaterialDesc::default()
                },
            );
        });
        stage.look(|camera| {
            camera.tonemapping = Tonemapping::Aces;
            camera.exposure = Exposure::Linear(1.0);
            camera.background = Background::Color(LinearRgba::rgb(0.02, 0.02, 0.02));
        });
        stage.set(MEDIUM, OFF, NATIVE);
        let one = stage.settled();
        stage.set(MEDIUM, FOUR, NATIVE);
        let four = stage.settled();
        let between = |p: &Picture| p.0.chunks(4).filter(|t| (70..252).contains(&t[1])).count();
        let changed = one
            .0
            .chunks(4)
            .zip(four.0.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(between(&one), 0);
        println!(
            "{} of {changed} edge pixels between dark and white",
            between(&four)
        );
        // A plain mean makes nearly all of them white.
        assert!(changed > 60, "{changed}");
        assert!(
            between(&four) * 2 > changed,
            "{} of {changed}",
            between(&four)
        );
        // The middle and a corner.
        for (x, y) in [(32, 32), (28, 36), (1, 1), (62, 3)] {
            for (a, b) in one.at(x, y).into_iter().zip(four.at(x, y)) {
                assert!(a.abs_diff(b) <= 1, "{x} {y}");
            }
        }
    }
}

/// Things shown as given stay as given, next to light and on their own.
#[test]
fn several_samples_keep_unlit_colors() {
    for adapter in adapters().into_iter().filter(draws) {
        let mut stage = Stage::new(&adapter);
        let material = stage.material;
        stage.apply(|c| {
            c.replace_material(
                material,
                MaterialDesc {
                    base_color: LinearRgba::rgb(0.9, 0.2, 0.05),
                    unlit: true,
                    ..MaterialDesc::default()
                },
            );
        });
        stage.look(|camera| camera.tonemapping = Tonemapping::Aces);
        stage.set(MEDIUM, OFF, NATIVE);
        let one = stage.settled();
        stage.set(MEDIUM, FOUR, NATIVE);
        let four = stage.settled();
        for (a, b) in one.at(32, 32).into_iter().zip(four.at(32, 32)) {
            assert!(
                a.abs_diff(b) <= 1,
                "{:?} {:?}",
                one.at(32, 32),
                four.at(32, 32)
            );
        }
        assert_ne!(one, four);
    }
}

/// A pick names what is seen at that pixel of the full picture, in every mode and at every resolution.
#[test]
fn picks_name_what_is_seen() {
    for adapter in adapters().into_iter().filter(draws) {
        let mut stage = Stage::with(&adapter, 2, None, |scene| scene, upscaler());
        let (object, cube, material) = (stage.object, stage.cube, stage.material);
        stage.apply(|c| {
            c.update_mesh(
                object,
                MeshInstance::new(cube, material, turned(0.0)).with_object(7),
            );
        });
        stage.look(|camera| {
            camera.object_ids = true;
            camera.background = Background::Color(LinearRgba::rgb(0.0, 0.0, 0.0));
        });
        let target = RenderTarget::Surface(stage.surface);
        for resolution in [NATIVE, HALF, RenderResolution::Scale(0.7)] {
            for (tier, samples) in MODES {
                stage.set(tier, samples, resolution);
                let picture = stage.settled();
                let mut asked = Vec::new();
                for x in (1..SIZE).step_by(3) {
                    asked.push((stage.renderer.pick(target, x, 30), x));
                }
                let mut answers = Vec::new();
                for _ in 0..20 {
                    answers.extend(stage.frame().picks);
                }
                assert_eq!(answers.len(), asked.len());
                for (answer, (request, x)) in answers.iter().zip(asked) {
                    assert_eq!(answer.request, request);
                    // At an edge either is right.
                    let seen = |x: u32| picture.at(x, 30)[..3].iter().any(|v| *v > 8);
                    let reach = if resolution == NATIVE { 1 } else { 2 };
                    let near: Vec<_> = (x.saturating_sub(reach)..=(x + reach).min(SIZE - 1))
                        .map(seen)
                        .collect();
                    if near.iter().all(|s| *s == near[0]) {
                        let object = answer.object.map(NonZeroU64::get);
                        assert_eq!(
                            object == Some(7),
                            near[0],
                            "{x} {tier:?} {samples:?} {resolution:?}"
                        );
                    }
                }
            }
        }
    }
}

/// Only what lights do is cheaper in `Low` (DECISIONS.md #136). Metal shows what is mirrored.
#[test]
fn ambient_light_is_the_same_in_both_tiers() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let mut stage = Stage::new(adapter);
        let (material, sun) = (stage.material, stage.sun);
        stage.apply(|c| {
            c.replace_material(
                material,
                MaterialDesc {
                    metallic: 1.0,
                    roughness: 0.5,
                    ..MaterialDesc::default()
                },
            );
        });
        let both = |stage: &mut Stage| {
            [MEDIUM, LOW].map(|tier| {
                stage.set(tier, OFF, NATIVE);
                let picture = stage.settled();
                assert_eq!(stage.drawn().mode, QualityMode::new(tier, OFF));
                picture
            })
        };
        let [medium, low] = both(&mut stage);
        assert_ne!(medium, low);
        stage.apply(|c| c.despawn_light(sun));
        let [medium, low] = both(&mut stage);
        assert_eq!(medium, low);
    }
}

/// Material types, with and without variants of their own for `Low`, and with two sides, in every mode.
#[test]
fn material_types_work_in_every_mode() {
    for adapter in adapters() {
        let mut id = None;
        let mut stage = Stage::with(
            &adapter,
            2,
            None,
            |mut scene| {
                id = Some(scene.add_material_type(SHEET));
                scene
            },
            Vec::new(),
        );
        let mut shading = MaterialShading::new(id.unwrap());
        shading.parameters[0] = [3.0, 0.06, 0.0, 0.0];
        shading.parameters[1] = [0.9, 0.3, 0.2, 1.0];
        shading.parameters[2] = [0.2, 0.9, 0.3, 0.7];
        let material = stage.material;
        let built_in = stage.picture();
        stage.apply(|c| c.set_material_shading(material, Some(shading)));
        let first = stage.settled();
        for (tier, samples) in MODES {
            stage.set(tier, samples, NATIVE);
            let picture = stage.settled();
            if draws(&adapter) {
                assert_ne!(picture, built_in);
                assert!(picture.difference(&first).0 < 12.0);
            }
        }
        // One that comes while another mode is drawn.
        stage.set(LOW, FOUR, NATIVE);
        let expected = stage.settled();
        let late = stage.apply(|c| {
            let id = c.add_material_type(MaterialProgram::from_package(&SHEET).unwrap());
            c.set_material_shading(
                material,
                Some(MaterialShading {
                    kind: id,
                    ..shading
                }),
            );
            id
        });
        let shown = |s: &Stage, id: MaterialTypeId| {
            let states = s.renderer.frame_data::<MaterialTypeStates>().unwrap();
            states.get(id).is_some_and(|s| !s.compiling && !s.waiting)
        };
        stage.until("settled", |s| shown(s, late));
        assert_eq!(stage.drawn().mode, QualityMode::new(LOW, FOUR));
        assert_eq!(stage.settled(), expected);
    }
}

/// Debug views have one sample and the default tier, and lamps light every mode.
#[test]
fn debug_views_and_lamps_work_with_modes() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter);
        stage.set(LOW, FOUR, HALF);
        let dark = stage.settled();
        stage.apply(|c| {
            c.spawn_light(Light::Point(PointLight {
                position: DVec3::new(0.0, 1.0, -1.2),
                lumens: 4.0e6,
                range: 10.0,
                ..PointLight::default()
            }))
        });
        stage.until("with lamps", |s| {
            s.drawn().mode == QualityMode::new(LOW, FOUR)
        });
        if draws(&adapter) {
            let start = Instant::now();
            while stage.picture().difference(&dark).0 < 1.0 {
                assert!(start.elapsed() < Duration::from_secs(20));
            }
        }
        for view in [
            DebugView::Normals,
            DebugView::Overdraw,
            DebugView::ObjectIds,
        ] {
            stage.look(|camera| camera.debug_view = view);
            stage.frame();
            assert_eq!(stage.drawn().mode, QualityMode::default());
        }
        stage.look(|camera| camera.debug_view = DebugView::None);
        stage.settled();
    }
}

/// With `Dynamic` another scale is the same graph with the same textures, and the size follows it.
#[test]
fn a_new_scale_makes_nothing_new() {
    for adapter in adapters() {
        let mut stage = Stage::with(&adapter, 2, None, |scene| scene, upscaler());
        stage.set(
            MEDIUM,
            FOUR,
            RenderResolution::Dynamic {
                least: 0.5,
                most: 0.9,
            },
        );
        let scaled = |scale: f32| ResolutionScale::nearest(scale);
        stage.scale = Some(scaled(0.5));
        stage.until("scaled", |s| {
            s.drawn().scene_size == (32, 32) && s.drawn().mode.anti_aliasing == FOUR
        });
        // Until what the targets of before had is gone.
        for _ in 0..12 {
            stage.frame();
        }
        let live = |s: &Stage| {
            let device = s.renderer.device();
            [
                ResourceKind::Texture,
                ResourceKind::BindGroup,
                ResourceKind::RenderPipeline,
            ]
            .map(|kind| device.live(kind))
        };
        let before = live(&stage);
        for at in 0..40 {
            let scale = scaled(0.5 + (at % 9) as f32 * 0.05);
            stage.scale = Some(scale);
            let report = stage.frame();
            assert!(report.counters.graph_cache_hit, "{at}");
            let size = (scale.get().min(0.9) * SIZE as f32).ceil() as u32;
            let (width, height) = stage.drawn().scene_size;
            assert!(
                width.abs_diff(size) <= 1 && width == height,
                "{width} {size}"
            );
        }
        assert_eq!(live(&stage), before);
    }
}

/// The upscaler is nearer to the picture with all pixels than the filter without it, and adds no color
/// that was not there.
#[test]
fn the_upscaler_is_better_than_the_filter() {
    for adapter in adapters().into_iter().filter(draws) {
        let shot = |features, sharpness: f32| {
            let mut stage = Stage::with(&adapter, 2, None, |scene| scene, features);
            let mut settings = RenderSettings::default();
            settings.set(UpscaleSettings { sharpness });
            stage.renderer.apply_settings(settings).unwrap();
            stage.size = 256;
            stage
                .renderer
                .resize_surface(stage.surface, 256, 256)
                .unwrap();
            let native = stage.settled();
            stage.set(MEDIUM, OFF, HALF);
            let half = stage.settled();
            (half.difference(&native).0, half)
        };
        let (plain, _) = shot(Vec::new(), 0.0);
        let (soft, soft_picture) = shot(upscaler(), 0.0);
        let (sharp, sharp_picture) = shot(upscaler(), 0.5);
        println!("mean difference: filter {plain}, upscaler {soft}, sharpened {sharp}");
        assert!(soft < plain && sharp < plain, "{plain} {soft} {sharp}");
        let range = |p: &Picture, c: usize| {
            let values = p.0.iter().skip(c).step_by(4);
            (*values.clone().min().unwrap(), *values.max().unwrap())
        };
        for channel in 0..3 {
            let (low, high) = range(&soft_picture, channel);
            let (sharp_low, sharp_high) = range(&sharp_picture, channel);
            assert!(sharp_low >= low && sharp_high <= high);
        }
    }
}

/// A part of larger targets shows what targets of that size show, with and without the upscaler.
#[test]
fn a_dynamic_scale_looks_like_the_same_fixed_one() {
    for adapter in adapters().into_iter().filter(draws) {
        for features in [Vec::new(), upscaler()] {
            let mut stage = Stage::with(&adapter, 2, None, |scene| scene, features);
            for (tier, samples) in [(MEDIUM, OFF), (LOW, FOUR)] {
                stage.scale = None;
                stage.set(tier, samples, HALF);
                let fixed = stage.settled();
                let dynamic = RenderResolution::Dynamic {
                    least: 0.5,
                    most: 1.0,
                };
                stage.scale = Some(ResolutionScale::nearest(0.5));
                stage.set(tier, samples, dynamic);
                assert_eq!(stage.picture(), fixed);
                assert_eq!(stage.drawn().scene_size, (32, 32));
                // And back to all pixels, which is the native picture.
                stage.scale = Some(ResolutionScale::nearest(1.0));
                let full = stage.picture();
                stage.set(tier, samples, NATIVE);
                assert_eq!(stage.picture(), full);
            }
        }
    }
}

/// What is drawn after the scene is hidden by it in every mode and at every resolution.
#[test]
fn lines_are_hidden_by_the_scene() {
    for adapter in adapters().into_iter().filter(draws) {
        let lines: Vec<Box<dyn RenderFeature>> = vec![Box::new(DebugLines::new())];
        let mut stage = Stage::with(&adapter, 2, None, |scene| scene, lines);
        for resolution in [NATIVE, HALF] {
            for (tier, samples) in MODES {
                stage.set(tier, samples, resolution);
                let without = stage.settled();
                let mut with = |z: f64| {
                    let at = |x| DVec3::new(x, 0.0, z);
                    stage
                        .apply(|c| c.debug_line(at(-5.0), at(5.0), LinearRgba::rgb(0.0, 1.0, 0.0)));
                    let picture = stage.picture();
                    let changed = |x: u32| (28..36).any(|y| picture.at(x, y) != without.at(x, y));
                    [2, 32].map(changed)
                };
                assert_eq!(
                    with(-6.0),
                    [true, false],
                    "{tier:?} {samples:?} {resolution:?}"
                );
                assert_eq!(
                    with(-1.0),
                    [true, true],
                    "{tier:?} {samples:?} {resolution:?}"
                );
            }
        }
    }
}

/// The depth of everything, with and without maps and with two sides, before its color: no other picture
/// in any mode.
#[test]
fn a_depth_prepass_changes_no_mode() {
    for adapter in adapters() {
        let mut id = None;
        let add = |mut scene: Scene3d| {
            id = Some(scene.add_material_type(SHEET));
            scene
        };
        let mut stage = Stage::with(&adapter, 2, None, add, Vec::new());
        let cube = stage.cube;
        stage.apply(|c| {
            let texels = [[90u8, 128, 230, 255], [128, 170, 220, 255]]
                .concat()
                .repeat(8);
            let map = ImageData::new(ImageFormat::Rgba8Unorm, 4, 4, texels).unwrap();
            let map = c.add_texture(map);
            let mapped = c.add_material(MaterialDesc {
                normal_texture: Some(map),
                ..MaterialDesc::default()
            });
            let mut shading = MaterialShading::new(id.unwrap());
            shading.parameters[0] = [3.0, 0.06, 0.0, 0.0];
            shading.parameters[1] = [0.9, 0.3, 0.2, 1.0];
            let sheet = c.add_material(MaterialDesc::default());
            c.set_material_shading(sheet, Some(shading));
            for (material, x) in [(mapped, -0.7), (sheet, 0.7)] {
                let mut place = turned(0.4);
                place.translation = DVec3::new(x, 0.2, -3.2);
                let _ = c.spawn_mesh(MeshInstance::new(cube, material, place));
            }
        });
        let mut pictures = Vec::new();
        for prepass in [DepthPrepass::Off, DepthPrepass::On] {
            let mut settings = RenderSettings::default();
            settings.set(prepass);
            stage.renderer.apply_settings(settings).unwrap();
            for (tier, samples) in MODES {
                stage.set(tier, samples, NATIVE);
                stage.settled();
                stage.until("complete", |s| {
                    let states = s.renderer.frame_data::<QualityStates>().unwrap();
                    states.modes().iter().all(|state| state.waiting == 0)
                });
                pictures.push(stage.picture());
            }
        }
        let (without, with) = pictures.split_at(MODES.len());
        assert_eq!(without, with);
    }
}
