//! Automatic exposure as a view asks for it (DECISIONS.md #22, #180). What measures the light and sets the
//! exposure is a feature: `Develop` of `pragma_renderer_post`.

use pragma_math::scalar;

use crate::RenderError;

/// How the exposure of a view follows its light, for [`ViewDesc::with_auto_exposure`]. Exposure values are those
/// at ISO 100: about 15 for daylight, 7 indoors, 0 by a full moon and street lights.
///
/// Two layers: a slow one goes to the light of the scene as an eye does, and a quick one answers changes within
/// [`quick_range`](Self::quick_range) of it, so that a look at a window and back does not leave the picture dark.
/// All of it depends on nothing but the pictures and the time between the frames, so that a replay shows the
/// same.
///
/// ```
/// use pragma_renderer_core::AutoExposure;
///
/// let indoors = AutoExposure { min_ev: 3.0, max_ev: 12.0, ..AutoExposure::default() };
/// assert_eq!(indoors.middle(), 7.5);
/// ```
///
/// [`ViewDesc::with_auto_exposure`]: crate::ViewDesc::with_auto_exposure
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoExposure {
    /// The least and the most that it goes to.
    pub min_ev: f32,
    /// See [`min_ev`](Self::min_ev).
    pub max_ev: f32,
    /// The mean is taken of what is between these two parts of the picture, sorted by its light, from 0 to 1:
    /// neither a dark corner nor a lamp counts.
    pub low: f32,
    /// See [`low`](Self::low).
    pub high: f32,
    /// How much more the middle of the picture counts than its corners, from 0 to 1.
    pub center: f32,
    /// Seconds in which about two thirds of a change to more light are done, and of one to less.
    pub to_light: f32,
    /// See [`to_light`](Self::to_light).
    pub to_dark: f32,
    /// The same for the quick layer, in both directions.
    pub quick: f32,
    /// How many stops the quick layer goes away from the slow one. 0 for one layer.
    pub quick_range: f32,
    /// Where the brightest parts of the picture would be lost, it is shown darker by up to this many stops.
    pub protect_highlights: f32,
    /// How many stops darker than the measured light says a night is shown, by degrees from an exposure value of
    /// 2 down to -8. Without it a night looks like a dull day.
    pub night: f32,
}

impl Default for AutoExposure {
    fn default() -> Self {
        Self {
            min_ev: -2.0,
            max_ev: 16.0,
            low: 0.3,
            high: 0.9,
            center: 0.5,
            to_light: 0.8,
            to_dark: 2.5,
            quick: 0.15,
            quick_range: 1.5,
            protect_highlights: 1.0,
            night: 2.0,
        }
    }
}

impl AutoExposure {
    /// The exposure value in the middle between the two ends. What a view gives its light in is found from it
    /// ([`ViewDesc::pre_exposure`](crate::ViewDesc::pre_exposure)), and it is what is shown where nothing measures.
    #[must_use]
    pub fn middle(&self) -> f32 {
        (self.min_ev + self.max_ev) * 0.5
    }

    /// The factor from nits to display values at an exposure value: `1 / (1.2 · 2^EV100)`.
    #[must_use]
    pub fn factor(ev: f32) -> f32 {
        1.0 / (1.2 * scalar::exp2(ev))
    }

    /// Whether all numbers are in their ranges.
    ///
    /// # Errors
    /// [`RenderError::InvalidDescriptor`] for the first one that is not.
    pub fn validate(&self) -> Result<(), RenderError> {
        let part = |n: f32| (0.0..=1.0).contains(&n);
        let stops = |n: f32| (0.0..=16.0).contains(&n);
        let seconds = |n: f32| (0.0..=3600.0).contains(&n);
        let reason = if !((-20.0..=30.0).contains(&self.min_ev)
            && (self.min_ev..=30.0).contains(&self.max_ev))
        {
            "min_ev and max_ev are not in -20..=30 in this order"
        } else if !(part(self.low) && part(self.high) && self.low < self.high && part(self.center))
        {
            "low, high or center is not in 0..=1, or low is not less than high"
        } else if ![self.to_light, self.to_dark, self.quick]
            .into_iter()
            .all(seconds)
        {
            "a time is not in 0..=3600 seconds"
        } else if ![self.quick_range, self.protect_highlights, self.night]
            .into_iter()
            .all(stops)
        {
            "a number of stops is not in 0..=16"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("automatic exposure", reason))
    }
}
