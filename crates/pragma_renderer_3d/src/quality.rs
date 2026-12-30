//! Quality tiers and sample counts, and the pipelines for them (DECISIONS.md #128 to #130, #133).

use std::sync::atomic::{AtomicU8, Ordering};

use pragma_renderer_core::pragma_rhi::pragma_core::tasks::Executor;
use pragma_renderer_core::pragma_rhi::{Limits, RenderPipeline};
use pragma_renderer_core::{
    AntiAliasing, PrepareContext, QualityLevel, RenderError, RenderSettings, RuntimePipeline,
};

use crate::impostors::ImpostorSettings;
use crate::material_type::{MaterialProgram, MaterialType};
use crate::material_types::{MaterialTypes, Needs, Passes, Used, Version, Work, basic_only};
use crate::patterns::PatternSettings;
use crate::pipelines::{DEPTH_BIT, Pipelines, TypePipelines, pass_bit};
use crate::probes::ProbeSettings;
use crate::scene::CameraId;
use crate::shadows::ShadowSettings;
use crate::surroundings::SurroundingsSettings;

/// How well surfaces are shaded, and what that costs (DECISIONS.md #128): for a camera with
/// [`Camera::tier`](crate::Camera::tier), or for all of them with [`PbrSettings`].
///
/// Maps, lights, fog and object ids are the same in every tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[non_exhaustive]
pub enum PbrTier {
    /// For slow devices: highlights without the terms for grazing angles, so that surfaces which are seen
    /// flat mirror lights less, and only the strongest lights where many reach the same place
    /// ([`PbrSettings::low_lights_per_cluster`]). Ambient light is that of `Medium`.
    Low,
    /// All of the usual materials.
    #[default]
    Medium,
    /// `Medium`, and in the light of [`Surroundings`](crate::Surroundings) or in a scene with a
    /// [`ReflectionProbe`](crate::ReflectionProbe) what costs more (DECISIONS.md #198):
    /// rough metal keeps the light that its bumps send to each other, the mirror image in a surface knows which
    /// part of its surroundings [`AmbientOcclusionSettings`](crate::AmbientOcclusionSettings) and the bumps of
    /// its normal map hide, and materials show their [layers](pragma_renderer_core::MaterialLayers).
    ///
    /// A view without both is drawn as with `Medium`. So is each object until its pipeline is there:
    /// that is made when the object is seen first, one in a frame, so that no frame waits.
    /// [`PbrSettings::prepare`] prepares only the pipelines of `Medium` for it.
    High,
}

/// `High` is only for [`Ultra`](QualityLevel::Ultra), and `Low` for [`Low`](QualityLevel::Low).
impl From<QualityLevel> for PbrTier {
    fn from(level: QualityLevel) -> Self {
        match level {
            QualityLevel::Low => Self::Low,
            QualityLevel::Medium | QualityLevel::High => Self::Medium,
            QualityLevel::Ultra => Self::High,
        }
    }
}

/// What a level is for the scene (DECISIONS.md #207). What costs memory or fragments differs; triangles hardly
/// cost anything on the weakest GPU that this was measured on, so levels of detail are the same in all.
pub(crate) fn set_level(level: QualityLevel, limits: &Limits, settings: &mut RenderSettings) {
    use QualityLevel::{High, Low, Medium, Ultra};
    settings.set(PbrSettings {
        tier: level.into(),
        ..PbrSettings::default()
    });
    // The best of those from `level` down for whose map the device has textures.
    let mut of = level;
    let mut shadows = shadows_of(of);
    while shadows.atlas_size > limits.max_texture_dimension_2d {
        match of.lower() {
            Some(lower) => of = lower,
            None => break,
        }
        shadows = shadows_of(of);
    }
    settings.set(shadows);
    let (size, samples) = match level {
        // The tier takes two colors of them.
        Low => (32, 32),
        Medium => (128, 64),
        High => (256, 64),
        Ultra => (512, 128),
    };
    settings.set(SurroundingsSettings {
        size,
        samples,
        ..SurroundingsSettings::default()
    });
    // How many there are at once is of the scene, and the same in all.
    let (size, samples) = match level {
        Low => (64, 32),
        Medium | High => (128, 64),
        Ultra => (256, 64),
    };
    settings.set(ProbeSettings {
        size,
        samples,
        ..ProbeSettings::default()
    });
    settings.set(PatternSettings {
        size: match level {
            Low => 128,
            Medium | High => 256,
            Ultra => 512,
        },
        ..PatternSettings::default()
    });
    settings.set(ImpostorSettings {
        memory: match level {
            Low => 16 << 20,
            Medium | High => 64 << 20,
            Ultra => 128 << 20,
        },
        ..ImpostorSettings::default()
    });
}

