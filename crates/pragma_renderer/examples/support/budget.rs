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
    RenderSettings, RenderWarning, Renderer, RendererDescriptor, ReplayEvent,
};
use pragma_renderer::d3::{PbrTier, QualityMode, QualityStates};
use pragma_renderer::pragma_rhi::pragma_core::jobs::ThreadPool;
use pragma_renderer::pragma_rhi::{
    Adapter, DeviceFeatures, DeviceType, PassTime, PassTimes, PassTimingDescriptor,
    TimestampSupport,
};

/// Frames before a measurement: pipelines, uploads and buffers have settled.
const WARMUP: u64 = 30;
/// The first frame that is recorded for the names of the passes.
const RECORDED: u64 = WARMUP - 4;

/// What has not drawn everything costs less than it should. A pipeline that failed is told once, in any frame, and what
/// it would have drawn is missing from then on.
pub fn check(report: &FrameReport) -> Result<(), Box<dyn Error>> {
    let failed = report.warnings.iter().find(|warning| {
        matches!(
            warning,
            RenderWarning::PipelineFailed { .. }
                | RenderWarning::AssetFailed { .. }
                | RenderWarning::FeatureQuarantined { .. }
        )
    });
    match failed {
        Some(warning) => Err(format!("the scene is not complete: {warning:?}").into()),
        None => Ok(()),
    }
}

/// How long the scopes of a frame with one name took, in nanoseconds.
struct Scope {
    name: &'static str,
    begun: Mutex<Option<Instant>>,
    sum: AtomicU64,
}

/// Passes that only copy.
const COPIES: [&str; 3] = ["3d shadow copies", "3d shadow shift", "3d shadow shifted"];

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
    /// What the passes of each frame took, by their place in it, with the number of the frame; for `each_pass`.
    passes: Vec<(u64, Vec<Duration>)>,
    /// By name, in the order in which they came first.
    named: Vec<(String, Series)>,
    pub each_pass: bool,
    interval: Series,
    last: Option<Instant>,
    counters: Option<pragma_renderer::core::FrameCounters>,
    /// Of buffers and textures, after the first half.
    memory: Option<(u64, u64, u64)>,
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
            named: Vec::new(),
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
        check(&report)?;
        // A recording knows the passes of every frame in their order: not all frames have the same. Its first frame
        // has none before it, so not the last ones of a view that is smoothed over time.
        if self.each_pass && self.frames + 1 == RECORDED {
            renderer.start_recording();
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
        if self.each_pass && self.frames == WARMUP + self.half {
            renderer.wait_idle()?;
            self.collect(renderer)?;
            self.name_passes(renderer)?;
        }
        self.counters = Some(report.counters);
        if self.frames == WARMUP + self.half {
            self.memory = renderer
                .device()
                .memory_report()
                .map(|m| (m.allocated, m.allocations, m.blocks));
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
        let mut lower = 0;
        loop {
            let states = renderer.frame_data::<QualityStates>();
            let drawn = |mode| {
                states.is_some_and(|states| {
                    states.modes().iter().all(|state| state.waiting == 0)
                        && states.cameras().all(|(_, drawn)| drawn.mode == mode)
                })
            };
            if drawn(self.mode) {
                return Ok(());
            }
            // Without surroundings and probes `High` is `Medium`, whatever the frames wait for.
            let medium = QualityMode::new(PbrTier::Medium, self.mode.anti_aliasing);
            lower = if drawn(medium) { lower + 1 } else { 0 };
            if self.mode.tier == PbrTier::High && lower > 60 {
                println!("nothing for the tier high here (see --around): drawn as medium");
                return Ok(());
            }
            if start.elapsed().as_secs() > 60 {
                return Err(format!("the mode is not ready: {states:?}").into());
            }
            std::thread::sleep(Duration::from_millis(1));
            check(&renderer.render(pool, input)?)?;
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

    /// The GPU was waited for before every frame: what comes now is of the last one.
    fn collect_passes(&mut self) {
        let times = self.times.passes().iter().map(|pass| match pass.time {
            PassTime::Measured(time) => time,
            _ => Duration::ZERO,
        });
        self.passes
            .push((self.frames.saturating_sub(1), times.collect()));
    }

    /// Finds the names of the passes in the recording of their frames.
    fn name_passes(&mut self, renderer: &mut Renderer) -> Result<(), Box<dyn Error>> {
        let recording = renderer
            .finish_recording()
            .ok_or("nothing recorded the passes")?;
        for (frame, times) in self.passes.drain(..) {
            let at = frame.checked_sub(RECORDED).map(usize::try_from);
            let recorded = at.transpose()?.and_then(|at| recording.frames().get(at));
            let events = recorded.ok_or("a frame was not recorded")?.events.iter();
            let names = events.filter_map(|event| match event {
                ReplayEvent::Pass(name) => Some(name.as_str()),
                _ => None,
            });
            // Nobody measures copies: `frame to frame` has them.
            let names = names.filter(|name| !COPIES.contains(name));
            if names.clone().count() != times.len() {
                return Err("a frame has other passes than its recording".into());
            }
            for (name, time) in names.zip(times) {
                let known = self.named.iter().position(|(known, _)| known == name);
                let at = known.unwrap_or_else(|| {
                    self.named.push((name.to_owned(), Series::default()));
                    self.named.len() - 1
                });
                if let Some((_, series)) = self.named.get_mut(at) {
                    series.push(time);
                }
            }
        }
        Ok(())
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
                     cache, {} into it, {} moved on; {} draws, {} instances",
                    s.lights,
                    s.starved,
                    s.views,
                    s.drawn,
                    s.postponed,
                    s.cached,
                    s.cache_draws,
                    s.moved_on,
                    s.draws,
                    s.instances
                );
            }
        }
        if let Some((bytes, allocations, blocks)) = self.memory {
            println!(
                "{name:12} GPU memory: {:.1} MiB in {allocations} allocations of {blocks} blocks",
                bytes as f64 / 1048576.0
            );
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
        let frames = self.gpu.0.len();
        for (pass, series) in &mut self.named {
            // One that only some frames have: its times are of those.
            let of = match series.0.len() {
                count if count < frames => format!(" ({count} of {frames} frames)"),
                _ => String::new(),
            };
            series.line(name, &format!("  {pass}{of}"));
        }
        self.interval.line(name, "frame to frame");
    }
}
