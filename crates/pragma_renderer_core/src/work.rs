//! Work that the GPU does once, spread over frames so that none has all of it (DECISIONS.md #254).

/// How much work that is done once the GPU gets in a frame: shadow maps that were never drawn, the light of new
/// surroundings and what else comes together at the start, after other settings, a recovered device or a cut to another
/// place (DECISIONS.md #254).
///
/// The rest comes in the next frames, what matters most first. Until then a lamp has no shadow and surroundings mirror
/// more coarsely, and [`FrameCounters::work`](crate::FrameCounters::work) says that something is still to come. No
/// setting is lowered: the picture is the same in the end.
///
/// It is no limit for a frame as a whole. What is drawn in each frame, how many triangles a single shadow map has, the
/// number of lamps at a pixel, the number of views, and the assets that arrive are not counted.
///
/// ```
/// use pragma_renderer_core::{RenderSettings, WorkSettings};
///
/// let mut settings = RenderSettings::default();
/// // All at once: for a picture that has to be right in the first frame.
/// settings.set(WorkSettings { texels_per_frame: u64::MAX });
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkSettings {
    /// The texels that are written or read for it in a frame; a triangle counts as 16. 32 million by default, which a
    /// slow device like a GTX 650 does in some 10 ms. One piece is done in each frame however large it is, so with 0 it
    /// is one at a time.
    pub texels_per_frame: u64,
}

impl Default for WorkSettings {
    fn default() -> Self {
        Self {
            texels_per_frame: 32 << 20,
        }
    }
}

impl WorkSettings {
    pub(crate) fn of(settings: &crate::RenderSettings) -> Self {
        settings.get::<Self>().copied().unwrap_or_default()
    }
}

/// The work of a frame that is done once: see [`WorkSettings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[non_exhaustive]
pub struct WorkCounts {
    /// The texels that this frame did.
    pub texels: u64,
    /// The pieces that wait for a later frame: 0 when all is there.
    pub waiting: u32,
}