fn shadows_of(level: QualityLevel) -> ShadowSettings {
    let medium = ShadowSettings::default();
    match level {
        // 16 MB for each map.
        QualityLevel::Low => ShadowSettings {
            atlas_size: 2048,
            cascades: 2,
            cascade_size: 1024,
            sun_distance: 50.0,
            lamp_size: 512,
            max_views_per_frame: 8,
            ..medium
        },
        // 64 MB.
        QualityLevel::Medium => medium,
        // As much: three cascades of 2048 leave a fourth of the map to the lamps.
        QualityLevel::High => ShadowSettings {
            cascades: 3,
            cascade_size: 2048,
            wide_lamps: true,
            ..medium
        },
        // 256 MB.
        QualityLevel::Ultra => ShadowSettings {
            atlas_size: 8192,
            cascades: 4,
            cascade_size: 2048,
            sun_distance: 200.0,
            lamp_size: 2048,
            max_views_per_frame: 32,
            wide_lamps: true,
            ..medium
        },
    }
}

/// A tier with a number of samples: what the pipelines of a view depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct QualityMode {
    /// The tier.
    pub tier: PbrTier,
    /// The multisampling.
    pub anti_aliasing: AntiAliasing,
}

impl QualityMode {
    /// A mode.
    #[must_use]
    pub const fn new(tier: PbrTier, anti_aliasing: AntiAliasing) -> Self {
        Self {
            tier,
            anti_aliasing,
        }
    }
}

/// The quality of the 3D shading: a setting,
/// [`Renderer::apply_settings`](pragma_renderer_core::Renderer::apply_settings). `AntiAliasing` and
/// `RenderResolution` of the core are settings next to it. A camera may have its own of each.
///
/// Another mode than the default one gets its pipelines while the program runs, on the threads of
/// [`Scene3d::with_executor`](crate::Scene3d::with_executor), and is drawn as before until they are there:
/// a change in an options menu does not stop a frame. [`QualityStates`] says how far they are.
///
/// ```
/// use pragma_renderer_3d::{PbrSettings, PbrTier, QualityMode};
/// use pragma_renderer_core::{AntiAliasing, RenderSettings};
///
/// let mut settings = RenderSettings::default();
/// settings.set(AntiAliasing::Msaa4);
/// settings.set(PbrSettings {
///     tier: PbrTier::Low,
///     // On the loading screen, also for the menu's other choice.
///     prepare: vec![
///         QualityMode::new(PbrTier::Low, AntiAliasing::Msaa4),
///         QualityMode::new(PbrTier::Medium, AntiAliasing::Msaa4),
///     ],
///     ..PbrSettings::default()
/// });
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbrSettings {
    /// The tier of cameras that have none of their own.
    pub tier: PbrTier,
    /// The most lights of a cluster in views with [`PbrTier::Low`], 1 to 255: 16 by default. The weakest are
    /// left out. Never more than [`LightSettings::max_lights_per_cluster`](crate::LightSettings).
    pub low_lights_per_cluster: u32,
    /// Modes to have ready before a camera wants them, for every kind of mesh.
    pub prepare: Vec<QualityMode>,
}

impl Default for PbrSettings {
    fn default() -> Self {
        Self {
            tier: PbrTier::Medium,
            low_lights_per_cluster: 16,
            prepare: Vec::new(),
        }
    }
}

impl PbrSettings {
    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        if (1..=255).contains(&self.low_lights_per_cluster) {
            Ok(())
        } else {
            Err(RenderError::invalid(
                "quality settings",
                "low_lights_per_cluster is not in 1 to 255",
            ))
        }
    }
}

