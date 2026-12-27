//! Whole frames measured the same way on every provider: CPU time of the calling thread and GPU
//! time from the RHI's pass timestamps.
// Measurements: small counts and conversions for printing.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use std::error::Error;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    BindingBudget, DeviceRequirements, FrameInput, FrameReport, ProfileSink, RenderFeature,
    RenderSettings, Renderer, RendererDescriptor, ReplayEvent,
};
use pragma_renderer::d3::{QualityMode, QualityStates};
use pragma_renderer::pragma_rhi::pragma_core::jobs::ThreadPool;
use pragma_renderer::pragma_rhi::{
    Adapter, DeviceFeatures, DeviceType, PassTime, PassTimes, PassTimingDescriptor,
    TimestampSupport,
};

/// Frames before a measurement: pipelines, uploads and buffers have settled.
const WARMUP: u64 = 30;

/// How long the scopes of a frame with one name took, in nanoseconds.
struct Scope {
    name: &'static str,
    begun: Mutex<Option<Instant>>,
    sum: AtomicU64,
}

impl Scope {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            begun: Mutex::default(),
            sum: AtomicU64::default(),
        }
    }

    fn begin(&self, name: &str) {
        if name == self.name
            && let Ok(mut begun) = self.begun.lock()
        {
            *begun = Some(Instant::now());
        }
    }

    fn end(&self, name: &str) {
        if name == self.name
            && let Ok(mut begun) = self.begun.lock()
            && let Some(begun) = begun.take()
        {
            self.sum
                .fetch_add(begun.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
    }
}

struct Scopes([Scope; 4]);

impl ProfileSink for Scopes {
    fn begin(&self, name: &'static str) {
        for scope in &self.0 {
            scope.begin(name);
        }
    }

    fn end(&self, name: &'static str) {
        for scope in &self.0 {
            scope.end(name);
        }
    }
}

/// Frames measured one at a time, and then as many without a pause.
fn measured(adapter: &Adapter) -> u64 {
    // A software adapter takes long for a frame, and its times are of little use anyway.
    if adapter.info().device_type == DeviceType::Cpu {
        40
    } else {
        240
    }
}

#[derive(Default)]
struct Series(Vec<f64>);

impl Series {
    fn push(&mut self, time: Duration) {
        self.0.push(time.as_secs_f64() * 1e3);
    }

    fn line(&mut self, name: &str, what: &str) {
        self.0.sort_unstable_by(f64::total_cmp);
        let at = |percent: usize| {
            let last = self.0.len().saturating_sub(1);
            self.0.get(last * percent / 100).copied()
        };
        match (at(50), at(95), at(99)) {
            (Some(median), Some(p95), Some(p99)) => println!(
                "{name:12} {what:22} median {median:8.3} ms  p95 {p95:8.3} ms  p99 {p99:8.3} ms"
            ),
            _ => println!("{name:12} {what:22} not measured"),
        }
    }
}

/// The measurement of one scene.
///
/// The first half waits for the GPU before every frame, so that the CPU time holds no wait and
/// the GPU runs one frame alone. The second half does not: the time from frame to frame there is
/// what an application sees.
pub struct Budget {
    name: &'static str,
    support: TimestampSupport,
    times: PassTimes,
    frames: u64,
    /// Frames in each half.
    half: u64,
    cpu: Series,
    scopes: [Series; 4],
    sink: Arc<Scopes>,
    submit: Series,
    record: Series,
    queue: Series,
    gpu: Series,
    /// What the passes take, by their place in the frame; printed if `each_pass`.
    passes: Vec<Series>,
    names: Vec<String>,
    pub each_pass: bool,
    interval: Series,
    last: Option<Instant>,
    counters: Option<pragma_renderer::core::FrameCounters>,
    /// Of buffers and textures, after the first half.
    memory: Option<u64>,
    /// What the views are to be drawn in.
    pub mode: QualityMode,
}

impl Budget {
    /// A renderer on a device with pass timestamps where the adapter has them.
    pub fn start(
        name: &'static str,
        adapter: &Adapter,
        settings: RenderSettings,
        features: Vec<Box<dyn RenderFeature>>,
    ) -> Result<(Self, Renderer), Box<dyn Error>> {
        let (desc, budget) = (RendererDescriptor::default(), BindingBudget::default());
        let mut needs = DeviceRequirements::renderer(adapter, &desc, budget)?;
        needs.features |= adapter.features() & DeviceFeatures::PASS_TIMESTAMPS;
        let device = needs.request(adapter, &desc)?;
        let mut renderer = Renderer::from_device(device, &desc, features, budget)?;
        renderer.apply_settings(settings)?;
        let sink = Arc::new(Scopes(
            ["culling", "lights", "sprites", "shadows"].map(Scope::new),
        ));
        renderer.set_profile_sink(Some(sink.clone()));
        let support = renderer
            .device_mut()
            .enable_pass_timing(&PassTimingDescriptor::new(64, 8))?;
        let budget = Self {
            name,
            support,
            times: PassTimes::default(),
            frames: 0,
            half: measured(adapter),
            cpu: Series::default(),
            scopes: Default::default(),
            sink,
            submit: Series::default(),
            record: Series::default(),
            queue: Series::default(),
            gpu: Series::default(),
            passes: Vec::new(),
            names: Vec::new(),
            each_pass: false,
            interval: Series::default(),
            last: None,
            counters: None,
            memory: None,
            mode: QualityMode::default(),
        };
        Ok((budget, renderer))
    }

    /// How many frames to render.
    pub fn total(adapter: &Adapter) -> u64 {
        WARMUP + 2 * measured(adapter)
    }

    /// Renders and measures one frame.
    pub fn render(
        &mut self,
        renderer: &mut Renderer,
        pool: &ThreadPool,
        input: &FrameInput,
    ) -> Result<FrameReport, Box<dyn Error>> {
        let alone = self.frames < WARMUP + self.half;
        if alone {
            renderer.wait_idle()?;
        }
        self.collect(renderer)?;
        let start = Instant::now();
        let report = renderer.render(pool, input)?;
        let end = Instant::now();
        // A recording knows the passes in their order. Its first frame has none before it, so not the last ones
        // of a view that is smoothed over time.
        if self.each_pass && self.frames + 5 == WARMUP {
            renderer.start_recording();
        } else if self.each_pass && self.frames + 2 == WARMUP {
            let recording = renderer.finish_recording();
            let frame = recording.as_ref().and_then(|r| r.frames().last());
            self.names = frame.map_or_else(Vec::new, |frame| {
                let passes = frame.events.iter().filter_map(|event| match event {
                    ReplayEvent::Pass(name) => Some(name.clone()),
                    _ => None,
                });
                passes.collect()
            });
        }
        // The first frames say what the mode has to have; then they wait for it.
        if self.frames + 8 == WARMUP && self.mode != QualityMode::default() {
            self.settle(renderer, pool, input)?;
        }
        let scopes = self
            .sink
            .0
            .each_ref()
            .map(|scope| Duration::from_nanos(scope.sum.swap(0, Ordering::Relaxed)));
        if self.frames >= WARMUP {
            if alone {
                self.cpu.push(end - start);
                for (series, time) in self.scopes.iter_mut().zip(scopes) {
                    series.push(time);
                }
            } else if let Some(last) = self.last {
                self.interval.push(end - last);
            }
        }
        self.last = (!alone).then_some(end);
        self.frames += 1;
        self.counters = Some(report.counters);
        if self.frames == WARMUP + self.half {
            self.memory = renderer.device().memory_report().map(|m| m.allocated);
        }
        Ok(report)
    }

    /// Draws the same frame until every view has its mode with all pipelines.
    fn settle(
        &self,
        renderer: &mut Renderer,
        pool: &ThreadPool,
        input: &FrameInput,
    ) -> Result<(), Box<dyn Error>> {
        let start = Instant::now();
        loop {
            let states = renderer.frame_data::<QualityStates>();
            if states.is_some_and(|states| {
                states.modes().iter().all(|state| state.waiting == 0)
                    && states.cameras().all(|(_, drawn)| drawn.mode == self.mode)
            }) {
                return Ok(());
            }
            if start.elapsed().as_secs() > 60 {
                return Err(format!("the mode is not ready: {states:?}").into());
            }
            std::thread::sleep(Duration::from_millis(1));
            renderer.render(pool, input)?;
        }
    }

    /// Takes the reports of finished submissions. Those outside of frames are uploads.
    fn collect(&mut self, renderer: &mut Renderer) -> Result<(), Box<dyn Error>> {
        while renderer.device_mut().poll_pass_times(&mut self.times)? {
            let measured = self.frames > WARMUP && self.frames <= WARMUP + self.half;
            if !measured || self.times.frame().is_none() || self.times.passes().is_empty() {
                continue;
            }
            let cpu = self.times.cpu();
            self.submit.push(cpu.total);
            if let Some(time) = cpu.record {
                self.record.push(time);
            }
            if let Some(time) = cpu.queue {
                self.queue.push(time);
            }
            let mut sum = Duration::ZERO;
            let complete = self.times.passes().iter().all(|pass| match pass.time {
                PassTime::Measured(time) => {
                    sum += time;
                    true
                }
                _ => false,
            });
            if complete && self.times.untimed_passes() == 0 {
                self.gpu.push(sum);
                if self.each_pass {
                    self.collect_passes();
                }
            }
        }
        Ok(())
    }

    fn collect_passes(&mut self) {
        let passes = self.times.passes();
        if passes.len() != self.passes.len() {
            // Another frame than the last one.
            self.passes.clear();
            self.passes.resize_with(passes.len(), Series::default);
        }
        for (series, pass) in self.passes.iter_mut().zip(passes) {
            if let PassTime::Measured(time) = pass.time {
                series.push(time);
            }
        }
    }

    /// Prints the lines to compare. The GPU time is the sum of the passes: copies between them
    /// and waits for the previous one are not in it.
    pub fn print(mut self) {
        let name = self.name;
        if let Some(c) = self.counters {
            println!(
                "{name:12} {} views, {} passes, {} draws, {} triangles, GPU timestamps: {:?}",
                c.views, c.passes, c.draws, c.triangles, self.support
            );
            // Exact, and the same on every device: of the last frame.
            println!(
                "{name:12} {} instances, {} bytes uploaded, {} bind groups set, {} buffers set",
                c.instances, c.upload_bytes, c.bind_groups, c.buffers
            );
            println!(
                "{name:12} culling: {} groups and {} objects tested; left out {} by layers, \
                 {} by distance, {} small, {} out of view",
                c.culling.groups_tested,
                c.culling.tested,
                c.culling.layers,
                c.culling.distance,
                c.culling.small,
                c.culling.frustum
            );
            println!(
                "{name:12} levels of detail: {:?} objects, {} between two, {} triangles saved",
                c.lods.levels, c.lods.fading, c.lod_triangles_saved
            );
            println!(
                "{name:12} lights: {} in view, {} in clusters, at most {} in one, {} left out",
                c.lights.visible, c.lights.listed, c.lights.most, c.lights.overflow
            );
            let s = c.shadows;
            if s.views > 0 {
                println!(
                    "{name:12} shadows: {} lights, {} starved; {} views, {} drawn, {} postponed, {} from the \
                     cache; {} draws, {} instances",
                    s.lights,
                    s.starved,
                    s.views,
                    s.drawn,
                    s.postponed,
                    s.cached,
                    s.draws,
                    s.instances
                );
            }
        }
        if let Some(bytes) = self.memory {
            println!("{name:12} GPU memory: {:.1} MiB", bytes as f64 / 1048576.0);
        }
        self.cpu.line(name, "CPU render()");
        let [culling, lights, sprites, shadows] = &mut self.scopes;
        culling.line(name, "  of it culling");
        lights.line(name, "  of it lights");
        if self.counters.is_some_and(|c| c.sprites > 0) {
            sprites.line(name, "  of it sprites");
        }
        if self.counters.is_some_and(|c| c.shadows.views > 0) {
            shadows.line(name, "  of it shadows");
        }
        self.submit.line(name, "  of it submit");
        self.record.line(name, "    of it record");
        self.queue.line(name, "    of it queue");
        self.gpu.line(name, "GPU passes");
        for (at, series) in self.passes.iter_mut().enumerate() {
            let pass = self.names.get(at).map_or("?", String::as_str);
            series.line(name, &format!("  {pass}"));
        }
        self.interval.line(name, "frame to frame");
    }
}
