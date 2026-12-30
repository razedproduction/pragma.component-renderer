//! Compute pipelines in the renderer's cache (DECISIONS.md #202): they are registered, prewarmed, compiled
//! in the frame that needs them, given up and replayed like all others.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

#[path = "support/gpu.rs"]
mod gpu;

use std::sync::{Arc, Mutex};

use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer_core::pragma_rhi::{self as rhi, *};
use pragma_renderer_core::{
    Criticality, FrameInput, FrameRecorder, FrameReport, InitContext, PipelineKey, PrepareContext,
    RenderError, RenderFeature, RenderGraphBuilder, RenderWarning, Renderer, RendererDescriptor,
    ReplayEvent, ShaderPackage, ViewDesc,
};

static SHADERS: ShaderPackage = include!("shaders/package.rs");

/// What the feature does in a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Do {
    /// Takes what is there.
    Take,
    /// Cannot do without them.
    Require,
    RequireWrong,
    Retire,
    Again,
}

#[derive(Debug)]
struct State {
    job: Do,
    layout: Option<PipelineLayout>,
    keys: [PipelineKey; 2],
    /// Without an entry point, where the root has two.
    wrong: PipelineKey,
    found: Result<[Option<ComputePipeline>; 2], RenderError>,
}

#[derive(Clone)]
struct Steps(Arc<Mutex<Option<State>>>);

impl RenderFeature for Steps {
    fn name(&self) -> &'static str {
        "steps"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&SHADERS)?;
        let (device, cache) = cx.pipeline_parts();
        let group = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }],
        })?;
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[group],
        })?;
        let mut key = |entry| cache.register_compute("test::steps", &[], layout, entry);
        let keys = [key(Some("fill"))?, key(Some("twice"))?];
        assert_eq!(key(Some("fill"))?, keys[0]);
        let wrong = key(None)?;
        *self.0.lock().unwrap() = Some(State {
            job: Do::Take,
            layout: Some(layout),
            keys,
            wrong,
            found: Ok([None; 2]),
        });
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let mut state = self.0.lock().unwrap();
        let state = state.as_mut().unwrap();
        let keys = state.keys;
        state.found = match state.job {
            Do::Take => Ok(keys.map(|key| cx.compute_pipeline(key))),
            Do::Require => cx.require_compute_pipelines(keys).map(|all| all.map(Some)),
            Do::RequireWrong => {
                let all = cx.require_compute_pipelines([keys[0], state.wrong]);
                all.map(|all| all.map(Some))
            }
            Do::Retire => {
                cx.retire_pipeline(keys[1])?;
                Ok(keys.map(|key| cx.compute_pipeline(key)))
            }
            Do::Again => {
                let (layout, entry) = (state.layout.unwrap(), Some("twice"));
                let key = cx.register_compute_pipeline("test::steps", &[], layout, entry)?;
                assert_eq!(key, keys[1]);
                Ok(keys.map(|key| cx.compute_pipeline(key)))
            }
        };
        Ok(())
    }
    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

struct World {
    renderer: Renderer,
    steps: Steps,
    pool: ThreadPool,
    input: FrameInput,
}

