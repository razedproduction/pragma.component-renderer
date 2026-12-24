//! Whole frames measured the same way on every provider: CPU time of the calling thread and GPU
//! time from the RHI's pass timestamps.
// Measurements: small counts and conversions for printing.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use std::error::Error;
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    BindingBudget, DeviceRequirements, FrameInput, FrameReport, RenderFeature, Renderer,
    RendererDescriptor,
};
use pragma_renderer::pragma_rhi::pragma_core::jobs::ThreadPool;
use pragma_renderer::pragma_rhi::{
    Adapter, DeviceFeatures, DeviceType, PassTime, PassTimes, PassTimingDescriptor,
    TimestampSupport,
};

/// Frames before a measurement: pipelines, uploads and buffers have settled.
const WARMUP: u64 = 30;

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
    submit: Series,
    record: Series,
    queue: Series,
    gpu: Series,
    interval: Series,
    last: Option<Instant>,
    counters: Option<pragma_renderer::core::FrameCounters>,
}

impl Budget {
    /// A renderer on a device with pass timestamps where the adapter has them.
    pub fn start(
        name: &'static str,
        adapter: &Adapter,
        features: Vec<Box<dyn RenderFeature>>,
    ) -> Result<(Self, Renderer), Box<dyn Error>> {
        let (desc, budget) = (RendererDescriptor::default(), BindingBudget::default());
        let mut needs = DeviceRequirements::renderer(adapter, &desc, budget)?;
        needs.features |= adapter.features() & DeviceFeatures::PASS_TIMESTAMPS;
        let device = needs.request(adapter, &desc)?;
        let mut renderer = Renderer::from_device(device, &desc, features, budget)?;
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
            submit: Series::default(),
            record: Series::default(),
            queue: Series::default(),
            gpu: Series::default(),
            interval: Series::default(),
            last: None,
            counters: None,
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
        if self.frames >= WARMUP {
            if alone {
                self.cpu.push(end - start);
            } else if let Some(last) = self.last {
                self.interval.push(end - last);
            }
        }
        self.last = (!alone).then_some(end);
        self.frames += 1;
        self.counters = Some(report.counters);
        Ok(report)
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
        }
        self.cpu.line(name, "CPU render()");
        self.submit.line(name, "  of it submit");
        self.record.line(name, "    of it record");
        self.queue.line(name, "    of it queue");
        self.gpu.line(name, "GPU passes");
        self.interval.line(name, "frame to frame");
    }
}
