//! The resolution of the scene of a view (DECISIONS.md #32, #131, #132).

use std::time::Duration;

/// How many pixels the 3D scene of a view has. What it shows is brought to the view's size before lines,
/// outlines, the output pass, 2D and the UI, which always have all pixels (DECISIONS.md #131).
///
/// As a value of [`RenderSettings`](crate::RenderSettings) it is what views of the 3D scene have that
/// do not say anything else.
///
/// ```
/// use pragma_renderer_core::{RenderResolution, RenderSettings};
///
/// let mut settings = RenderSettings::default();
/// // As little as half the width and height when the GPU is late.
/// settings.set(RenderResolution::Dynamic { least: 0.5, most: 1.0 });
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub enum RenderResolution {
    /// All pixels of the view, and no pass more.
    #[default]
    Native,
    /// A part of the view's width and height, 0.5 to 1.
    Scale(f32),
    /// A size in pixels, at most that of the view.
    Fixed(u32, u32),
    /// What [`FrameInput::with_resolution_scale`](crate::FrameInput::with_resolution_scale) says, within
    /// these limits, 0.5 to 1. The memory is that of `most`; a new scale costs nothing.
    Dynamic {
        /// The least part of the view's width and height.
        least: f32,
        /// The most, and what a frame without a scale has.
        most: f32,
    },
}

/// The least scale: an upscaler has nothing to work with below.
const LEAST: f32 = 0.5;

impl RenderResolution {
    /// Checks the numbers. Values that are out of range count as the nearest that is in it.
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`](crate::RenderError::Invalid) with the limit that is broken.
    pub fn validate(&self) -> Result<(), crate::RenderError> {
        let fits = |scale: f32| (LEAST..=1.0).contains(&scale);
        let reason = match *self {
            Self::Scale(scale) if !fits(scale) => "a scale is not in 0.5 to 1",
            Self::Fixed(width, height) if width == 0 || height == 0 => "a size is 0",
            Self::Dynamic { least, most } if !fits(least) || !fits(most) || least > most => {
                "the limits are not in 0.5 to 1, or the least is over the most"
            }
            _ => return Ok(()),
        };
        Err(crate::RenderError::invalid("render resolution", reason))
    }

    /// The nearest one that is [valid](Self::validate).
    ///
    /// ```
    /// use pragma_renderer_core::RenderResolution;
    ///
    /// assert_eq!(RenderResolution::Scale(0.3).within_limits(), RenderResolution::Scale(0.5));
    /// assert_eq!(RenderResolution::Scale(0.7).within_limits(), RenderResolution::Scale(0.7));
    /// ```
    #[must_use]
    pub fn within_limits(self) -> Self {
        // A NaN is not less than anything.
        let near = |scale: f32| if scale > LEAST { scale.min(1.0) } else { LEAST };
        match self {
            Self::Scale(scale) => Self::Scale(near(scale)),
            Self::Fixed(width, height) => Self::Fixed(width.max(1), height.max(1)),
            Self::Dynamic { least, most } => {
                let most = near(most);
                Self::Dynamic {
                    least: near(least).min(most),
                    most,
                }
            }
            Self::Native => self,
        }
    }

    /// The size of the targets, and the size that the frame uses.
    pub(crate) fn sizes(
        self,
        (width, height): (u32, u32),
        scale: Option<f32>,
    ) -> ((u32, u32), (u32, u32)) {
        let part = |scale: f32| {
            let of = |size: u32| {
                let part = pragma_math::scalar::round(size as f32 * scale) as u32;
                part.min(size).max(size.min(1))
            };
            (of(width), of(height))
        };
        // A NaN is the whole.
        let fit = |scale: f32| {
            if scale >= LEAST {
                scale.min(1.0)
            } else if scale < LEAST {
                LEAST
            } else {
                1.0
            }
        };
        match self {
            Self::Native => ((width, height), (width, height)),
            Self::Scale(scale) => (part(fit(scale)), part(fit(scale))),
            Self::Fixed(w, h) => {
                let size = (
                    w.min(width).max(width.min(1)),
                    h.min(height).max(height.min(1)),
                );
                (size, size)
            }
            Self::Dynamic { least, most } => {
                let most = fit(most);
                let now = scale.map_or(most, |scale| scale.max(fit(least)).min(most));
                (part(most), part(now))
            }
        }
    }
}