impl World {
    fn new(adapter: &Adapter) -> Self {
        let steps = Steps(Arc::default());
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(steps.clone())];
        Self {
            renderer: Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap(),
            steps,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn set(&self, job: Do) {
        self.steps.0.lock().unwrap().as_mut().unwrap().job = job;
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        report
    }

    fn found(&self) -> Result<[Option<ComputePipeline>; 2], RenderError> {
        self.steps.0.lock().unwrap().as_ref().unwrap().found.clone()
    }

    fn keys(&self) -> [PipelineKey; 2] {
        self.steps.0.lock().unwrap().as_ref().unwrap().keys
    }

    fn live(&self, kind: ResourceKind) -> usize {
        self.renderer.device().live(kind)
    }
}

fn adapters() -> Vec<Adapter> {
    let mut all = gpu::gpu_adapters();
    all.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    all
}

#[test]
fn a_frame_gets_the_compute_pipelines_that_it_needs() {
    for adapter in adapters() {
        let mut world = World::new(&adapter);
        let before = [ResourceKind::ComputePipeline, ResourceKind::ShaderModule]
            .map(|kind| world.live(kind));
        // Nobody compiled them.
        let report = world.frame();
        assert_eq!(report.counters.pipeline_skips, 2);
        assert_eq!(world.found(), Ok([None; 2]));

        world.set(Do::Require);
        let report = world.frame();
        assert_eq!(report.counters.pipeline_compiles, 2);
        let made = world.found().unwrap();
        assert!(made.iter().all(Option::is_some) && made[0] != made[1]);
        assert_eq!(world.live(ResourceKind::ComputePipeline), before[0] + 2);
        assert_eq!(world.frame().counters.pipeline_compiles, 0);
        world.set(Do::Take);
        assert_eq!(world.frame().counters.pipeline_skips, 0);
        assert_eq!(world.found().unwrap(), made);

        // Given up, and wanted again.
        world.set(Do::Retire);
        world.frame();
        assert_eq!(world.found(), Ok([made[0], None]));
        assert_eq!(world.live(ResourceKind::ComputePipeline), before[0] + 1);
        world.set(Do::Again);
        world.frame();
        world.set(Do::Require);
        assert_eq!(world.frame().counters.pipeline_compiles, 1);
        assert!(world.found().unwrap()[1].is_some());

        // One that does not compile: an error each time, a warning once.
        world.set(Do::RequireWrong);
        let failures = |report: &FrameReport| {
            let failed = |w: &&RenderWarning| matches!(w, RenderWarning::PipelineFailed { .. });
            report.warnings.iter().filter(failed).count()
        };
        for count in [1, 0] {
            assert_eq!(failures(&world.frame()), count);
            assert!(matches!(world.found(), Err(RenderError::Invalid { .. })));
        }
        // No module stays.
        assert_eq!(world.live(ResourceKind::ShaderModule), before[1]);

        // A new device has them cold.
        world.renderer.simulate_device_loss();
        world.renderer.recover(&adapter).unwrap();
        assert_eq!(world.frame().counters.pipeline_skips, 2);
        world.set(Do::Require);
        world.frame();
        assert!(world.found().is_ok());
    }
}

#[test]
fn a_prewarm_brings_compute_pipelines_and_a_frame_may_wait_for_it() {
    for adapter in adapters() {
        let mut world = World::new(&adapter);
        let executor = Executor::new(&world.pool, AsyncConfig::default()).unwrap();
        let keys = world.keys();
        world.renderer.start_recording();
        world.frame();
        assert_eq!(world.renderer.prewarm(&keys, &executor).unwrap().pending, 2);
        // It is at work on them: this frame waits, and nothing compiles twice.
        world.set(Do::Require);
        assert_eq!(world.frame().counters.pipeline_compiles, 2);
        assert!(world.found().is_ok());
        assert_eq!(world.renderer.prewarm_progress(&keys).ready, 2);
        let bytes = world.renderer.finish_recording().unwrap().write().unwrap();
        let recording = FrameRecorder::read(&bytes).unwrap();
        assert_eq!(recording.prewarm_keys(), keys);

        let mut other = World::new(&adapter);
        let steps = other.steps.clone();
        let mut frame = 0;
        recording
            .replay(&mut other.renderer, &other.pool, |renderer, recorded| {
                if recorded.events.contains(&ReplayEvent::Prewarm(0)) {
                    renderer.prewarm(&keys, &executor)?;
                }
                if frame == 1 {
                    steps.0.lock().unwrap().as_mut().unwrap().job = Do::Require;
                }
                frame += 1;
                Ok(())
            })
            .unwrap();
        assert!(other.found().is_ok());

        // Or it takes them as they come.
        let mut world = World::new(&adapter);
        world.renderer.prewarm(&keys, &executor).unwrap();
        let start = std::time::Instant::now();
        while world.renderer.prewarm_progress(&keys).ready < 2 {
            world.frame();
            assert!(start.elapsed().as_secs() < 60, "no completion");
            std::thread::yield_now();
        }
        assert_eq!(world.frame().counters.pipeline_skips, 0);
        assert!(world.found().unwrap().iter().all(Option::is_some));
    }
}
