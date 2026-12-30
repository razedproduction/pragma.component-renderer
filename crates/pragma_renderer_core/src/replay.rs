//! Versioned, length-delimited frame input stream. All numbers are little endian.

use crate::{
    FrameInput, FrameOutcome, FrameReport, ObjectId, RawId, RenderError, Renderer, SkipReason,
    SurfaceId, SurfaceOutcome,
};
use pragma_rhi::pragma_core::jobs::ThreadPool;

/// Version 2 has the resolution scale; streams of version 1 are read without one.
const MAGIC: &[u8; 8] = b"PRFR\x02\0\0\0";
const OLD_MAGIC: &[u8; 8] = b"PRFR\x01\0\0\0";
const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_RECORDS: usize = 1_000_000;

fn invalid() -> RenderError {
    RenderError::invalid("recording", "invalid version, length or event")
}

/// A boundary event. User-defined commands and settings use the engine's codec.
///
/// ```
/// use pragma_renderer_core::ReplayEvent;
/// let event=ReplayEvent::Payload(vec![1,2,3]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplayEvent {
    /// Opaque engine or plugin command bytes.
    Payload(Vec<u8>),
    /// Settings were installed. Resolve the matching snapshot in the replay callback.
    Settings,
    /// Feature reinitialization.
    Retry(String),
    /// Shader module name and replacement source.
    Shader(String, String),
    /// Device was rebuilt.
    Recovery,
    /// Current surface ID, width and height.
    Surface(SurfaceId, u32, u32),
    /// Scheduled prewarm key in registration order.
    Prewarm(u32),
    /// Completed job in registration order.
    Pipeline(u32),
    /// A run-time pipeline arrived, by its slot.
    RuntimePipeline(u32),
    /// The compiler finished with a run-time shader, by the number of the compilation.
    ShaderCompiled(u32),
    /// First request for a cold variant this frame, including skips and fallbacks.
    Requested(u32),
    /// Recorded graph pass.
    Pass(String),
    /// Feature quarantined at the end of the frame.
    Quarantine(String),
    /// A frame's surface outcome.
    Outcome(SurfaceOutcome),
}

/// A recorded frame. Resolve the asset batch by its content hash before rendering.
///
/// ```
/// # fn inspect(frame:&pragma_renderer_core::RecordedFrame){
/// println!("frame {} expected {:016x}",frame.input.frame(),frame.capture_hash);
/// # }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedFrame {
    /// Clock, decisions and exact asset completion mask.
    pub input: FrameInput,
    /// Content hash of the extracted asset batch.
    pub asset_hash: u64,
    /// Expected draw-stream hash.
    pub capture_hash: u64,
    /// Expected presentation decision.
    pub outcome: FrameOutcome,
    /// Ordered boundary records, including application-provided payloads.
    pub events: Vec<ReplayEvent>,
}

/// Off by default. Attach with [`Renderer::start_recording`]. The stream
/// holds at most 256 MiB and one million frames. Cut ranges require the
/// corresponding initial scene state when replayed.
///
/// ```
/// use pragma_renderer_core::FrameRecorder;
/// let recording=FrameRecorder::default();
/// assert_eq!(FrameRecorder::read(&recording.write()?)?.frames().len(),0);
/// # Ok::<(),pragma_renderer_core::RenderError>(())
/// ```
#[derive(Debug, Default)]
pub struct FrameRecorder {
    frames: Vec<RecordedFrame>,
    event_count: usize,
    pub(crate) events: Vec<ReplayEvent>,
    bytes: usize,
}

fn code(outcome: FrameOutcome) -> u8 {
    match outcome {
        FrameOutcome::Presented => 0,
        FrameOutcome::Skipped(reason) => match reason {
            SkipReason::NoSurface => 1,
            SkipReason::Resized => 2,
            SkipReason::SurfaceLost => 3,
            SkipReason::Occluded => 4,
            SkipReason::Timeout => 5,
            SkipReason::Minimized => 6,
            SkipReason::FeatureFailed => 7,
            SkipReason::WindowGone => 8,
            SkipReason::MakesRoom => 9,
            SkipReason::UploadsLost => 10,
        },
    }
}

