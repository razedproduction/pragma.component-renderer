//! Levels of detail (DECISIONS.md #93 to #95): the rule that picks one, and the state of an object
//! in a view. `visibility.rs` asks for the objects that a view draws.

use pragma_renderer_core::{GpuMesh, MeshData, RenderError};

/// A finer level comes back at this many times the size at which the coarser one began.
const RETURN: f32 = 1.25;
/// The same for the squares of sizes, the other way round.
const SHRINK: f32 = 1.0 / (RETURN * RETURN);
/// Ticks in a second: a fade is timed in whole ones, so that it does not depend on how long the
/// engine runs. They wrap after six days, and a fade is over in a minute at most.
const TICKS: f64 = 8192.0;
/// The steps of a fade, as many as the dither pattern has pixels; `faded_out` in `draw3d.slang`.
const STEPS: u32 = 64;
/// Where the words of a list hold what is not the slot and the row; `draw3d.slang`.
const SLOT_BITS: u32 = 25;
const ROW_BITS: u32 = 28;
/// An object may be drawn with one level or with two.
const LEVELS: u32 = MeshData::MAX_LODS as u32;

/// Levels of detail in every view: a global bias, a forced level for measurements, and the time of
/// the cross-fade. Set it with
/// [`Renderer::apply_settings`](pragma_renderer_core::Renderer::apply_settings). It concerns meshes
/// with [levels](pragma_renderer_core::MeshData::with_lods).
///
/// A view measures an object by the sphere around the box of its mesh: how many pixels that is
/// across where the object's centre is. It draws the coarsest level that is meant for this size. A
/// finer one comes back when the object is 1.25 times as large as the limit, so that nothing
/// flickers there. An object that comes into view, a view that comes back, and new settings begin
/// with the level for the size, without the past and without a fade.
///
/// ```
/// use pragma_renderer_3d::LodSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // Coarser levels at twice the size: for weak hardware.
/// settings.set(LodSettings { bias: 0.5, ..LodSettings::default() });
/// // The finest level always: what the levels save.
/// settings.set(LodSettings { forced: Some(0), ..LodSettings::default() });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LodSettings {
    /// Objects count as this many times as large as they are: less than 1 for coarser levels,
    /// more for finer ones. Finite and more than 0.
    pub bias: f32,
    /// Every object is drawn with this level, or with its coarsest if it has fewer; 0 is the
    /// finest, which switches levels off.
    pub forced: Option<u8>,
    /// How long, in seconds, an object is drawn with both levels when it changes from one to the
    /// other, each in its share of the pixels; 0 changes at once. At most 60. It is the time of
    /// [`FrameInput`](pragma_renderer_core::FrameInput) that counts: while that stands still, so
    /// does the fade.
    pub fade: f32,
}

impl Default for LodSettings {
    fn default() -> Self {
        Self {
            bias: 1.0,
            forced: None,
            fade: 0.25,
        }
    }
}

impl LodSettings {
    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let error = |what| Err(RenderError::invalid("lod settings", what));
        if !(self.bias.is_finite() && self.bias > 0.0) {
            return error("bias is not finite and more than 0");
        }
        if !(0.0..=60.0).contains(&self.fade) {
            return error("fade is not within 0 to 60 seconds");
        }
        Ok(())
    }

    /// The time of a fade in ticks.
    pub(crate) fn duration(&self) -> u32 {
        (f64::from(self.fade) * TICKS) as u32
    }
}

/// The time of a frame in ticks, which wraps.
pub(crate) fn ticks(time: f64) -> u32 {
    let wrap = f64::from(u32::MAX) + 1.0;
    (time * TICKS).rem_euclid(wrap) as u32
}

/// The levels of a batch's mesh.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Levels {
    /// The first of its buckets: with levels, one for each that is drawn alone, then one for each
    /// that is in a fade.
    bucket: u32,
    /// How many levels it has after the finest.
    coarser: u8,
    /// The squares of the sizes below which they are drawn; 0 for those that it does not have. One
    /// more than there can be, which makes two whole vectors.
    below: [f32; MeshData::MAX_LODS],
}

/// The levels of all batches, by their index.
#[derive(Debug, Clone, Default)]
pub(crate) struct LodTable {
    batches: Vec<Levels>,
    buckets: u32,
}

/// The objects that are drawn at once, in the order of the buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bucket {
    pub index: u32,
    pub level: u8,
}

impl LodTable {
    /// Takes the meshes of the batches.
    pub(crate) fn fill<'a>(&mut self, meshes: impl Iterator<Item = Option<&'a GpuMesh>>) {
        self.batches.clear();
        let mut bucket = 0u32;
        for mesh in meshes {
            let mut levels = Levels {
                bucket,
                coarser: 0,
                below: [0.0; MeshData::MAX_LODS],
            };
            let lods = mesh.map(GpuMesh::lods).unwrap_or_default();
            for (below, lod) in levels.below.iter_mut().zip(lods) {
                *below = lod.below * lod.below;
                levels.coarser = levels.coarser.saturating_add(1);
            }
            bucket = bucket.saturating_add(levels.buckets());
            self.batches.push(levels);
        }
        self.buckets = bucket;
    }

    pub(crate) const fn buckets(&self) -> u32 {
        self.buckets
    }

    fn of(&self, batch: u32) -> Option<&Levels> {
        self.batches.get(batch as usize)
    }

    /// The bucket of a batch's objects without levels, or with their finest one.
    pub(crate) fn bucket(&self, batch: u32) -> u32 {
        self.of(batch).map_or(u32::MAX, |levels| levels.bucket)
    }

    /// The buckets of a batch, those of the levels alone or those in a fade.
    pub(crate) fn of_batch(
        &self,
        batch: u32,
        fading: bool,
    ) -> impl Iterator<Item = Bucket> + use<> {
        let (first, count) = self.of(batch).map_or((0, 0), |levels| {
            let count = levels.count();
            match (fading, levels.coarser) {
                (false, _) => (levels.bucket, count),
                (true, 0) => (0, 0),
                (true, _) => (levels.bucket.saturating_add(count), count),
            }
        });
        (0..LEVELS.min(count)).map(move |level| Bucket {
            index: first.saturating_add(level),
            level: level as u8, // Less than 8.
        })
    }
}

