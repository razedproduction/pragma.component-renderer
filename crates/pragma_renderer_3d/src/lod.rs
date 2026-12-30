//! Levels of detail (DECISIONS.md #93 to #95): the rule that picks one, and the state of an object
//! in a view. `visibility.rs` asks for the objects that a view draws.

use pragma_renderer_core::{GpuMeshLod, MeshData, RenderError};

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
    /// The coarsest that can be drawn: one less while the last is a picture that is not there.
    drawable: u8,
    /// Whether the last is a picture at all.
    pictured: bool,
    /// Whether it wants it while it is not there.
    wanting: bool,
    /// The squares of the sizes below which they are drawn; 0 for those that it does not have. One
    /// more than there can be, which makes two whole vectors.
    below: [f32; MeshData::MAX_LODS],
}

/// The levels of all batches, by their index.
#[derive(Debug, Clone, Default)]
pub(crate) struct LodTable {
    batches: Vec<Levels>,
    buckets: u32,
    /// Changes when a batch can be drawn with other levels than before.
    revision: u64,
    /// Whether any batch wants a picture.
    wanting: bool,
}

/// The objects that are drawn at once, in the order of the buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bucket {
    pub index: u32,
    pub level: u8,
}

impl LodTable {
    /// Takes the levels of the batches' meshes, and below which size each is drawn as a picture. None of those is
    /// there before [`set_pictures`](Self::set_pictures).
    pub(crate) fn fill<'a>(
        &mut self,
        meshes: impl Iterator<Item = Option<(&'a [GpuMeshLod], Option<f32>)>>,
    ) {
        self.revision = self.revision.wrapping_add(1);
        self.wanting = false;
        self.batches.clear();
        let mut bucket = 0u32;
        for mesh in meshes {
            let mut levels = Levels {
                bucket,
                coarser: 0,
                drawable: 0,
                pictured: false,
                wanting: false,
                below: [0.0; MeshData::MAX_LODS],
            };
            let (lods, picture) = mesh.unwrap_or_default();
            let sizes = lods.iter().map(|lod| lod.below);
            for (below, size) in levels.below.iter_mut().zip(sizes.chain(picture)) {
                *below = size * size;
                levels.coarser = levels.coarser.saturating_add(1);
            }
            levels.drawable = levels.coarser;
            levels.pictured = picture.is_some();
            if levels.pictured {
                levels.drawable = levels.drawable.saturating_sub(1);
            }
            bucket = bucket.saturating_add(levels.buckets());
            self.batches.push(levels);
        }
        self.buckets = bucket;
    }

    /// Whether the pictures of a batch that has some for its last level are `there`, and otherwise `wanted`.
    pub(crate) fn set_pictures(&mut self, batch: u32, there: bool, wanted: bool) {
        let Some(levels) = self.batches.get_mut(batch as usize) else {
            return;
        };
        let drawable = levels.coarser.saturating_sub(u8::from(!there));
        let wanting = wanted && !there;
        if (levels.drawable, levels.wanting) != (drawable, wanting) {
            (levels.drawable, levels.wanting) = (drawable, wanting);
            self.revision = self.revision.wrapping_add(1);
            self.wanting = self.batches.iter().any(|levels| levels.wanting);
        }
    }

    pub(crate) const fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether [`wants`](Self::wants) is ever true.
    pub(crate) const fn wanting(&self) -> bool {
        self.wanting
    }

    /// Whether an object of this size would be drawn as a picture that is not there.
    pub(crate) fn wants(&self, batch: u32, size: f32, clock: &Clock) -> bool {
        clock.pictures
            && self.of(batch).is_some_and(|levels| {
                let level = clock.forced.unwrap_or_else(|| levels.at(size));
                levels.wanting && level >= levels.coarser
            })
    }

    /// Whether the level of a batch is drawn as a picture.
    pub(crate) fn is_picture(&self, batch: u32, level: u8) -> bool {
        self.of(batch)
            .is_some_and(|levels| levels.pictured && level == levels.coarser)
    }

    pub(crate) const fn buckets(&self) -> u32 {
        self.buckets
    }

    pub(crate) fn batches(&self) -> usize {
        self.batches.len()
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

    /// The coarsest level for a view that shows pictures or not.
    fn most(&self, clock: &Clock) -> u8 {
        if clock.pictures {
            self.drawable
        } else {
            // Without one the coarsest is a mesh.
            self.drawable
                .min(self.coarser.saturating_sub(u8::from(self.pictured)))
        }
    }

    /// The level that follows on `old`, `most` at the most.
    fn next(&self, size: f32, old: u8, most: u8) -> u8 {
        // Within the two an object stays what it was.
        let (finest, coarsest) = (self.at(size).min(most), self.at(size * SHRINK).min(most));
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
    /// Whether meshes may be drawn as pictures.
    pub pictures: bool,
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
        let most = levels.most(clock);
        if let Some(level) = clock.forced {
            self.level = level.min(most);
            self.from = self.level;
        } else if !seen || self.level.max(self.from) > most {
            // Also when the pictures that it was drawn with are gone.
            self.level = levels.at(size).min(most);
            self.from = self.level;
        } else {
            if self.ended(clock) {
                self.from = self.level;
            }
            // One fade after the other: a pixel has two levels at the most.
            if self.leaves().is_none() {
                self.level = levels.next(size, self.level, most);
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
