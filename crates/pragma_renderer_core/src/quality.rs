//! The four levels of quality (DECISIONS.md #34, #207). What each one means for a feature is said by that
//! feature, in [`RenderFeature::quality`](crate::RenderFeature::quality).

/// How much a picture may cost. [`Renderer::quality_settings`](crate::Renderer::quality_settings) makes settings
/// of it: a start, of which a program changes what it likes.
///
/// ```
/// use pragma_renderer_core::QualityLevel;
///
/// assert_eq!(QualityLevel::named("high"), Some(QualityLevel::High));
/// assert_eq!(QualityLevel::High.lower(), Some(QualityLevel::Medium));
/// assert!(QualityLevel::Low < QualityLevel::Ultra);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum QualityLevel {
    /// For a weak GPU.
    Low,
    /// The usual one.
    #[default]
    Medium,
    /// For a GPU with something to spare.
    High,
    /// As good as it gets.
    Ultra,
}

impl QualityLevel {
    /// From the cheapest on.
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    /// `low`, `medium`, `high` or `ultra`: for options and files. A menu has its own words.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
        }
    }

    /// The one with this [`name`](Self::name).
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|one| one.name() == name)
    }

    /// The next better one.
    #[must_use]
    pub const fn higher(self) -> Option<Self> {
        match self {
            Self::Low => Some(Self::Medium),
            Self::Medium => Some(Self::High),
            Self::High => Some(Self::Ultra),
            Self::Ultra => None,
        }
    }

    /// The next cheaper one.
    #[must_use]
    pub const fn lower(self) -> Option<Self> {
        match self {
            Self::Low => None,
            Self::Medium => Some(Self::Low),
            Self::High => Some(Self::Medium),
            Self::Ultra => Some(Self::High),
        }
    }
}

/// How the edges of a [`QualityLevel`] are smoothed: over time, but for `Low`.
impl From<QualityLevel> for crate::AntiAliasing {
    fn from(level: QualityLevel) -> Self {
        match level {
            // Four samples take memory, and `Temporal` 5 ms on a GTX 650 at 1920 by 1080.
            QualityLevel::Low => Self::Off,
            QualityLevel::Medium | QualityLevel::High | QualityLevel::Ultra => Self::Temporal,
        }
    }
}

/// The pixels that a [`QualityLevel`] shades: 56, 44 and twice 100 of a hundred. Those of `Medium` cost more, and what is
/// smoothed over time makes all of them out of several frames.
impl From<QualityLevel> for crate::RenderResolution {
    fn from(level: QualityLevel) -> Self {
        match level {
            QualityLevel::Low => Self::Scale(0.75),
            // With all of them it would take twice the time of `Low` (DECISIONS.md #207, #210).
            QualityLevel::Medium => Self::Scale(2.0 / 3.0),
            QualityLevel::High | QualityLevel::Ultra => Self::Native,
        }
    }
}
/// About how many bytes the targets of a scene take that covers a surface of this size.
pub(crate) fn targets(settings: &crate::RenderSettings, size: (u32, u32)) -> i64 {
    /// Color, depth, normals, motion.
    const ONE_SAMPLE: i64 = 24;
    /// Color, depth and object ids.
    const SAMPLES: i64 = 16;
    /// Two pictures of the frames before, each with 10 bytes for a pixel.
    const HISTORY: i64 = 20;
    let resolution = settings.get::<crate::RenderResolution>();
    let ((width, height), _) = resolution.copied().unwrap_or_default().sizes(size, None);
    let area = |(w, h): (u32, u32)| i64::from(w).saturating_mul(i64::from(h));
    let (more, history) = match settings.get::<crate::AntiAliasing>() {
        Some(crate::AntiAliasing::Msaa4) => (SAMPLES.saturating_mul(4), 0),
        Some(crate::AntiAliasing::Temporal) => (0, HISTORY),
        _ => (0, 0),
    };
    let scene = area((width, height)).saturating_mul(ONE_SAMPLE.saturating_add(more));
    scene.saturating_add(area(size).saturating_mul(history))
}
