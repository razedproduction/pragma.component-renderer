//! Patterns of spot lights (DECISIONS.md #200): small pictures along their cones, made of textures at run time,
//! one in a frame.

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindingResource, Buffer, BufferBinding, BufferUsages, TextureUsages, TextureView,
    TextureViewDimension,
};
use pragma_renderer_core::{PrepareContext, RenderError, RenderSettings, TextureId};

use crate::lights::Lights;
use crate::rich::{FORMAT, Kit, STEP_BYTES, STEP_STRIDE, Step, TEXEL};
use crate::surroundings::{ASK_AGAIN, Gathering, Owned, levels};

/// The most patterns at a time.
const MOST: u32 = 32;
/// The most bytes of them.
const MOST_BYTES: u64 = 64 << 20;
/// The most places on a side of a texel of a pattern where the texture is looked up. With its levels that is
/// enough for any size.
const PLACES: u32 = 4;

/// A picture in front of a [`SpotLight`](crate::SpotLight), as a slide or the blinds of a window: the light has its
/// colors, and none where it is black.
///
/// The cone is as wide as the picture, which so should be square; what is in its corners is outside of the cone.
/// Seen along the light, its top is up, or to -Z where the light shines straight up or down. A cone of more than
/// 160 degrees shows the picture in the middle 160.
///
/// The light shines without it until the texture is loaded. Views with [`PbrTier::Low`](crate::PbrTier::Low) and
/// 2D scenes do not show patterns.
///
/// ```
/// use pragma_renderer_3d::{Light, LightPattern, SpotLight};
/// use pragma_renderer_core::TextureId;
///
/// fn stained_glass(window: TextureId) -> Light {
///     Light::Spot(SpotLight {
///         lumens: 20_000.0,
///         pattern: Some(LightPattern::new(window)),
///         ..SpotLight::default()
///     })
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightPattern {
    /// The picture. Where it is 1 the light is as without; give it as a color texture, or with half floats for
    /// more than 1.
    pub texture: TextureId,
    /// How far it is turned around the axis of the light, in radians, counterclockwise as seen from the light.
    pub rotation: f32,
}

impl LightPattern {
    /// A pattern that is not turned.
    #[must_use]
    pub const fn new(texture: TextureId) -> Self {
        Self {
            texture,
            rotation: 0.0,
        }
    }
}

/// How [`LightPattern`]s are kept, in the renderer's settings. Without patterns nothing of it is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatternSettings {
    /// Without, lights shine as if they had no patterns.
    pub enabled: bool,
    /// Texels on an edge of a pattern: a power of two from 32 to 1024. Textures of other sizes are brought to
    /// this one.
    pub size: u32,
    /// The most textures at a time, 1 to 32, for all lights together. With more, the lights that came last shine
    /// without. All of them, 11 bytes times the square of the size each, may take 64 MB.
    pub count: u32,
}

impl Default for PatternSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            size: 256,
            count: 8,
        }
    }
}

impl PatternSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get().copied().unwrap_or_default()
    }

    fn bytes(&self) -> u64 {
        let texels = levels(self.size, 1).fold(0u64, |all, (_, edge)| {
            all.saturating_add(u64::from(edge).saturating_mul(edge.into()))
        });
        texels
            .saturating_mul(self.count.into())
            .saturating_mul(TEXEL)
    }

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let reason = if !self.size.is_power_of_two() || !(32..=1024).contains(&self.size) {
            "size is no power of two from 32 to 1024"
        } else if !(1..=MOST).contains(&self.count) {
            "count is not in 1 to 32"
        } else if self.bytes() > MOST_BYTES {
            return Err(RenderError::limit_exceeded(
                "bytes of light patterns",
                self.bytes(),
                MOST_BYTES,
            ));
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("pattern settings", reason))
    }
}

/// What a layer shows.
#[derive(Debug, Clone, Copy)]
struct Held {
    texture: TextureId,
    /// The revision that it shows.
    made: Option<u64>,
    used: bool,
}

#[derive(Debug)]
struct Maps {
    settings: PatternSettings,
    owned: Owned,
    view: TextureView,
    /// For each level a block of [`Step`].
    params: Buffer,
    first: TextureView,
    /// How each level is made of the one before, and its texels on an edge.
    halve: Vec<(BindGroup, u32)>,
}

/// The patterns of the lights of a scene.
#[derive(Debug, Default)]
pub(crate) struct Patterns {
    maps: Option<Maps>,
    old: Vec<Owned>,
    refused: Option<(RenderError, u32)>,
    /// By layer.
    held: Vec<Option<Held>>,
    /// The frames that were submitted before the one that made this revision for a layer.
    pending: Option<(u64, usize, u64)>,
}

