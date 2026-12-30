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
    FrameInput, FrameReport, LargeTransform, MaterialDesc, MeshData, RenderFeature, RenderTarget,
    Renderer, RendererDescriptor, SceneCommands, SurfaceDesc,
};
use pragma_renderer::d3::{
    Atmosphere, Camera, Environment, MeshInstance, Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::Vec3;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor};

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