/// The scale of a frame for [`RenderResolution::Dynamic`], in steps of 1/32 from 0.5 to 1.
///
/// ```
/// use pragma_renderer_core::ResolutionScale;
///
/// assert_eq!(ResolutionScale::nearest(0.76).get(), 0.75);
/// assert_eq!(ResolutionScale::nearest(0.1).get(), 0.5);
/// assert_eq!(ResolutionScale::FULL.get(), 1.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResolutionScale(u8);

impl ResolutionScale {
    /// The full size.
    pub const FULL: Self = Self(Self::STEPS);
    /// Half the width and height.
    pub const HALF: Self = Self(Self::STEPS / 2);
    const STEPS: u8 = 32;

    /// The step that is nearest to `scale`; the full size for what is no number.
    #[must_use]
    pub fn nearest(scale: f32) -> Self {
        if scale.is_nan() {
            return Self::FULL;
        }
        let steps = pragma_math::scalar::round(scale.clamp(LEAST, 1.0) * f32::from(Self::STEPS));
        Self(steps as u8)
    }

    /// The scale.
    #[must_use]
    pub fn get(self) -> f32 {
        f32::from(self.0) / f32::from(Self::STEPS)
    }

    /// In 32nds, for a stream.
    #[must_use]
    pub const fn steps(self) -> u8 {
        self.0
    }

    /// From [`steps`](Self::steps); `None` outside of 16 to 32.
    #[must_use]
    pub const fn from_steps(steps: u8) -> Option<Self> {
        if steps >= Self::HALF.0 && steps <= Self::FULL.0 {
            Some(Self(steps))
        } else {
            None
        }
    }

    const fn lower(self, steps: u8, least: Self) -> Self {
        let steps = self.0.saturating_sub(steps);
        Self(if steps > least.0 { steps } else { least.0 })
    }
}

/// What [`DynamicResolution`] aims at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicResolutionSettings {
    /// The time from one present to the next that frames should have: that of the display, or of a
    /// limit of the game. A 60th of a second by default.
    pub target: Duration,
    /// How much longer a frame may take before it counts as late, as a part of `target`: 0.1 by default.
    pub tolerance: f32,
    /// The least scale; no more than `most`, which holds if they are the wrong way round.
    pub least: ResolutionScale,
    /// The most.
    pub most: ResolutionScale,
}

impl Default for DynamicResolutionSettings {
    fn default() -> Self {
        Self {
            target: Duration::from_nanos(16_666_667),
            tolerance: 0.1,
            least: ResolutionScale::HALF,
            most: ResolutionScale::FULL,
        }
    }
}

/// Finds the resolution at which the GPU keeps up (DECISIONS.md #132): a controller that the application
/// owns and feeds, so that what it decides is an input of a frame and a replay is the same.
///
/// It lowers the scale when frames are late though the CPU had time left. It raises it by one step after
/// a second without a late frame; when that makes frames late, it goes back and waits twice as long
/// before it tries again.
///
/// Bringing the scene to full size has a fixed price. In a scene that is cheap at full size it is more than
/// fewer pixels save: on a GTX 650 a room of 1.55 ms took 1.85 ms at half the width and height. The scale helps where
/// the scene is what takes long.
///
/// ```
/// use pragma_renderer_core::{DynamicResolution, FrameInput, ResolutionScale};
/// use std::time::Duration;
///
/// let mut resolution = DynamicResolution::default();
/// // Every frame: how long `render()` worked, and the time since the present before.
/// for _ in 0..8 {
///     resolution.update(Duration::from_millis(3), Duration::from_millis(33));
/// }
/// assert!(resolution.scale() < ResolutionScale::FULL);
/// let input = FrameInput::fixed(8, 1.0 / 60.0).with_resolution_scale(resolution.scale());
/// # let _ = input;
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct DynamicResolution {
    settings: DynamicResolutionSettings,
    scale: ResolutionScale,
    /// The last frames, a bit for each that was late because of the GPU.
    late: u8,
    /// The longest of them, as a part of the target.
    worst: f32,
    /// Seconds without a late frame.
    calm: f32,
    /// How many are needed before the next try.
    wait: f32,
    /// Frames until a change shows: they are on their way with the scale of before.
    settling: u8,
    /// Seconds since the scale was raised, while that may still turn out to be too much.
    tried: Option<f32>,
}

/// Of the last 8 frames, how many have to be late.
const LATE: u32 = 3;
/// Frames that are on their way.
const SETTLE: u8 = 3;
/// Seconds before a try, at first and at most.
const FIRST_WAIT: f32 = 1.0;
const LONGEST_WAIT: f32 = 32.0;
/// How long a raised scale is on trial.
const TRIAL: f32 = 1.0;
/// Longer intervals, in seconds, are pauses and no work of the GPU.
const PAUSE: f32 = 0.25;