impl Patterns {
    /// What the device refused is asked for again at once.
    pub(crate) fn ask_again(&mut self) {
        self.refused = None;
    }

    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn view(&self) -> Option<TextureView> {
        self.maps.as_ref().map(|maps| maps.view)
    }

    /// Texels on an edge.
    pub(crate) fn size(&self) -> u32 {
        self.maps.as_ref().map_or(1, |maps| maps.settings.size)
    }

    /// Finds a layer for each texture that lights have, and tells them which. Whether there are lights with some.
    pub(crate) fn begin(
        &mut self,
        cx: &mut PrepareContext<'_>,
        kit: impl FnOnce(&mut PrepareContext<'_>) -> Result<Option<Kit>, RenderError>,
        lights: &mut Lights,
    ) -> Result<bool, RenderError> {
        self.old.retain_mut(|old| !old.destroy(cx.device()));
        let settings = PatternSettings::of(cx.settings());
        let any = lights.patterns().next().is_some() && settings.enabled;
        if !any {
            if self.maps.is_some() {
                self.drop_all();
            }
            lights.number_patterns(cx, |_| 0);
            return Ok(false);
        }
        if let Some((before, layer, revision)) = self.pending.take()
            && cx.submitted_frames() != before
            && let Some(Some(held)) = self.held.get_mut(layer)
        {
            held.made = Some(revision);
        }
        if !self.has_maps(cx, kit, &settings)? {
            lights.number_patterns(cx, |_| 0);
            return Ok(true);
        }
        for held in self.held.iter_mut().flatten() {
            held.used = false;
        }
        let mut beyond = 0u32;
        // First those that have one, so that none loses it.
        for texture in lights.patterns() {
            let mut all = self.held.iter_mut().flatten();
            if let Some(held) = all.find(|held| held.texture == texture) {
                held.used = true;
            }
        }
        for texture in lights.patterns() {
            let mut all = self.held.iter().flatten();
            if all.any(|held| held.used && held.texture == texture) {
                continue;
            }
            let mut layers = self.held.iter_mut();
            let free = layers.find(|held| held.as_ref().is_none_or(|held| !held.used));
            if let Some(free) = free {
                *free = Some(Held {
                    texture,
                    made: None,
                    used: true,
                });
            } else {
                beyond = beyond.saturating_add(1);
            }
        }
        let most = settings.count.into();
        let needed = u64::from(beyond).saturating_add(most);
        let error = RenderError::limit_exceeded("light patterns", needed, most);
        cx.skipped("light pattern", beyond, error);
        let held = &self.held;
        lights.number_patterns(cx, |texture| {
            let of = |held: &Option<Held>| {
                held.is_some_and(|held| held.used && held.made.is_some() && held.texture == texture)
            };
            let at = held.iter().position(of);
            at.map_or(0, |at| (at as u32).saturating_add(1))
        });
        Ok(true)
    }

    fn drop_all(&mut self) {
        self.old.extend(self.maps.take().map(|maps| maps.owned));
        self.held.clear();
        self.pending = None;
    }

    fn has_maps(
        &mut self,
        cx: &mut PrepareContext<'_>,
        kit: impl FnOnce(&mut PrepareContext<'_>) -> Result<Option<Kit>, RenderError>,
        settings: &PatternSettings,
    ) -> Result<bool, RenderError> {
        let same = |maps: &Maps| maps.settings == *settings;
        if self.maps.as_ref().is_some_and(same) {
            return Ok(true);
        }
        self.drop_all();
        if let Some((error, frames)) = &mut self.refused {
            *frames = frames.saturating_sub(1);
            if *frames > 0 {
                let error = error.clone();
                cx.skipped("light pattern", 1, error);
                return Ok(false);
            }
            self.refused = None;
        }
        let Some(kit) = kit(cx)? else {
            return Ok(false);
        };
        let mut owned = Owned::default();
        let made = Maps::fill(cx, &kit, settings, &mut owned);
        match made {
            Ok(maps) => {
                self.maps = Some(Maps { owned, ..maps });
                self.held.resize(settings.count as usize, None);
                Ok(true)
            }
            Err(error) => {
                let _ = owned.destroy(cx.device());
                if error.is_device_lost() {
                    return Err(error);
                }
                cx.skipped("light pattern", 1, error.clone());
                self.refused = Some((error, ASK_AGAIN));
                Ok(false)
            }
        }
    }

    /// Adds the steps that make one pattern, if one is missing or its texture is another one now.
    pub(crate) fn work(
        &mut self,
        cx: &mut PrepareContext<'_>,
        kit: &Kit,
        out: &mut Gathering,
    ) -> Result<(), RenderError> {
        let Some(maps) = &self.maps else {
            return Ok(());
        };
        let next = self.held.iter().enumerate().find_map(|(at, held)| {
            let held = held.filter(|held| held.used)?;
            let texture = cx.assets().texture(held.texture)?;
            (held.made != Some(texture.revision)).then_some((at, *texture))
        });
        let Some((at, texture)) = next else {
            return Ok(());
        };
        let layer = u32::try_from(at).unwrap_or(0);
        let size = maps.settings.size;
        for (level, _) in levels(size, 1) {
            let step = Step {
                level: [level, 0, size, PLACES],
                into: [layer, 0],
                cube: 0,
            };
            let place = u64::from(level).saturating_mul(STEP_STRIDE);
            cx.device()
                .write_buffer(maps.params, place, &step.bytes())?;
        }
        // Of this frame only: the texture may be gone in the next one.
        let mut own = Owned::default();
        let entries = [
            (0, params(maps.params, 0)),
            (1, BindingResource::TextureView(texture.view)),
            (2, BindingResource::Sampler(kit.sampler)),
            (5, BindingResource::TextureView(maps.first)),
        ];
        let group = own.group(cx.device(), kit.pattern.0, &entries);
        self.old.push(own);
        let across = size.div_ceil(8);
        out.steps.push((kit.pattern.1, group?, [across, across, 1]));
        for (group, edge) in &maps.halve {
            let across = edge.div_ceil(8);
            out.steps.push((kit.halve.1, *group, [across, across, 1]));
        }
        self.pending = Some((cx.submitted_frames(), at, texture.revision));
        cx.capture(b"pattern");
        cx.capture(&layer.to_le_bytes());
        Ok(())
    }
}

fn params(buffer: Buffer, level: u32) -> BindingResource {
    BindingResource::Buffer(BufferBinding {
        buffer,
        offset: u64::from(level).saturating_mul(STEP_STRIDE),
        size: NonZeroU64::new(STEP_BYTES),
    })
}

impl Maps {
    fn fill(
        cx: &mut PrepareContext<'_>,
        kit: &Kit,
        settings: &PatternSettings,
        owned: &mut Owned,
    ) -> Result<Self, RenderError> {
        use TextureViewDimension::D2Array;
        settings.validate()?;
        let device = cx.device();
        let limits = *device.limits();
        let most = limits.max_texture_array_layers;
        if settings.count > most {
            let count = settings.count.into();
            return Err(RenderError::limit_exceeded(
                "texture layers",
                count,
                most.into(),
            ));
        }
        let size = settings.size;
        let count = u32::try_from(levels(size, 1).count()).unwrap_or(1);
        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
        let shape = ((size, size), settings.count, count);
        let map = owned.texture(device, "3d light patterns", shape, FORMAT, usage)?;
        let buffer = owned.buffer(
            device,
            "3d light patterns",
            u64::from(count).saturating_mul(STEP_STRIDE),
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        )?;
        let first = owned.view(device, map, D2Array, Some(0))?;
        let mut above = first;
        let mut halve = Vec::new();
        for (level, edge) in levels(size, 1).skip(1) {
            let view = owned.view(device, map, D2Array, Some(level))?;
            let entries = [
                (0, params(buffer, level)),
                (3, BindingResource::TextureView(above)),
                (5, BindingResource::TextureView(view)),
            ];
            halve.push((owned.group(device, kit.halve.0, &entries)?, edge));
            above = view;
        }
        Ok(Self {
            settings: *settings,
            owned: Owned::default(),
            view: owned.view(device, map, D2Array, None)?,
            params: buffer,
            first,
            halve,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_checked_with_their_memory() {
        let fine = PatternSettings::default();
        assert!(fine.validate().is_ok());
        assert!(fine.bytes() < 6 << 20, "{}", fine.bytes());
        let of = |size, count| {
            let settings = PatternSettings {
                size,
                count,
                ..fine
            };
            settings.validate()
        };
        assert!(of(1024, 4).is_ok());
        let error = of(1024, 32).unwrap_err();
        assert!(
            matches!(error, RenderError::LimitExceeded { .. }),
            "{error}"
        );
        for (size, count) in [(16, 8), (100, 8), (2048, 1), (256, 0), (256, 33)] {
            assert!(matches!(of(size, count), Err(RenderError::Invalid { .. })));
        }
    }
}