/// How far the pipelines of a [`QualityMode`] are.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct QualityState {
    /// The mode, as the device has it.
    pub mode: QualityMode,
    /// Whether views can be drawn in it.
    pub ready: bool,
    /// The pipelines of the built-in shading that it has, and those that it waits for. Those of material
    /// types are not in here: [`MaterialTypeState::pipelines`](crate::MaterialTypeState::pipelines).
    pub pipelines: usize,
    /// See [`pipelines`](Self::pipelines).
    pub waiting: usize,
    /// Why it will not be ready.
    pub error: Option<RenderError>,
}

/// The quality of the last frame:
/// [`Renderer::frame_data`](pragma_renderer_core::Renderer::frame_data).
///
/// ```
/// use pragma_renderer_3d::QualityStates;
/// use pragma_renderer_core::Renderer;
///
/// /// Whether a loading screen may end.
/// fn loaded(renderer: &Renderer) -> bool {
///     let states = renderer.frame_data::<QualityStates>();
///     states.is_some_and(|states| states.modes().iter().all(|state| state.ready || state.error.is_some()))
/// }
/// ```
#[derive(Debug, Default)]
pub struct QualityStates {
    pub(crate) modes: Vec<QualityState>,
    pub(crate) cameras: Vec<(CameraId, DrawnQuality)>,
}

/// What the view of a camera was drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DrawnQuality {
    /// The mode: another one than the camera wants while its pipelines are on their way.
    pub mode: QualityMode,
    /// The pixels that its scene had, before they were brought to the size of the view.
    pub scene_size: (u32, u32),
}

impl QualityStates {
    /// The cameras of the last frame that had views, and what those were drawn in.
    pub fn cameras(&self) -> impl Iterator<Item = (CameraId, DrawnQuality)> + '_ {
        self.cameras.iter().copied()
    }

    /// The modes that a camera wants or that are to be [prepared](PbrSettings::prepare), without the
    /// default one, which is always ready.
    #[must_use]
    pub fn modes(&self) -> &[QualityState] {
        &self.modes
    }

    /// What the view of a camera was drawn in; `None` for one without a view.
    #[must_use]
    pub fn drawn(&self, camera: CameraId) -> Option<DrawnQuality> {
        let mut cameras = self.cameras.iter();
        cameras.find(|(of, _)| *of == camera).map(|(_, mode)| *mode)
    }
}

/// How many modes there are pipelines for.
pub(crate) const MODES: usize = 4;

/// A mode as pipelines know it: with `Low`, with four samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Mode(u8);

impl Mode {
    /// The one with registered pipelines.
    pub(crate) const DEFAULT: Self = Self(0);
    pub(crate) const ALL: [Self; MODES] = [Self(0), Self(1), Self(2), Self(3)];

    pub(crate) const fn new(tier: PbrTier, samples: u32) -> Self {
        let low = matches!(tier, PbrTier::Low) as u8;
        Self(low | ((samples == 4) as u8) << 1)
    }

    pub(crate) const fn is_low(self) -> bool {
        self.0 & 1 != 0
    }

    pub(crate) const fn samples(self) -> u32 {
        if self.0 & 2 != 0 { 4 } else { 1 }
    }

    /// The same with the tier `Medium`.
    pub(crate) const fn medium(self) -> Self {
        Self(self.0 & 2)
    }

    /// The same with one sample.
    pub(crate) const fn single(self) -> Self {
        Self(self.0 & 1)
    }

    pub(crate) const fn index(self) -> usize {
        (self.0 & 3) as usize
    }

    /// `of` for this mode, and nothing for the others.
    pub(crate) fn only<T: Copy + Default>(self, of: &[T; MODES]) -> [T; MODES] {
        let mut only = [T::default(); MODES];
        if let (Some(to), Some(of)) = (only.get_mut(self.index()), of.get(self.index())) {
            *to = *of;
        }
        only
    }

    /// This one and then the nearest others: the samples count more than the tier.
    fn nearest(self) -> [Self; 3] {
        [self, Self(self.0 & 2), Self(self.0 & 1)]
    }

    pub(crate) const fn public(self) -> QualityMode {
        QualityMode {
            tier: if self.is_low() {
                PbrTier::Low
            } else {
                PbrTier::Medium
            },
            anti_aliasing: if self.samples() == 4 {
                AntiAliasing::Msaa4
            } else {
                AntiAliasing::Off
            },
        }
    }
}

