//! The threads that compile belong to the program: they may be at work on something else for as long as they like, and
//! their queue may be full. No frame waits for them, and nothing is given up because of them.
#![cfg(all(feature = "2d", feature = "3d", feature = "post"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use pragma_renderer::core::{
    AntiAliasing, FrameInput, FrameReport, LargeTransform, MaterialDesc, MeshData, PendingPipeline,
    PipelineStage, QualityLevel, RenderFeature, RenderResolution, RenderSettings, RenderTarget,
    RenderWarning, Renderer, RendererDescriptor, SceneCommands, SettingsState, SurfaceDesc,
};
use pragma_renderer::d3::{
    Atmosphere, Camera, Environment, MeshInstance, PbrSettings, Scene3d, Scene3dCommands,
    ShadowSettings,
};
use pragma_renderer::pragma_math::Vec3;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor, SimulatedFailure};

/// An executor with one thread, which a job of the program holds.
struct Busy {
    executor: Executor,
    gate: Option<Sender<()>>,
    /// Whether the job is over: after half a minute it gives up, so that a test that waits for it fails.
    over: Arc<AtomicBool>,
}

impl Busy {
    fn new(pool: &ThreadPool, queue: usize) -> Self {
        let config = AsyncConfig::default()
            .with_blocking_threads(1)
            .with_blocking_capacity(queue);
        let executor = Executor::new(pool, config).unwrap();
        let (gate, open) = channel::<()>();
        let over = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&over);
        let job = executor.unblock(move || {
            let _ = open.recv_timeout(Duration::from_secs(30));
            done.store(true, Ordering::Release);
        });
        job.detach();
        Self {
            executor,
            gate: Some(gate),
            over,
        }
    }

    fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// The program's job ends.
    fn free(&mut self) {
        self.gate = None;
    }
}

struct Stage {
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
}