impl Levels {
    const fn count(&self) -> u32 {
        (self.coarser as u32).saturating_add(1)
    }

    const fn buckets(&self) -> u32 {
        if self.coarser == 0 {
            1
        } else {
            self.count().saturating_mul(2)
        }
    }

    /// The level for an object whose size has the square `size`; the finest for a NaN.
    fn at(&self, size: f32) -> u8 {
        let mut level = 0u32;
        for below in &self.below {
            level = level.wrapping_add(u32::from(size < *below));
        }
        level as u8 // At most 7.
    }

    /// The level that follows on `old`.
    fn next(&self, size: f32, old: u8) -> u8 {
        // Within the two an object stays what it was.
        let (finest, coarsest) = (self.at(size), self.at(size * SHRINK));
        old.clamp(finest, coarsest.max(finest))
    }
}

/// With which level an object was drawn last in a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Look {
    /// The last pass over the view that drew it.
    pass: u32,
    /// In ticks, when it began to change from `from` to `level`.
    start: u32,
    level: u8,
    /// The same as `level` unless it fades.
    from: u8,
}

/// What a pass over the objects of a view goes by.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    /// In ticks.
    pub now: u32,
    pub duration: u32,
    pub forced: Option<u8>,
    /// Counts the passes; what was drawn in the one before has a past.
    pub pass: u32,
}

impl Clock {
    fn elapsed(&self, look: &Look) -> u32 {
        self.now.wrapping_sub(look.start)
    }
}

impl Look {
    pub(crate) const fn level(&self) -> u8 {
        self.level
    }

    /// The level that it leaves, while it does.
    pub(crate) fn leaves(&self) -> Option<u8> {
        (self.from != self.level).then_some(self.from)
    }

    /// Finds the level for an object with the square of its size. Returns whether it is drawn in
    /// another way than before, the step of a fade aside.
    pub(crate) fn choose(
        &mut self,
        table: &LodTable,
        batch: u32,
        size: f32,
        clock: &Clock,
    ) -> bool {
        let Some(levels) = table.of(batch) else {
            return false;
        };
        let old = *self;
        let seen = std::mem::replace(&mut self.pass, clock.pass) == clock.pass.wrapping_sub(1);
        if let Some(level) = clock.forced {
            self.level = level.min(levels.coarser);
            self.from = self.level;
        } else if !seen {
            self.level = levels.at(size);
            self.from = self.level;
        } else {
            if self.ended(clock) {
                self.from = self.level;
            }
            // One fade after the other: a pixel has two levels at the most.
            if self.leaves().is_none() {
                self.level = levels.next(size, self.level);
                self.start = clock.now;
                if clock.duration == 0 {
                    self.from = self.level;
                }
            }
        }
        (old.level, old.from) != (self.level, self.from)
    }

    /// Whether its fade is over.
    pub(crate) fn ended(&self, clock: &Clock) -> bool {
        self.leaves().is_some() && clock.elapsed(self) >= clock.duration
    }

    /// Where it is in the list, and where its other level is while it fades.
    pub(crate) fn buckets(&self, table: &LodTable, batch: u32) -> (u32, Option<u32>) {
        let first = table.bucket(batch);
        let alone = |level: u8| first.saturating_add(level.into());
        match self.leaves() {
            None => (alone(self.level), None),
            Some(from) => {
                let count = table.of(batch).map_or(0, Levels::count);
                let fading = |level| alone(level).saturating_add(count);
                (fading(self.level), Some(fading(from)))
            }
        }
    }

    /// The words of a list with this look in their free bits, for the level itself.
    pub(crate) fn words(&self, slot: u32, row: u32, clock: &Clock) -> [u32; 2] {
        let step = self.leaves().map_or(0, |_| self.step(clock));
        [slot | step << SLOT_BITS, row | detail(self.level)]
    }

    /// And for the level that it leaves.
    pub(crate) fn old_words(&self, slot: u32, row: u32, clock: &Clock) -> [u32; 2] {
        let step = self.step(clock).saturating_add(STEPS);
        [slot | step << SLOT_BITS, row | detail(self.from)]
    }

    /// How many of the pixels have the new level: never none and never all.
    fn step(&self, clock: &Clock) -> u32 {
        let share = u64::from(clock.elapsed(self)).saturating_mul(STEPS.into());
        let step = share.checked_div(clock.duration.into()).unwrap_or(0);
        u32::try_from(step).unwrap_or(STEPS).clamp(1, STEPS - 1)
    }
}

const fn detail(level: u8) -> u32 {
    (level as u32 | LEVELS) << ROW_BITS
}

/// The slot in the first word of a list.
pub(crate) const fn slot_of(word: u32) -> u32 {
    word & ((1 << SLOT_BITS) - 1)
}

/// Whether the first word of a list is for a level that the object leaves.
pub(crate) const fn is_old(word: u32) -> bool {
    word >> SLOT_BITS >= STEPS
}