fn outcome(code: u8) -> Result<FrameOutcome, RenderError> {
    Ok(FrameOutcome::Skipped(match code {
        0 => return Ok(FrameOutcome::Presented),
        1 => SkipReason::NoSurface,
        2 => SkipReason::Resized,
        3 => SkipReason::SurfaceLost,
        4 => SkipReason::Occluded,
        5 => SkipReason::Timeout,
        6 => SkipReason::Minimized,
        7 => SkipReason::FeatureFailed,
        8 => SkipReason::WindowGone,
        9 => SkipReason::MakesRoom,
        10 => SkipReason::UploadsLost,
        _ => return Err(invalid()),
    }))
}

struct Writer(Vec<u8>);
impl Writer {
    fn add(&mut self, bytes: &[u8]) -> Result<(), RenderError> {
        if self.0.len().saturating_add(bytes.len()) > MAX_BYTES {
            return Err(invalid());
        }
        self.0
            .try_reserve(bytes.len())
            .map_err(|_| RenderError::out_of_memory(bytes.len()))?;
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn length(&mut self, n: usize) -> Result<(), RenderError> {
        self.add(&u32::try_from(n).map_err(|_| invalid())?.to_le_bytes())
    }
    fn blob(&mut self, bytes: &[u8]) -> Result<(), RenderError> {
        self.length(bytes.len())?;
        self.add(bytes)
    }
    fn frame(&mut self, f: &RecordedFrame) -> Result<(), RenderError> {
        self.add(&f.input.frame().to_le_bytes())?;
        self.add(&f.input.time().to_le_bytes())?;
        self.add(&f.input.delta().to_le_bytes())?;
        self.add(&[u8::from(f.input.decisions().is_some())])?;
        self.add(&f.input.decisions().unwrap_or_default().to_le_bytes())?;
        self.add(&f.input.ready_assets().to_le_bytes())?;
        self.add(&[f.input.resolution_scale().map_or(0, |scale| scale.steps())])?;
        self.add(&f.asset_hash.to_le_bytes())?;
        self.add(&f.capture_hash.to_le_bytes())?;
        self.add(&[code(f.outcome)])?;
        if f.events.len() > MAX_RECORDS {
            return Err(invalid());
        }
        self.length(f.events.len())?;
        for e in &f.events {
            use ReplayEvent as E;
            match e {
                E::Payload(b) => {
                    self.add(&[0])?;
                    self.blob(b)?;
                }
                E::Settings => self.add(&[1])?,
                E::Retry(s) => {
                    self.add(&[2])?;
                    self.blob(s.as_bytes())?;
                }
                E::Shader(n, s) => {
                    self.add(&[3])?;
                    self.blob(n.as_bytes())?;
                    self.blob(s.as_bytes())?;
                }
                E::Recovery => self.add(&[4])?,
                E::Surface(id, w, h) => {
                    self.add(&[5])?;
                    self.add(&id.raw().to_bits().to_le_bytes())?;
                    self.add(&w.to_le_bytes())?;
                    self.add(&h.to_le_bytes())?;
                }
                E::Prewarm(k) => {
                    self.add(&[6])?;
                    self.add(&k.to_le_bytes())?;
                }
                E::Pipeline(k) => {
                    self.add(&[7])?;
                    self.add(&k.to_le_bytes())?;
                }
                E::RuntimePipeline(k) => {
                    self.add(&[12])?;
                    self.add(&k.to_le_bytes())?;
                }
                E::ShaderCompiled(k) => {
                    self.add(&[13])?;
                    self.add(&k.to_le_bytes())?;
                }
                E::Requested(k) => {
                    self.add(&[11])?;
                    self.add(&k.to_le_bytes())?;
                }
                E::Pass(s) => {
                    self.add(&[8])?;
                    self.blob(s.as_bytes())?;
                }
                E::Quarantine(s) => {
                    self.add(&[9])?;
                    self.blob(s.as_bytes())?;
                }
                E::Outcome(o) => {
                    self.add(&[10, code(o.outcome)])?;
                    self.add(&o.surface.raw().to_bits().to_le_bytes())?;
                }
            }
        }
        Ok(())
    }
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], RenderError> {
        let (head, tail) = self.0.split_at_checked(n).ok_or_else(invalid)?;
        self.0 = tail;
        Ok(head)
    }
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], RenderError> {
        self.take(N)?.try_into().map_err(|_| invalid())
    }
    fn byte(&mut self) -> Result<u8, RenderError> {
        let [b] = self.bytes()?;
        Ok(b)
    }
    fn u64(&mut self) -> Result<u64, RenderError> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }
    fn u32(&mut self) -> Result<u32, RenderError> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }
    fn count(&mut self) -> Result<usize, RenderError> {
        let n = self.u32()? as usize;
        if n > MAX_RECORDS || n > self.0.len() {
            return Err(invalid());
        }
        Ok(n)
    }
    fn blob(&mut self) -> Result<&'a [u8], RenderError> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn string(&mut self) -> Result<String, RenderError> {
        Ok(std::str::from_utf8(self.blob()?)
            .map_err(|_| invalid())?
            .to_owned())
    }
    fn surface(&mut self) -> Result<SurfaceId, RenderError> {
        Ok(SurfaceId::from_raw(RawId::from_bits(self.u64()?)))
    }
    fn frame(&mut self, scales: bool) -> Result<RecordedFrame, RenderError> {
        let mut input = FrameInput::new(
            self.u64()?,
            f64::from_le_bytes(self.bytes()?),
            f32::from_le_bytes(self.bytes()?),
        );
        let flag = self.byte()?;
        let bits = self.u64()?;
        match flag {
            1 => input = input.with_decisions(bits),
            0 if bits == 0 => (),
            _ => return Err(invalid()),
        }
        input = input.with_ready_assets(self.u64()?);
        if scales {
            match self.byte()? {
                0 => (),
                steps => {
                    let scale = crate::ResolutionScale::from_steps(steps).ok_or_else(invalid)?;
                    input = input.with_resolution_scale(scale);
                }
            }
        }
        let asset_hash = self.u64()?;
        let capture_hash = self.u64()?;
        let result = outcome(self.byte()?)?;
        let mut events = Vec::new();
        for _ in 0..self.count()? {
            use ReplayEvent as E;
            let event = match self.byte()? {
                0 => E::Payload(self.blob()?.to_vec()),
                1 => E::Settings,
                2 => E::Retry(self.string()?),
                3 => E::Shader(self.string()?, self.string()?),
                4 => E::Recovery,
                5 => E::Surface(self.surface()?, self.u32()?, self.u32()?),
                6 => E::Prewarm(self.u32()?),
                7 => E::Pipeline(self.u32()?),
                8 => E::Pass(self.string()?),
                11 => E::Requested(self.u32()?),
                12 => E::RuntimePipeline(self.u32()?),
                13 => E::ShaderCompiled(self.u32()?),
                9 => E::Quarantine(self.string()?),
                10 => E::Outcome(SurfaceOutcome {
                    outcome: outcome(self.byte()?)?,
                    surface: self.surface()?,
                }),
                _ => return Err(invalid()),
            };
            events
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            events.push(event);
        }
        Ok(RecordedFrame {
            input,
            asset_hash,
            capture_hash,
            outcome: result,
            events,
        })
    }
}