impl Stage {
    fn new() -> Self {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
        let mut renderer =
            Renderer::new(&adapter, &RendererDescriptor::default(), features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 64,
                height: 64,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut stage = Self {
            renderer,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        };
        stage.apply(|c| {
            let camera = Camera {
                position: Vec3::new(0.0, 0.0, 5.0).as_dvec3(),
                ..Camera::new(RenderTarget::Surface(surface))
            };
            let _ = c.spawn_camera(camera);
            let mesh = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
            let material = c.add_material(MaterialDesc::default());
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
        });
        stage
    }

    fn frame(&mut self) -> FrameReport {
        self.input = self.input.next(1.0 / 60.0);
        self.renderer.render(&self.pool, &self.input).unwrap()
    }

    fn apply<T>(&mut self, f: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let made = f(&mut commands);
        self.renderer.apply(commands).unwrap();
        made
    }
}

/// A frame needs what a prewarm has in the queue: it makes that itself.
#[test]
fn a_frame_does_not_wait_for_threads_that_do_something_else() {
    let mut stage = Stage::new();
    let mut busy = Busy::new(&stage.pool, 1024);
    let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
    stage.renderer.prewarm(&keys, &busy.executor).unwrap();
    for _ in 0..3 {
        assert_eq!(stage.frame().counters.instances, 1);
    }
    stage.apply(|c| {
        c.set_environment(Environment {
            atmosphere: Some(Atmosphere::default()),
            ..Environment::default()
        });
    });
    let mut made = 0;
    for _ in 0..3 {
        let report = stage.frame();
        assert!(!busy.is_over(), "the frame waited for the program's job");
        assert_eq!(report.warnings, []);
        assert_eq!(report.quarantined, [""; 0]);
        made += report.counters.pipeline_stalls;
    }
    assert!(made > 0, "the atmosphere needs some");
    // The rest arrives when the thread is free, and nothing twice.
    busy.free();
    for _ in 0..2000 {
        if stage.renderer.prewarm_progress(&keys).pending == 0 {
            break;
        }
        stage.frame();
        std::thread::sleep(Duration::from_millis(2));
    }
    let progress = stage.renderer.prewarm_progress(&keys);
    assert_eq!((progress.pending, progress.failed), (0, 0));
}

/// A program may say in every frame what it wants: that is no reason for it never to come.
#[test]
fn settings_that_are_given_in_every_frame_arrive() {
    let mut stage = Stage::new();
    let executor = Executor::new(&stage.pool, AsyncConfig::default()).unwrap();
    stage.renderer.set_executor(Some(executor));
    stage.frame();
    let mut arrived = 0;
    for _ in 0..3000 {
        let settings = stage.renderer.quality_settings(QualityLevel::High);
        stage.renderer.apply_settings(settings).unwrap();
        arrived += u32::from(stage.frame().settings == SettingsState::Changed);
        if arrived > 0 && stage.renderer.coming_settings().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(arrived, 1);
    // They are there: to say it again begins nothing.
    let settings = stage.renderer.quality_settings(QualityLevel::High);
    stage.renderer.apply_settings(settings).unwrap();
    assert_eq!(stage.frame().settings, SettingsState::Current);
}

/// What waits comes, then what was said last, and nothing of what was said in between.
#[test]
fn the_newest_settings_wait_behind_those_that_are_on_their_way() {
    let mut stage = Stage::new();
    let executor = Executor::new(&stage.pool, AsyncConfig::default()).unwrap();
    stage.renderer.set_executor(Some(executor));
    stage.frame();
    let tier = |stage: &Stage| {
        let settings = stage.renderer.settings().get::<PbrSettings>().cloned();
        settings.unwrap_or_default().tier
    };
    let of = |stage: &Stage, level| {
        let settings = stage.renderer.quality_settings(level);
        settings.get::<PbrSettings>().unwrap().tier
    };
    let levels = [QualityLevel::High, QualityLevel::Medium, QualityLevel::Low];
    let [first, between, last] = levels.map(|level| of(&stage, level));
    assert!(first != last && between != last, "they differ in the tier");
    for level in levels {
        let settings = stage.renderer.quality_settings(level);
        stage.renderer.apply_settings(settings).unwrap();
        stage.frame();
    }
    let mut seen = Vec::new();
    for _ in 0..5000 {
        if stage.frame().settings == SettingsState::Changed {
            seen.push(tier(&stage));
        }
        if stage.renderer.coming_settings().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(seen, [first, last]);
}

/// Who goes back to what is shown waits for nothing.
#[test]
fn going_back_is_done_at_once() {
    let mut stage = Stage::new();
    let executor = Executor::new(&stage.pool, AsyncConfig::default()).unwrap();
    stage.renderer.set_executor(Some(executor));
    stage.frame();
    let settings = stage.renderer.quality_settings(QualityLevel::High);
    stage.renderer.apply_settings(settings).unwrap();
    assert_eq!(stage.frame().settings, SettingsState::Waiting);
    let now = stage.renderer.settings().clone();
    stage.renderer.apply_settings(now).unwrap();
    assert!(stage.renderer.coming_settings().is_none());
    assert_eq!(stage.frame().settings, SettingsState::Current);
}

/// One thing is changed in what was given last, also while that still waits.
#[test]
fn a_change_keeps_the_rest() {
    let mut stage = Stage::new();
    let executor = Executor::new(&stage.pool, AsyncConfig::default()).unwrap();
    stage.renderer.set_executor(Some(executor));
    stage.frame();
    let best = stage.renderer.quality_settings(QualityLevel::High);
    stage.renderer.apply_settings(best.clone()).unwrap();
    stage.frame();
    let shadows = |settings: &mut RenderSettings| {
        settings.change(|shadows: &mut ShadowSettings| shadows.soft_sun = true);
    };
    stage.renderer.change_settings(shadows).unwrap();
    let mut wanted = best.clone();
    shadows(&mut wanted);
    assert!(wanted != best);
    assert!(*stage.renderer.coming_settings().unwrap() == wanted);
    for _ in 0..3000 {
        stage.frame();
        if stage.renderer.coming_settings().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(*stage.renderer.settings() == wanted);
    wanted.remove::<ShadowSettings>();
    assert!(wanted.get::<ShadowSettings>().is_none() && wanted != best);
}

/// The queue of the executor has room for four: all is made a little later, and nothing is given up.
#[test]
fn a_full_queue_only_takes_longer() {
    let mut stage = Stage::new();
    let config = AsyncConfig::default()
        .with_blocking_threads(1)
        .with_blocking_capacity(4);
    let executor = Executor::new(&stage.pool, config).unwrap();
    let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
    assert!(keys.len() > 100);
    stage.renderer.prewarm(&keys, &executor).unwrap();
    // These need pipelines of the renderer's own as well.
    stage.renderer.set_executor(Some(executor));
    stage.frame();
    let smooth = |settings: &mut RenderSettings| {
        settings.set(AntiAliasing::Msaa4);
        settings.set(RenderResolution::Scale(0.5));
    };
    stage.renderer.change_settings(smooth).unwrap();
    let mut changed = false;
    for _ in 0..20_000 {
        let report = stage.frame();
        assert_eq!(report.warnings, []);
        changed |= report.settings == SettingsState::Changed;
        let progress = stage.renderer.prewarm_progress(&keys);
        assert_eq!(progress.failed, 0);
        if changed && progress.pending == 0 && stage.renderer.compiling_pipelines() == 0 {
            return;
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    panic!("{:?}", stage.renderer.prewarm_progress(&keys));
}

/// Nothing gets on: the report says so once, with what waits for what.
#[test]
fn pipelines_that_do_not_get_on_are_named() {
    let mut stage = Stage::new();
    let mut busy = Busy::new(&stage.pool, 1024);
    let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
    let some = &keys[keys.len() - 5..];
    stage.renderer.prewarm(some, &busy.executor).unwrap();
    let stalled = |report: FrameReport| {
        let of = |w| match w {
            RenderWarning::PipelinesStalled { waiting } => Some(waiting),
            _ => None,
        };
        report.warnings.into_iter().find_map(of)
    };
    let mut said = Vec::new();
    for frame in 0..2000 {
        said.extend(stalled(stage.frame()).map(|waiting| (frame, waiting)));
    }
    let [(frame, waiting)] = &said[..] else {
        panic!("{said:?}")
    };
    assert!((590..=620).contains(frame), "ten seconds: {frame}");
    let of: Vec<_> = waiting
        .iter()
        .map(|of| (of.key.unwrap(), of.stage))
        .collect();
    let wanted: Vec<_> = some
        .iter()
        .map(|key| (*key, PipelineStage::Module))
        .collect();
    assert_eq!(of, wanted);
    let progress = stage.renderer.prewarm_progress(&keys);
    assert_eq!(progress.pending, progress.cold + 5);
    let cold = |of: &PendingPipeline| of.stage == PipelineStage::Cold;
    assert_eq!(
        stage.renderer.pending_pipelines().filter(cold).count(),
        progress.cold
    );
    busy.free();
    for _ in 0..3000 {
        assert_eq!(stalled(stage.frame()), None);
        if stage.renderer.prewarm_progress(some).pending == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("they do not come");
}

/// The driver cannot compile what a frame needs at once: that is reported, the rest is drawn, and it is there after a
/// new try.
#[test]
fn a_pipeline_that_the_driver_refuses_is_reported() {
    let mut stage = Stage::new();
    stage.frame();
    let device = stage.renderer.device_mut();
    device.simulate_failure(SimulatedFailure::Pipeline);
    stage.apply(|c| {
        c.set_environment(Environment {
            atmosphere: Some(Atmosphere::default()),
            ..Environment::default()
        });
    });
    let report = stage.frame();
    assert!(
        !report.warnings.is_empty() || !report.quarantined.is_empty(),
        "{report:?}"
    );
    for name in report.quarantined {
        stage.renderer.retry_feature(name).unwrap();
    }
    let report = stage.frame();
    assert_eq!(report.quarantined, [""; 0]);
    assert_eq!(report.counters.instances, 1);
}