impl Default for DynamicResolution {
    fn default() -> Self {
        Self::new(DynamicResolutionSettings::default())
    }
}

impl DynamicResolution {
    /// A controller that starts at the most.
    #[must_use]
    pub const fn new(settings: DynamicResolutionSettings) -> Self {
        Self {
            settings,
            scale: settings.most,
            late: 0,
            worst: 0.0,
            calm: 0.0,
            wait: FIRST_WAIT,
            settling: 0,
            tried: None,
        }
    }

    /// The scale for the next frame.
    #[must_use]
    pub const fn scale(&self) -> ResolutionScale {
        self.scale
    }

    /// Takes in a frame: how long the CPU worked on it, the wait for the display not counted, and the
    /// time between its present and that of the frame before. Returns the scale for the next one.
    pub fn update(&mut self, cpu: Duration, interval: Duration) -> ResolutionScale {
        let target = self.settings.target.as_secs_f32();
        let (cpu, interval) = (cpu.as_secs_f32(), interval.as_secs_f32());
        let load = interval / target;
        // Nothing to aim at, or a pause.
        if !(load > 0.0 && load.is_finite() && interval <= PAUSE) {
            return self.scale;
        }
        if self.settling > 0 {
            self.settling = self.settling.saturating_sub(1);
            return self.scale;
        }
        let limit = 1.0 + self.settings.tolerance.max(0.0);
        // The CPU is not the reason if it was done within the target.
        let late = load > limit && cpu < target;
        self.late = self.late << 1 | u8::from(late);
        if late {
            self.calm = 0.0;
            self.worst = self.worst.max(load);
        } else {
            self.calm += interval;
        }
        if let Some(tried) = &mut self.tried {
            *tried += interval;
        }
        if self.late.count_ones() >= LATE {
            // The time goes with the number of pixels, the square of the scale. With vertical sync it
            // comes in whole intervals and says too much: two steps at most.
            let steps = if self.tried.take().is_some() {
                // Back to where it was: farther down, the way up again would look like success.
                self.wait = (self.wait * 2.0).min(LONGEST_WAIT);
                1
            } else if self.worst > limit * 1.25 {
                2
            } else {
                1
            };
            let least = self.settings.least.0.min(self.settings.most.0);
            self.change(self.scale.lower(steps, ResolutionScale(least)));
        } else if self.tried.is_some_and(|tried| tried >= TRIAL) {
            // It holds.
            self.tried = None;
            self.wait = FIRST_WAIT;
        } else if self.calm >= self.wait && self.scale < self.settings.most {
            self.tried = Some(0.0);
            self.change(ResolutionScale(self.scale.0.saturating_add(1)));
        }
        self.scale
    }