impl FrameRecorder {
    /// Frames in submission order.
    #[must_use]
    pub fn frames(&self) -> &[RecordedFrame] {
        &self.frames
    }

    /// Distinct cold variants requested during this session, in registration order.
    /// Pass these to [`Renderer::prewarm`] on an equivalently initialized renderer.
    /// Startup variants are already compiled. Prewarming changes skip decisions,
    /// so use this list for a new run outside strict replay.
    #[must_use]
    pub fn prewarm_keys(&self) -> Vec<crate::PipelineKey> {
        let mut keys = std::collections::BTreeSet::new();
        for event in self.frames.iter().flat_map(|frame| &frame.events) {
            if let ReplayEvent::Requested(k) = event {
                keys.insert(*k);
            }
        }
        keys.into_iter()
            .map(|k| crate::PipelineKey(k as usize))
            .collect()
    }

    /// Leaves no room for another event.
    #[cfg(test)]
    pub(crate) const fn fill(&mut self) {
        self.event_count = MAX_RECORDS;
    }

    /// Adds the frame. After an error it has those from before, and takes no other.
    pub(crate) fn finish(
        &mut self,
        input: FrameInput,
        report: &FrameReport,
    ) -> Result<(), RenderError> {
        self.events
            .extend(report.surfaces.iter().copied().map(ReplayEvent::Outcome));
        self.events.extend(
            report
                .quarantined
                .iter()
                .map(|name| ReplayEvent::Quarantine((*name).to_owned())),
        );
        let f = RecordedFrame {
            input,
            events: std::mem::take(&mut self.events),
            asset_hash: report.asset_hash,
            capture_hash: report.capture_hash,
            outcome: report.outcome,
        };
        let mut writer = Writer(Vec::new());
        writer.frame(&f)?;
        let full = |limit, required: usize, available: usize| {
            RenderError::limit_exceeded(limit, required as u64, available as u64)
        };
        self.event_count = self.event_count.saturating_add(f.events.len());
        if self.event_count > MAX_RECORDS {
            return Err(full("recorded events", self.event_count, MAX_RECORDS));
        }
        self.bytes = self.bytes.saturating_add(writer.0.len());
        let bytes = self.bytes.saturating_add(12);
        if bytes > MAX_BYTES {
            return Err(full("recorded bytes", bytes, MAX_BYTES));
        }
        if self.frames.len() >= MAX_RECORDS {
            let frames = self.frames.len().saturating_add(1);
            return Err(full("recorded frames", frames, MAX_RECORDS));
        }
        self.frames
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        self.frames.push(f);
        Ok(())
    }

