//! Four qualities made of the settings that there are, for `examples/window`, `frame_budget` and `pass_images`:
//! a choice of these examples and no part of the library, whose presets come with M5g (docs/roadmap.md).
// Not everyone who includes this uses all of it.
#![allow(dead_code)]

use pragma_renderer::core::{
    AntiAliasing, RenderError, RenderResolution, RenderSettings, RenderWarning,
};
use pragma_renderer::d3::{
    AmbientOcclusionQuality, AmbientOcclusionSettings, PbrTier, ShadowSettings,
    SurroundingsSettings,
};
use pragma_renderer::pragma_rhi::{Limits, RhiError};

/// How much a picture may cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    /// For a weak GPU: three quarters of the resolution, cheaper light, small maps, no ambient occlusion.
    Low,
    /// The defaults of the renderer.
    Medium,
    /// Edges smoothed over time, sharper shadows from the same memory, finer ambient occlusion and mirrors.
    High,
    /// Four times the memory for shadows: sharp and twice as far. Mirrors that show things.
    Ultra,
}

impl Quality {
    /// From the cheapest on.
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    /// As the options and the title have it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
        }
    }

    /// The one with this name.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|one| one.name() == name)
    }

    /// The one above; the cheapest after the best.
    pub const fn next(self) -> Self {
        match self {
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Ultra,
            Self::Ultra => Self::Low,
        }
    }

    /// The one below.
    pub const fn lower(self) -> Option<Self> {
        match self {
            Self::Low => None,
            Self::Medium => Some(Self::Low),
            Self::High => Some(Self::Medium),
            Self::Ultra => Some(Self::High),
        }
    }

    pub const fn tier(self) -> PbrTier {
        match self {
            Self::Low => PbrTier::Low,
            _ => PbrTier::Medium,
        }
    }

    pub const fn samples(self) -> AntiAliasing {
        match self {
            // On a GTX 650 `Fxaa` takes 2 to 6 ms, more than four samples do, and those take memory.
            Self::Low | Self::Medium => AntiAliasing::Off,
            Self::High | Self::Ultra => AntiAliasing::Temporal,
        }
    }

    pub const fn resolution(self) -> RenderResolution {
        match self {
            Self::Low => RenderResolution::Scale(0.75),
            _ => RenderResolution::Native,
        }
    }

    pub fn shadows(self) -> ShadowSettings {
        let medium = ShadowSettings::default();
        match self {
            // 16 MB for each map.
            Self::Low => ShadowSettings {
                atlas_size: 2048,
                cascades: 2,
                cascade_size: 1024,
                sun_distance: 50.0,
                lamp_size: 512,
                max_views_per_frame: 8,
                ..medium
            },
            // 64 MB.
            Self::Medium => medium,
            // As much: three cascades of 2048 leave a fourth of the map to the lamps.
            Self::High => ShadowSettings {
                cascades: 3,
                cascade_size: 2048,
                ..medium
            },
            // 256 MB.
            Self::Ultra => ShadowSettings {
                atlas_size: 8192,
                cascades: 4,
                cascade_size: 2048,
                sun_distance: 200.0,
                lamp_size: 2048,
                max_views_per_frame: 32,
                ..medium
            },
        }
    }

    pub const fn occlusion(self) -> AmbientOcclusionQuality {
        match self {
            Self::Low => AmbientOcclusionQuality::Off,
            Self::Medium => AmbientOcclusionQuality::Medium,
            Self::High | Self::Ultra => AmbientOcclusionQuality::High,
        }
    }

    pub fn surroundings(self) -> SurroundingsSettings {
        let (size, samples) = match self {
            // The tier takes two colors of them.
            Self::Low => (32, 32),
            Self::Medium => (128, 64),
            Self::High => (256, 64),
            Self::Ultra => (512, 128),
        };
        SurroundingsSettings {
            size,
            samples,
            ..SurroundingsSettings::default()
        }
    }

    /// Everything but what a camera says, with ambient occlusion if it is `occluded`.
    pub fn apply(self, settings: &mut RenderSettings, occluded: bool) {
        settings.set(self.shadows());
        settings.set(self.surroundings());
        settings.set(AmbientOcclusionSettings {
            quality: if occluded {
                self.occlusion()
            } else {
                AmbientOcclusionQuality::Off
            },
            ..AmbientOcclusionSettings::default()
        });
    }

    /// This one, or the next lower one that a device with `limits` has room for.
    pub fn within(self, limits: &Limits) -> Self {
        let mut quality = self;
        while quality.shadows().atlas_size > limits.max_texture_dimension_2d {
            match quality.lower() {
                Some(lower) => quality = lower,
                None => break,
            }
        }
        quality
    }
}

/// Whether the device has no memory for what the settings ask: something is not drawn for it. Shadows without
/// their cache take longer, and are all there.
pub fn is_too_much(warnings: &[RenderWarning]) -> bool {
    warnings.iter().any(|warning| match warning {
        RenderWarning::ContentSkipped { kind, .. } if *kind == "shadow cache" => false,
        RenderWarning::ContentSkipped { error, .. }
        | RenderWarning::FeatureQuarantined { error, .. } => is_memory(error),
        _ => false,
    })
}

/// Whether memory is what `error` is about.
pub fn is_memory(error: &RenderError) -> bool {
    match error {
        RenderError::OutOfMemory { .. } | RenderError::Rhi(RhiError::OutOfMemory { .. }) => true,
        RenderError::Feature { source, .. } => is_memory(source),
        _ => false,
    }
}