/// The passes that were built since the last `prepare`, for each mode: the bits of `TypePasses::ready`.
#[derive(Debug, Default)]
pub(crate) struct BuiltPasses {
    /// By the mode that they were drawn in.
    drawn: [AtomicU8; MODES],
    /// By the mode that the camera wants.
    wanted: [AtomicU8; MODES],
}

impl BuiltPasses {
    /// Each with the bits of its passes: a view may want lighting inputs before it can be drawn with
    /// them.
    pub(crate) fn note(&self, drawn: (Mode, u8), wanted: (Mode, u8)) {
        for (of, (mode, bits)) in [(&self.drawn, drawn), (&self.wanted, wanted)] {
            if let Some(of) = of.get(mode.index()) {
                of.fetch_or(bits, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn drawn(&self, mode: Mode) -> u8 {
        self.drawn
            .get(mode.index())
            .map_or(0, |bits| bits.load(Ordering::Relaxed))
    }

    fn take(&self) -> [u8; MODES] {
        let mut all = [0; MODES];
        for (bits, (a, b)) in all.iter_mut().zip(self.drawn.iter().zip(&self.wanted)) {
            *bits = a.swap(0, Ordering::Relaxed) | b.swap(0, Ordering::Relaxed);
        }
        all
    }
}

/// How many frames a pass counts as used: up to twice as many.
const WINDOW: u32 = 600;

/// The passes of the last frames.
#[derive(Debug, Default)]
pub(crate) struct PassWindow {
    now: [u8; MODES],
    before: [u8; MODES],
    frames: u32,
}

impl PassWindow {
    pub(crate) fn update(&mut self, built: &BuiltPasses) -> [u8; MODES] {
        let built = built.take();
        for (now, built) in self.now.iter_mut().zip(built) {
            *now |= built;
        }
        self.frames = self.frames.wrapping_add(1);
        if self.frames.is_multiple_of(WINDOW) {
            self.before = std::mem::replace(&mut self.now, built);
        }
        let mut seen = self.now;
        for (seen, before) in seen.iter_mut().zip(self.before) {
            *seen |= before;
        }
        seen
    }
}

/// What a view draws with in another mode than the default one, for this frame.
#[derive(Debug, Default)]
pub(crate) struct ModePipelines {
    pub lit: TypePipelines,
    pub maps: TypePipelines,
    pub types: Vec<TypePipelines>,
    /// Without and with object ids; only with four samples.
    pub sky: [Option<RenderPipeline>; 2],
}

/// Two pipelines for the background, without and with object ids.
#[derive(Debug, Default)]
struct Skies {
    asked: [Option<RuntimePipeline>; 2],
    ready: [Option<RenderPipeline>; 2],
}

/// The pipelines of the built-in shading in the other modes.
#[derive(Debug, Default)]
pub(crate) struct Modes {
    /// Without maps, with maps.
    lit: Option<Version>,
    maps: Option<Version>,
    sky: Skies,
    /// The vertex layouts of everything that is drawn, and of what has maps.
    used: [Used; 2],
    /// The modes that views can be drawn in.
    ready: [bool; MODES],
    /// And with lighting inputs.
    inputs: [bool; MODES],
    errors: [Option<RenderError>; MODES],
    /// Those that have everything, or as much as they will.
    settled: [bool; MODES],
    /// Of the shader library.
    library: u64,
}

impl Modes {
    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        let used = self.used;
        *self = Self {
            used,
            ..Self::default()
        };
    }

    /// Takes over what is drawn: compact, skinned, with levels of detail, with maps.
    pub(crate) fn use_for(&mut self, batches: impl Iterator<Item = (bool, bool, bool, bool)>) {
        self.used = Default::default();
        let [all, mapped] = &mut self.used;
        for (compact, skinned, fades, maps) in batches {
            all.note(compact, skinned, fades);
            if maps {
                mapped.note(compact, skinned, fades);
            }
        }
    }

    /// What the passes of each mode are, from those that were `seen`. A mode that is not in `active` has
    /// none but what it was drawn with; in one that is, object ids may come and go with a click. Those in `ahead`
    /// are wanted by settings that wait for them, and `true` beside them if they come with lighting inputs.
    pub(crate) fn passes(
        seen: [u8; MODES],
        active: [bool; MODES],
        prepared: [bool; MODES],
        (ahead, inputs_ahead): ([bool; MODES], bool),
        with_inputs: bool,
        lamps: bool,
    ) -> [Passes; MODES] {
        let color = |inputs| pass_bit(inputs, false) | pass_bit(inputs, true);
        let mut passes = [Passes::default(); MODES];
        let all = passes.iter_mut().zip(seen).zip(active.iter().zip(prepared));
        for ((at, ((passes, seen), (active, prepared))), ahead) in all.enumerate().zip(ahead) {
            passes.lamps = lamps || prepared;
            let inputs = prepared || seen & color(true) != 0 || ahead && inputs_ahead;
            passes.bits = if at == 0 && !ahead {
                seen
            } else if !active && !prepared && !ahead {
                0
            } else if at == 0 && !(with_inputs && inputs) {
                seen | color(false) | DEPTH_BIT
            } else if with_inputs && inputs {
                color(false) | color(true) | DEPTH_BIT
            } else {
                color(false) | DEPTH_BIT
            };
        }
        passes
    }

    /// Goes on with the pipelines that `passes` need, and finds out which modes are ready.
    pub(crate) fn advance(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        types: &MaterialTypes,
        passes: &[Passes; MODES],
        prepared: [bool; MODES],
    ) -> Result<(), RenderError> {
        let busy = passes.iter().skip(1).any(|passes| passes.bits != 0);
        if !busy {
            (self.ready, self.inputs) = Default::default();
            self.settled = [true; MODES];
            return Ok(());
        }
        let library = cx.shader_revision();
        if library != self.library {
            for version in [self.lit.take(), self.maps.take()].iter_mut().flatten() {
                version.release(cx)?;
            }
            for sky in std::mem::take(&mut self.sky.asked).into_iter().flatten() {
                cx.release_pipeline(sky)?;
            }
            self.sky.ready = Default::default();
            (self.library, self.errors) = (library, Default::default());
        }
        let Some(executor) = types.executor() else {
            let missing = RenderError::invalid(
                "quality",
                "tiers and multisampling need the threads of `Scene3d::with_executor`",
            );
            for (error, passes) in self.errors.iter_mut().zip(passes).skip(1) {
                *error = (passes.bits != 0).then(|| missing.clone());
            }
            self.settled = [true; MODES];
            return Ok(());
        };
        let [all, mapped] = self.used;
        let everything = Used::everything();
        let mut needed = [Needs::default(); 2];
        for mode in Mode::ALL.into_iter().skip(1) {
            let at = mode.index();
            let Some(&passes) = passes.get(at) else {
                continue;
            };
            let all = match prepared.get(at) {
                Some(true) => &everything,
                _ => &all,
            };
            // With one sample the depth is that of the default mode.
            let own_depth = mode.samples() != 1;
            let sets = [all.set(passes, own_depth), mapped.set(passes, false)];
            for (needed, set) in needed.iter_mut().zip(sets) {
                if let Some(needed) = needed.get_mut(at) {
                    *needed = set;
                }
            }
        }
        let [lit_needs, maps_needs] = &needed;
        let mut work = Work {
            pipelines,
            executor: Some(executor),
            #[cfg(feature = "hot-reload")]
            compiler: None,
            #[cfg(feature = "hot-reload")]
            jobs: 0,
        };
        let lit = MaterialType::new(&crate::SHADERS, "pragma::lit");
        let maps = MaterialType::new(&crate::SHADERS, "pragma::lit_maps").with_maps();
        for (version, kind, needed) in [
            (&mut self.lit, lit, lit_needs),
            (&mut self.maps, maps, maps_needs),
        ] {
            if *needed == Needs::default() {
                continue;
            }
            let result = step(version, cx, &mut work, &kind, needed, library);
            note(cx, &mut self.errors, needed, result)?;
        }
        let four = passes.iter().skip(2).any(|passes| passes.bits != 0);
        if four {
            let result = self.sky.advance(cx, pipelines, executor);
            let needed = [0, 0, 1, 1];
            note(cx, &mut self.errors, &needed, result)?;
        }
        for mode in Mode::ALL.into_iter().skip(1) {
            let active = passes.get(mode.index()).is_some_and(|p| p.bits != 0);
            let lit_needs = mode.only(lit_needs);
            let maps_needs = mode.only(maps_needs);
            let has = |needs: &Needs| {
                *needs == Needs::default() || self.lit.as_ref().is_some_and(|lit| lit.has(needs))
            };
            let sky = mode.samples() == 1 || self.sky.ready.iter().all(Option::is_some);
            let least = active && sky && has(&basic_only(&lit_needs));
            let all = has(&lit_needs)
                && (maps_needs == Needs::default()
                    || self.maps.as_ref().is_some_and(|m| m.settled(&maps_needs)))
                && types.settled(mode, passes);
            let at = mode.index();
            if let (Some(ready), Some(inputs)) = (self.ready.get_mut(at), self.inputs.get_mut(at)) {
                // Once it is drawn, what is new may come later, but not what nothing can replace.
                *ready = least && (*ready || all);
                *inputs = has(&lit_needs);
            }
            if let Some(settled) = self.settled.get_mut(at) {
                *settled = least && all || self.errors.get(at).is_some_and(Option::is_some);
            }
        }
        Ok(())
    }

    /// The mode for a view that wants `wanted` and can have `samples`.
    pub(crate) fn drawn(&self, wanted: Mode, samples: u32) -> Mode {
        let fits = |mode: &Mode| {
            mode.samples() <= samples && self.ready.get(mode.index()).copied().unwrap_or(false)
        };
        let mut nearest = wanted.nearest().into_iter();
        nearest.find(fits).unwrap_or_default()
    }

    /// Whether nothing for `mode` is on its way any more, as far as the last [`advance`](Self::advance) knew of it.
    pub(crate) fn settled(&self, mode: Mode) -> bool {
        mode == Mode::DEFAULT || self.settled.get(mode.index()).copied().unwrap_or(true)
    }

    /// Whether a view in `mode` can have lighting inputs.
    pub(crate) fn has_inputs(&self, mode: Mode) -> bool {
        mode == Mode::DEFAULT || self.inputs.get(mode.index()).copied().unwrap_or(false)
    }

    /// The pipelines of `mode`.
    pub(crate) fn resolve(
        &self,
        mode: Mode,
        types: &MaterialTypes,
        with_inputs: bool,
        out: &mut ModePipelines,
    ) {
        let [all, mapped] = &self.used;
        // As `advance` asks for them: one prepass with several samples for what has maps and what has none.
        let own_depth = mode.samples() != 1;
        let of = |version: &Option<Version>, used, own_depth| {
            version
                .as_ref()
                .map_or_else(TypePipelines::default, |version| {
                    version.resolve_built_in(used, with_inputs, mode, own_depth)
                })
        };
        out.lit = of(&self.lit, all, own_depth);
        out.maps = of(&self.maps, mapped, false);
        types.resolve_mode(mode, with_inputs, &mut out.types);
        out.sky = self.sky.ready;
    }

    pub(crate) fn report(&self, passes: &[Passes; MODES], states: &mut QualityStates) {
        states.modes.clear();
        for mode in Mode::ALL.into_iter().skip(1) {
            let at = mode.index();
            if passes.get(at).is_none_or(|passes| passes.bits == 0) {
                continue;
            }
            let counts = |version: &Option<Version>| {
                version
                    .as_ref()
                    .map_or((0, 0), |version| version.counts(mode))
            };
            let (a, b) = (counts(&self.lit), counts(&self.maps));
            let ready = a.0.saturating_add(b.0);
            states.modes.push(QualityState {
                mode: mode.public(),
                ready: self.ready.get(at).copied().unwrap_or(false),
                pipelines: ready,
                waiting: a.1.saturating_add(b.1).saturating_sub(ready),
                error: self.errors.get(at).cloned().flatten(),
            });
        }
    }
}

fn step(
    slot: &mut Option<Version>,
    cx: &mut PrepareContext<'_>,
    work: &mut Work<'_>,
    kind: &MaterialType,
    needed: &Needs,
    library: u64,
) -> Result<(), RenderError> {
    let version = match slot {
        Some(version) => version,
        None => slot.insert(Version::new(
            MaterialProgram::from_library(cx, kind)?,
            0,
            library,
        )),
    };
    version.advance(cx, work, needed)
}

/// Keeps and reports an error of the modes in `needed`.
fn note(
    cx: &mut PrepareContext<'_>,
    errors: &mut [Option<RenderError>; MODES],
    needed: &Needs,
    result: Result<(), RenderError>,
) -> Result<(), RenderError> {
    let Err(error) = result else {
        return Ok(());
    };
    if error.is_device_lost() {
        return Err(error);
    }
    let of = errors.iter_mut().zip(needed).filter(|(_, set)| **set != 0);
    let mut first = false;
    for (slot, _) in of {
        first |= slot.is_none();
        slot.get_or_insert_with(|| error.clone());
    }
    if first {
        cx.skipped("quality mode", 1, error);
    }
    Ok(())
}

impl Skies {
    fn advance(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        executor: &Executor,
    ) -> Result<(), RenderError> {
        let [without, with] = &mut self.asked;
        let mut ask = |asked: &mut Option<RuntimePipeline>, ids| match *asked {
            Some(asked) => Ok(asked),
            None => pipelines
                .request_sky(cx, executor, ids)
                .map(|new| *asked.insert(new)),
        };
        let (without, with) = (ask(without, false)?, ask(with, true)?);
        if self.ready.contains(&None) {
            self.ready = [cx.runtime_pipeline(without)?, cx.runtime_pipeline(with)?];
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_has_the_nearest_one_until_it_is_ready() {
        let mut modes = Modes::default();
        let best = Mode::new(PbrTier::Low, 4);
        let (low, four) = (Mode::new(PbrTier::Low, 1), Mode::new(PbrTier::Medium, 4));
        assert_eq!(modes.drawn(best, 4), Mode::DEFAULT);
        modes.ready[low.index()] = true;
        assert_eq!(modes.drawn(best, 4), low);
        assert_eq!(modes.drawn(four, 4), Mode::DEFAULT);
        modes.ready[four.index()] = true;
        assert_eq!(modes.drawn(best, 4), four);
        modes.ready[best.index()] = true;
        assert_eq!(modes.drawn(best, 4), best);
        // The device or the core has no samples yet.
        assert_eq!(modes.drawn(best, 1), low);
        assert_eq!(modes.drawn(four, 1), Mode::DEFAULT);
    }

    #[test]
    fn modes_are_numbers_and_back() {
        for mode in Mode::ALL {
            let public = mode.public();
            assert_eq!(Mode::new(public.tier, public.anti_aliasing.samples()), mode);
        }
        assert_eq!(Mode::new(PbrTier::default(), 2), Mode::DEFAULT);
    }

    #[test]
    fn a_mode_that_is_drawn_has_object_ids_and_depth_ready() {
        let none = ([false; 4], false);
        let bits = |seen, prepared| {
            let active = [false, false, false, true];
            Modes::passes(seen, active, prepared, none, true, false).map(|p| p.bits)
        };
        assert_eq!(bits([5, 0, 0, 0], [false; 4]), [5, 0, 0, 1 | 2 | 16]);
        assert_eq!(bits([0, 0, 0, 4], [false; 4]), [0, 0, 0, 31]);
        let prepared = [false, true, false, false];
        assert_eq!(bits([0; 4], prepared), [0, 31, 0, 1 | 2 | 16]);
        // What settings will want that wait for it: also of the mode that is there, for types with none of it.
        let ahead = |of, inputs| {
            let ahead = [0, 1, 2, 3].map(|at| at == of);
            let none = [false; 4];
            Modes::passes([4; 4], none, none, (ahead, inputs), true, false).map(|p| p.bits)
        };
        assert_eq!(ahead(0, true), [31, 0, 0, 0]);
        assert_eq!(ahead(2, false), [4, 0, 31, 0]);
        let ahead = ([true, true, false, false], true);
        let bits = Modes::passes([0; 4], [false; 4], [false; 4], ahead, false, false);
        assert_eq!(bits.map(|p| p.bits), [19, 19, 0, 0]);
    }
}
