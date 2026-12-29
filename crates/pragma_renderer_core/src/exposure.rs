//! Automatic exposure as a view asks for it (DECISIONS.md #22, #180). What measures the light and sets the
//! exposure is a feature: `Develop` of `pragma_renderer_post`.

use pragma_math::scalar;

use crate::RenderError;

/// How bright a picture is by how much light there is, for [`AutoExposure::curve`]: straight lines between four
/// points, and level beyond them. An exposure that makes up for all of the light shows midnight as noon.
///
/// ```
/// use pragma_renderer_core::ExposureCurve;
///
/// let curve = ExposureCurve {
///     ev: [-8.0, 0.0, 8.0, 14.0],
///     stops: [-4.0, -2.0, 0.0, 0.0],
/// };
/// assert_eq!(curve.at(-4.0), -3.0);
/// assert_eq!(curve.at(20.0), 0.0);
/// assert_eq!(ExposureCurve::FULL.at(-4.0), 0.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExposureCurve {
    /// Four exposure values as a meter shows them, each more than the one before.
    pub ev: [f32; 4],
    /// How many stops brighter the picture is at each of them than the meter says; darker below 0. Between two
    /// points it changes by at most one stop for each exposure value.
    pub stops: [f32; 4],
}

impl ExposureCurve {
    /// Makes up for all of the light: every scene is as bright as every other.
    pub const FULL: Self = Self {
        ev: [0.0, 1.0, 2.0, 3.0],
        stops: [0.0; 4],
    };

    /// The stops at an exposure value.
    #[must_use]
    pub fn at(&self, ev: f32) -> f32 {
        let [mut stops, ..] = self.stops;
        let points = || self.ev.into_iter().zip(self.stops);
        for ((from, low), (to, high)) in points().zip(points().skip(1)) {
            stops += (high - low) * ((ev - from) / (to - from)).clamp(0.0, 1.0);
        }
        stops
    }

    fn is_valid(&self) -> bool {
        let points = || self.ev.into_iter().zip(self.stops);
        points().all(|(ev, stops)| (-20.0..=30.0).contains(&ev) && (-16.0..=16.0).contains(&stops))
            && points()
                .zip(points().skip(1))
                .all(|((from, low), (to, high))| to > from && (high - low).abs() <= to - from)
    }
}

impl Default for ExposureCurve {
    /// A noon in the sun as bright as a photographer makes it, a sunset a little less than a stop darker, dusk
    /// and a street with lamps up to two, and a night without a moon three and a half. A room by day stays
    /// between sunset and dusk.
    fn default() -> Self {
        Self {
            ev: [-8.0, 5.0, 10.0, 15.0],
            stops: [-2.75, -0.5, -0.25, 0.75],
        }
    }
}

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
    /// How much brighter or darker than a meter says the picture is, by the light that was measured: an
    /// evening is to look darker than a noon.
    pub curve: ExposureCurve,
}

impl Default for AutoExposure {
    fn default() -> Self {
        Self {
            min_ev: -6.0,
            max_ev: 16.0,
            low: 0.3,
            high: 0.9,
            center: 0.5,
            to_light: 0.8,
            to_dark: 2.5,
            quick: 0.15,
            quick_range: 1.5,
            protect_highlights: 1.0,
            curve: ExposureCurve::default(),
        }
    }
}

/// Where shaders of a view have the [`ViewExposure`](crate::ViewExposure) of the frame before, in the
/// [`FrameTable`](crate::FrameTable) (DECISIONS.md #234). The feature that draws the scene says it in `prepare`; the
/// one that sets the exposure, after it, has its first texel copied there on the GPU before the scene is drawn.
/// So no frame waits for a number to come back.
///
/// ```
/// use pragma_renderer_core::{ExposurePlaces, ViewIndex};
///
/// let places = ExposurePlaces::default();
/// assert_eq!(places.of(ViewIndex(0)), None);
/// ```
#[derive(Debug, Default)]
pub struct ExposurePlaces(Vec<(crate::ViewIndex, pragma_rhi::Buffer, u64)>);

impl ExposurePlaces {
    /// Forgets those of the frame before.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// 16 bytes at `offset`, a multiple of 16, in a buffer that can be copied to.
    pub fn add(&mut self, view: crate::ViewIndex, buffer: pragma_rhi::Buffer, offset: u64) {
        self.0.push((view, buffer, offset));
    }

    /// The place for a view.
    #[must_use]
    pub fn of(&self, view: crate::ViewIndex) -> Option<(pragma_rhi::Buffer, u64)> {
        let place = self.0.iter().find(|place| place.0 == view);
        place.map(|&(_, buffer, offset)| (buffer, offset))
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
    /// [`RenderError::Invalid`] for the first one that is not.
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
        } else if ![self.quick_range, self.protect_highlights]
            .into_iter()
            .all(stops)
        {
            "a number of stops is not in 0..=16"
        } else if !self.curve.is_valid() {
            "the curve is not in order, out of its ranges or too steep"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("automatic exposure", reason))
    }
}