    fn change(&mut self, scale: ResolutionScale) {
        self.scale = scale;
        self.late = 0;
        self.worst = 0.0;
        self.calm = 0.0;
        self.settling = SETTLE;
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn sizes_stay_in_their_limits() {
        let view = (1920, 1081);
        let of = |resolution: RenderResolution, scale| resolution.sizes(view, scale);
        assert_eq!(of(RenderResolution::Native, Some(0.5)), (view, view));
        let half = ((960, 541), (960, 541));
        for least in [0.5, 0.1, -1.0] {
            assert_eq!(of(RenderResolution::Scale(least), None), half);
        }
        for whole in [1.0, 7.0, f32::NAN, f32::INFINITY] {
            assert_eq!(of(RenderResolution::Scale(whole), None), (view, view));
        }
        let fixed = |w, h| of(RenderResolution::Fixed(w, h), None).0;
        assert_eq!(fixed(1280, 720), (1280, 720));
        assert_eq!(fixed(0, 9000), (1, 1081));
        let dynamic = RenderResolution::Dynamic {
            least: 0.625,
            most: 0.75,
        };
        let most = (1440, 811);
        assert_eq!(of(dynamic, None), (most, most));
        assert_eq!(of(dynamic, Some(1.0)), (most, most));
        assert_eq!(of(dynamic, Some(0.5)), (most, (1200, 676)));
        // The smallest view, and none.
        for size in [(1, 1), (0, 5)] {
            let (targets, used) = RenderResolution::Scale(0.5).sizes(size, None);
            assert_eq!(targets, used);
            assert_eq!((targets.0 == 0, targets.1 == 0), (size.0 == 0, size.1 == 0));
        }
    }

    #[test]
    fn a_wrong_resolution_is_refused() {
        use RenderResolution as R;
        for good in [
            R::Native,
            R::Scale(0.5),
            R::Fixed(1, 1),
            R::Dynamic {
                least: 0.5,
                most: 0.5,
            },
        ] {
            assert_eq!(good.validate(), Ok(()));
        }
        for bad in [
            R::Scale(0.4),
            R::Scale(f32::NAN),
            R::Fixed(0, 1),
            R::Dynamic {
                least: 0.9,
                most: 0.8,
            },
            R::Dynamic {
                least: 0.5,
                most: 1.1,
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    /// A GPU that needs `full` milliseconds at the full size, behind a display of 60 Hz.
    fn play(resolution: &mut DynamicResolution, full: f32, cpu: f32, frames: u32) -> Vec<f32> {
        let mut late = 0;
        let mut scales = Vec::new();
        for _ in 0..frames {
            let scale = resolution.scale().get();
            let work = (full * scale * scale).max(cpu);
            let intervals = (work / 16.7).ceil().max(1.0);
            late += u32::from(intervals > 1.0);
            let ms = |ms: f32| Duration::from_secs_f32(ms / 1000.0);
            resolution.update(ms(cpu), ms(intervals * 16.7));
            scales.push(scale);
        }
        scales.push(late as f32);
        scales
    }

    #[test]
    fn it_finds_the_scale_that_the_gpu_can_do() {
        let mut resolution = DynamicResolution::default();
        // 0.8 is the most that fits: 16.7 / 26.
        let mut run = play(&mut resolution, 26.0, 4.0, 60 * 120);
        let late = run.pop().unwrap();
        let tail = &run[600..];
        assert!(tail.iter().all(|scale| (0.7..=0.85).contains(scale)));
        // The tries get rare: a try costs a few late frames, and there are few of them in two minutes.
        assert!(late < 100.0, "{late} late frames");
        let end = &run[run.len() - 1800..];
        let changes = end.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert!(changes <= 6, "{changes} changes in the last 30 seconds");
        // The load goes away: back to the full size.
        play(&mut resolution, 8.0, 4.0, 60 * 60);
        assert_eq!(resolution.scale(), ResolutionScale::FULL);
    }

    #[test]
    fn a_slow_cpu_and_pauses_change_nothing() {
        let mut resolution = DynamicResolution::default();
        play(&mut resolution, 5.0, 25.0, 600);
        assert_eq!(resolution.scale(), ResolutionScale::FULL);
        for _ in 0..100 {
            resolution.update(Duration::from_millis(2), Duration::from_millis(500));
            resolution.update(Duration::from_millis(2), Duration::ZERO);
        }
        assert_eq!(resolution.scale(), ResolutionScale::FULL);
        // One long frame in eight is a hitch.
        for frame in 0..800 {
            let interval = if frame % 8 == 0 { 33 } else { 16 };
            resolution.update(Duration::from_millis(2), Duration::from_millis(interval));
        }
        assert_eq!(resolution.scale(), ResolutionScale::FULL);
    }

    #[test]
    fn it_stays_in_its_limits() {
        let settings = DynamicResolutionSettings {
            least: ResolutionScale::nearest(0.75),
            most: ResolutionScale::nearest(0.875),
            ..DynamicResolutionSettings::default()
        };
        let mut resolution = DynamicResolution::new(settings);
        assert_eq!(resolution.scale().get(), 0.875);
        play(&mut resolution, 100.0, 1.0, 600);
        assert_eq!(resolution.scale().get(), 0.75);
        play(&mut resolution, 1.0, 1.0, 6000);
        assert_eq!(resolution.scale().get(), 0.875);
    }

    #[test]
    fn steps_are_exact() {
        for steps in 0..=255 {
            let scale = ResolutionScale::from_steps(steps);
            assert_eq!(scale.is_some(), (16..=32).contains(&steps));
            if let Some(scale) = scale {
                assert_eq!(ResolutionScale::nearest(scale.get()), scale);
                assert_eq!(scale.steps(), steps);
            }
        }
        assert_eq!(ResolutionScale::nearest(f32::NAN), ResolutionScale::FULL);
    }

    /// Limits the wrong way round: the most holds, and late frames never raise the scale.
    #[test]
    fn a_least_over_the_most_does_not_raise_the_scale() {
        let half = ResolutionScale::HALF;
        let mut resolution = DynamicResolution::new(DynamicResolutionSettings {
            least: ResolutionScale::FULL,
            most: half,
            ..DynamicResolutionSettings::default()
        });
        for _ in 0..200 {
            let scale = resolution.update(Duration::from_millis(3), Duration::from_millis(40));
            assert_eq!(scale, half);
        }
    }
}