    /// Serializes complete frames.
    ///
    /// # Errors
    /// The bounded stream cannot grow.
    pub fn write(&self) -> Result<Vec<u8>, RenderError> {
        let mut w = Writer(Vec::new());
        w.add(MAGIC)?;
        w.length(self.frames.len())?;
        for f in &self.frames {
            w.frame(f)?;
        }
        Ok(w.0)
    }

    /// Reads an entire stream of version 1 or 2.
    ///
    /// # Errors
    /// Truncated, oversized, malformed or unsupported stream.
    pub fn read(bytes: &[u8]) -> Result<Self, RenderError> {
        let mut reader = Reader(bytes);
        if bytes.len() > MAX_BYTES {
            return Err(invalid());
        }
        let scales = match reader.take(8)? {
            magic if magic == MAGIC => true,
            magic if magic == OLD_MAGIC => false,
            _ => return Err(invalid()),
        };
        let mut frames = Vec::new();
        let mut events = 0usize;
        for _ in 0..reader.count()? {
            let frame = reader.frame(scales)?;
            events = events.saturating_add(frame.events.len());
            if events > MAX_RECORDS {
                return Err(invalid());
            }
            frames
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            frames.push(frame);
        }
        if !reader.0.is_empty() {
            return Err(invalid());
        }
        Ok(Self {
            frames,
            bytes: bytes.len().saturating_sub(12),
            event_count: events,
            events: Vec::new(),
        })
    }

    /// Copies a range of frame ordinals, preserving original frame numbers.
    ///
    /// # Errors
    /// The range is outside the recording.
    pub fn cut(&self, range: std::ops::Range<usize>) -> Result<Self, RenderError> {
        let frames = self.frames.get(range).ok_or_else(invalid)?.to_vec();
        let mut cut = Self {
            frames,
            ..Self::default()
        };
        cut.event_count = cut.frames.iter().map(|f| f.events.len()).sum();
        cut.bytes = cut.write()?.len().saturating_sub(12);
        Ok(cut)
    }

    /// Replays against an equivalently initialized renderer. Resolve application
    /// commands, settings, shader sources, prewarm, retries and recovery from
    /// the frame's events and asset hash. Surface sizes, skips and asynchronous
    /// completion boundaries are applied by the renderer. Run outside workers.
    ///
    /// # Errors
    /// Stops at the first resolver error, render error or divergence.
    pub fn replay(
        &self,
        renderer: &mut Renderer,
        pool: &ThreadPool,
        mut resolve: impl FnMut(&mut Renderer, &RecordedFrame) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        renderer.begin_anew();
        for frame in &self.frames {
            resolve(renderer, frame)?;
            renderer.replay_frame(pool, frame)?;
        }
        Ok(())
    }
}
