//! Pipelines that most scenes never need (DECISIONS.md #169, #170): for materials whose alpha counts, for
//! transparent ones, and for shadows. They are made when something is drawn with them, so that a program
//! without does not wait for them at the start. Those that a frame cannot do without are registered there, for a
//! program that makes them ahead (#208).

use pragma_renderer_core::pragma_rhi::RenderPipeline;
use pragma_renderer_core::{InitContext, PipelineKey, PrepareContext, RenderError};

use crate::impostors::enough_targets;
use crate::material_type::MaterialType;
use crate::material_types::{MaterialTypes, TypeSource};
use crate::pipelines::{IMPOSTOR_ROOT, LAYOUTS, Pipelines, defs_of, medium_variant};
use crate::quality::{MODES, Mode};
use crate::registry::{Registry, optional};
use crate::scene::DebugView;

/// Where the light of a lit pipeline comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lighting {
    Plain,
    /// With the lighting inputs of the view.
    Inputs,
    /// With shadows, and with the lighting inputs if there are some.
    Shadows,
    /// With the light of the surroundings, and what the one before has if it is there.
    Surroundings,
}

impl Lighting {
    const ALL: [Self; 4] = [Self::Plain, Self::Inputs, Self::Shadows, Self::Surroundings];

    /// Those in one of two shaders that have the inputs in them.
    const fn is_far(self) -> bool {
        matches!(self, Self::Shadows | Self::Surroundings)
    }
}

/// A way to draw an object besides those of [`TypePasses`](crate::pipelines::TypePasses).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Extra {
    Masked {
        lighting: Lighting,
        ids: bool,
    },
    /// An opaque one that shadows fall on.
    Shadowed {
        fade: bool,
        ids: bool,
    },
    /// An opaque one in the light of the surroundings.
    Surrounded {
        fade: bool,
        ids: bool,
    },
    Blended {
        shadows: bool,
        unlit: bool,
    },
    BlendedSurrounded,
    BlendedIds,
    MaskedDepth,
    /// The depth prepass with normals.
    Normals {
        cut: NormalsCut,
    },
    /// [`DebugView::Shadows`](crate::DebugView::Shadows): only of the built-in material.
    ShadowLight,
    /// What a material says, for the debug views: only of the built-in ones.
    Value(MaterialValue),
    /// One in the light of the surroundings, by a finer shader (DECISIONS.md #198). While it is not there, the
    /// object is drawn as without.
    Fine {
        fine: Fine,
        form: Form,
        ids: bool,
    },
}

/// What a finer shader has in it: those with reflection probes before the same without.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fine {
    /// [`PbrTier::High`](crate::PbrTier::High) with patterns of lights and probes.
    HighProbes,
    /// The same with the layers of a material: only of the built-in one with maps.
    LayersProbes,
    /// [`PbrTier::Medium`](crate::PbrTier::Medium) with patterns of lights and probes.
    Probes,
    High,
    Layers,
    Patterns,
}

impl Fine {
    const ALL: [Self; 6] = [
        Self::HighProbes,
        Self::LayersProbes,
        Self::Probes,
        Self::High,
        Self::Layers,
        Self::Patterns,
    ];

    /// The same without probes, for one with them.
    pub(crate) const fn without_probes(self) -> Option<Self> {
        Some(match self {
            Self::HighProbes => Self::High,
            Self::LayersProbes => Self::Layers,
            Self::Probes => Self::Patterns,
            _ => return None,
        })
    }
}

/// How [`Extra::Fine`] draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    Whole,
    Fade,
    Masked,
    /// Never with ids.
    Blended,
}

/// Which pixels [`Extra::Normals`] leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NormalsCut {
    None,
    Fade,
    Mask,
}

/// What [`Extra::Value`] shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MaterialValue {
    Albedo,
    Roughness,
    Metallic,
    MipLevel,
}

impl MaterialValue {
    const ALL: [Self; 4] = [
        Self::Albedo,
        Self::Roughness,
        Self::Metallic,
        Self::MipLevel,
    ];

    pub(crate) const fn of(view: DebugView) -> Option<Self> {
        Some(match view {
            DebugView::Albedo => Self::Albedo,
            DebugView::Roughness => Self::Roughness,
            DebugView::Metallic => Self::Metallic,
            DebugView::MipLevel => Self::MipLevel,
            _ => return None,
        })
    }

    pub(crate) const fn entry(self) -> &'static str {
        match self {
            Self::Albedo => "view_albedo",
            Self::Roughness => "view_roughness",
            Self::Metallic => "view_metallic",
            Self::MipLevel => "view_mip",
        }
    }
}

impl Extra {
    pub(crate) const COUNT: usize = 73;

    pub(crate) const fn at(self) -> usize {
        match self {
            Self::Masked { lighting, ids } => pair(lighting as usize, ids),
            Self::Shadowed { fade, ids } => pair(4, false).saturating_add(pair(fade as usize, ids)),
            Self::Surrounded { fade, ids } => {
                pair(6, false).saturating_add(pair(fade as usize, ids))
            }
            Self::Blended { shadows, unlit } => {
                pair(8, false).saturating_add(pair(shadows as usize, unlit))
            }
            Self::BlendedSurrounded => 20,
            Self::BlendedIds => 21,
            Self::MaskedDepth => 22,
            Self::Normals { cut } => 23usize.saturating_add(cut as usize),
            Self::ShadowLight => 26,
            Self::Value(value) => 27usize.saturating_add(value as usize),
            Self::Fine { fine, form, ids } => 31usize
                .saturating_add((fine as usize).saturating_mul(7))
                .saturating_add(pair(form as usize, ids)),
        }
    }

    pub(crate) fn all() -> impl Iterator<Item = Self> + Clone {
        let flags = [(false, false), (false, true), (true, false), (true, true)];
        let masked = Lighting::ALL
            .into_iter()
            .flat_map(|lighting| [false, true].map(|ids| Self::Masked { lighting, ids }));
        masked
            .chain(flags.map(|(fade, ids)| Self::Shadowed { fade, ids }))
            .chain(flags.map(|(fade, ids)| Self::Surrounded { fade, ids }))
            .chain(flags.map(|(shadows, unlit)| Self::Blended { shadows, unlit }))
            .chain([Self::BlendedSurrounded, Self::BlendedIds, Self::MaskedDepth])
            .chain(
                [NormalsCut::None, NormalsCut::Fade, NormalsCut::Mask]
                    .map(|cut| Self::Normals { cut }),
            )
            .chain([Self::ShadowLight])
            .chain(MaterialValue::ALL.map(Self::Value))
            .chain(Fine::ALL.into_iter().flat_map(|fine| {
                let forms = [Form::Whole, Form::Fade, Form::Masked];
                let forms = forms
                    .into_iter()
                    .flat_map(|form| [(form, false), (form, true)]);
                let forms = forms.chain([(Form::Blended, false)]);
                forms.map(move |(form, ids)| Self::Fine { fine, form, ids })
            }))
    }

    /// The place of the type's variant in [`VARIANTS`]; `None` for what the renderer's own depth shader
    /// draws.
    pub(crate) const fn variant(self, mode: Mode) -> Option<usize> {
        let medium = match self {
            Self::Masked {
                lighting: Lighting::Surroundings,
                ..
            }
            | Self::BlendedSurrounded => 20,
            Self::Surrounded { fade, .. } => 18usize.saturating_add(fade as usize),
            Self::Masked { lighting, .. } => 8usize.saturating_add(lighting as usize),
            Self::Shadowed { fade, .. } => 11usize.saturating_add(fade as usize),
            Self::Blended { shadows: true, .. } => 10,
            // The ids have no light, so there is no cheaper one.
            Self::Blended { .. } | Self::BlendedIds => 8,
            Self::ShadowLight => 11,
            Self::MaskedDepth | Self::Normals { .. } => return None,
            Self::Value(_) => return Some(24),
            Self::Fine { fine, form, .. } => {
                // Those with a pattern of holes and those that blend have the same shader.
                let form = match form {
                    Form::Whole => 0,
                    Form::Fade => 1,
                    Form::Masked | Form::Blended => 2,
                };
                let first = 25usize.saturating_add((fine as usize).saturating_mul(3));
                return Some(first.saturating_add(form));
            }
        };
        let low = mode.is_low() && !matches!(self, Self::BlendedIds);
        Some(if low {
            medium.saturating_add(if medium < 18 { 5 } else { 3 })
        } else {
            medium
        })
    }

    pub(crate) const fn lighting(self) -> Lighting {
        match self {
            Self::Masked { lighting, .. } => lighting,
            Self::Shadowed { .. } | Self::Blended { shadows: true, .. } | Self::ShadowLight => {
                Lighting::Shadows
            }
            Self::Surrounded { .. } | Self::BlendedSurrounded | Self::Fine { .. } => {
                Lighting::Surroundings
            }
            _ => Lighting::Plain,
        }
    }

    /// Whether the object is drawn as well without it, but with less light.
    const fn can_wait(self) -> bool {
        self.lighting().is_far()
    }

    /// What is drawn in the place of one with the surroundings, where they are missing.
    const fn without_surroundings(self) -> Option<Self> {
        Some(match self {
            Self::Masked {
                lighting: Lighting::Surroundings,
                ids,
            } => Self::Masked {
                lighting: Lighting::Shadows,
                ids,
            },
            Self::Surrounded { fade, ids } => Self::Shadowed { fade, ids },
            Self::BlendedSurrounded => Self::Blended {
                shadows: true,
                unlit: false,
            },
            _ => return None,
        })
    }

    /// The same with a finer shader, for one with the surroundings.
    pub(crate) const fn with(self, fine: Fine) -> Option<Self> {
        let (form, ids) = match self {
            Self::Surrounded { fade: false, ids } => (Form::Whole, ids),
            Self::Surrounded { fade: true, ids } => (Form::Fade, ids),
            Self::Masked {
                lighting: Lighting::Surroundings,
                ids,
            } => (Form::Masked, ids),
            Self::BlendedSurrounded => (Form::Blended, false),
            _ => return None,
        };
        Some(Self::Fine { fine, form, ids })
    }

    /// The same without probes, for a fine one with them.
    pub(crate) const fn without_probes(self) -> Option<Self> {
        let Self::Fine { fine, form, ids } = self else {
            return None;
        };
        match fine.without_probes() {
            Some(fine) => Some(Self::Fine { fine, form, ids }),
            None => None,
        }
    }

    /// What is drawn in the place of a fine one that is not there.
    const fn without_fine(self) -> Option<Self> {
        let Self::Fine { form, ids, .. } = self else {
            return None;
        };
        Some(match form {
            Form::Whole => Self::Surrounded { fade: false, ids },
            Form::Fade => Self::Surrounded { fade: true, ids },
            Form::Masked => Self::Masked {
                lighting: Lighting::Surroundings,
                ids,
            },
            Form::Blended => Self::BlendedSurrounded,
        })
    }
}

/// When an [`Extra`] is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum When {
    /// In this frame.
    Now,
    /// When the views get what they want.
    Soon,
    /// With settings that wait for it.
    Later,
}

/// An [`Extra`] for one vertex layout: whether compact, whether skinned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExtraOf {
    pub mode: Mode,
    pub layout: (bool, bool),
    pub extra: Extra,
}

/// Whose shader it is: 0 is the built-in material, 1 the one with maps, 2 that of impostors, then the types.
pub(crate) type Source = usize;
const BUILT_IN: Source = 0;
const WITH_MAPS: Source = 1;
const PICTURES: Source = 2;
/// The first of the types.
pub(crate) const TYPES: Source = 3;

/// The place of the number of a material type for what is drawn as a picture of its mesh (DECISIONS.md #205), and
/// that of the vertex layout, which it has none of.
pub(crate) const IMPOSTOR: u32 = u32::MAX;
pub(crate) const IMPOSTOR_LAYOUT: (bool, bool) = (true, false);

/// The source of a batch, by the number of its material type and whether it has maps.
pub(crate) const fn source(kind: u32, maps: bool) -> Source {
    match kind {
        0 => maps as usize,
        IMPOSTOR => PICTURES,
        _ => (kind as usize).saturating_add(TYPES - 1),
    }
}

/// The materials of the renderer, and what draws the pictures of far meshes.
const fn built_in(source: Source) -> Option<MaterialType> {
    Some(match source {
        BUILT_IN => MaterialType::new(&crate::SHADERS, "pragma::lit"),
        WITH_MAPS => MaterialType::new(&crate::SHADERS, "pragma::lit_maps").with_maps(),
        PICTURES => MaterialType::new(&crate::SHADERS, IMPOSTOR_ROOT).with_maps(),
        _ => return None,
    })
}

/// Places for each source.
const PLACES: usize = MODES.saturating_mul(LAYOUTS.len());

const fn pair(first: usize, second: bool) -> usize {
    first.saturating_mul(2).saturating_add(second as usize)
}

fn layout_at(layout: (bool, bool)) -> usize {
    LAYOUTS.iter().position(|of| *of == layout).unwrap_or(0)
}

const fn place(source: Source, mode: Mode, layout: usize) -> usize {
    source
        .saturating_mul(PLACES)
        .saturating_add(mode.index().saturating_mul(LAYOUTS.len()))
        .saturating_add(layout)
}

/// What a frame draws with.
#[derive(Debug, Clone, Copy)]
struct Row {
    pipelines: [Option<RenderPipeline>; Extra::COUNT],
    maps: bool,
    /// All that it needs is there: but for shadows, which may be missing.
    complete: bool,
}

impl Row {
    const EMPTY: Self = Self {
        pipelines: [None; Extra::COUNT],
        maps: false,
        complete: false,
    };
}

/// The pipelines of a frame, by [`place`].
#[derive(Debug, Default)]
pub(crate) struct ExtraPipelines {
    rows: Vec<Option<Row>>,
}

impl ExtraPipelines {
    fn row(&self, source: Source, mode: Mode, layout: (bool, bool)) -> Option<&Row> {
        self.rows
            .get(place(source, mode, layout_at(layout)))?
            .as_ref()
    }

    /// The pipeline of `extra` for a batch, and whether it takes the group with maps. A type that lacks
    /// something is drawn as built in, in all passes alike.
    pub(crate) fn pick(
        &self,
        (kind, maps): (u32, bool),
        mode: Mode,
        layout: (bool, bool),
        extra: Extra,
    ) -> Option<(RenderPipeline, bool)> {
        let own = self.row(source(kind, maps), mode, layout);
        // Nothing else draws an impostor.
        let row = match own.filter(|row| matches!(kind, 0 | IMPOSTOR) || row.complete) {
            Some(row) => row,
            None if kind == IMPOSTOR => return None,
            None => self.row(maps as usize, mode, layout)?,
        };
        Some((row.pipelines.get(extra.at()).copied().flatten()?, row.maps))
    }

    /// As [`pick`](Self::pick), of the shader of the batch alone.
    pub(crate) fn own(
        &self,
        (kind, maps): (u32, bool),
        mode: Mode,
        layout: (bool, bool),
        extra: Extra,
    ) -> Option<(RenderPipeline, bool)> {
        let row = self.row(source(kind, maps), mode, layout)?;
        Some((row.pipelines.get(extra.at()).copied().flatten()?, row.maps))
    }
}

#[derive(Debug, Clone, Copy, Default)]
enum Slot {
    #[default]
    Unknown,
    /// And whether it was asked for.
    Registered(PipelineKey, bool),
    /// The shader has no such variant, or a pipeline cannot be registered.
    Missing,
}

#[derive(Debug, Clone)]
struct Known {
    slots: [Slot; Extra::COUNT],
    /// What the views of this frame draw, and what they will when they get what they want.
    now: u128,
    soon: u128,
    /// What they will with the settings that wait for their pipelines.
    later: u128,
    /// Of those with the surroundings, the ones that shadows fall on.
    shadowed: u128,
    /// Of the fine ones, those where the scene has no surroundings.
    bare: u128,
    /// Which built-in materials stand in for the type: without maps, with.
    stand_ins: u8,
}

impl Default for Known {
    fn default() -> Self {
        Self {
            slots: [Slot::Unknown; Extra::COUNT],
            now: 0,
            soon: 0,
            later: 0,
            shadowed: 0,
            bare: 0,
            stand_ins: 0,
        }
    }
}

/// The extra pipelines of a scene, from their first use on.
#[derive(Debug, Default)]
pub(crate) struct Extras {
    /// By [`place`].
    known: Vec<Known>,
    /// The places with something to do in this frame.
    asked: Vec<usize>,
    /// The modes that a view waits for in vain without what is still missing.
    waiting: [bool; MODES],
    /// The modes in which something fine is on its way.
    coarse: [bool; MODES],
    /// Whether something for later is on its way.
    unprepared: bool,
}

impl Extras {
    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// At the start: registers what frames wait for in a scene with the built-in material and one sample: things
    /// with holes or that one sees through, shadows, and the light of surroundings.
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        pipelines: &Pipelines,
        inputs: bool,
    ) -> Result<(), RenderError> {
        self.reset();
        let mode = Mode::DEFAULT;
        let meshes = [BUILT_IN, WITH_MAPS]
            .into_iter()
            .flat_map(|of| LAYOUTS.map(|layout| (of, layout)));
        let pictures = enough_targets(cx.device()).is_ok();
        let pictures = pictures.then_some((PICTURES, IMPOSTOR_LAYOUT));
        for (from, layout) in meshes.chain(pictures) {
            let Some(kind) = built_in(from) else {
                continue;
            };
            let at = self.reserve(place(from, mode, layout_at(layout)))?;
            for extra in Extra::all() {
                let wanted = match extra {
                    Extra::Masked {
                        lighting: Lighting::Inputs,
                        ..
                    }
                    | Extra::Normals { .. } => inputs,
                    // The finer ones an object does without until they are there; the others are for looking
                    // into a scene.
                    Extra::Fine { .. } | Extra::ShadowLight | Extra::Value(_) => false,
                    // One without light has no shadows on it.
                    Extra::Blended { shadows, unlit } => !(shadows && unlit),
                    _ => true,
                };
                // The pipelines have to fit the device.
                let there = match extra.lighting() {
                    Lighting::Plain => true,
                    Lighting::Inputs => pipelines.scene.scene_with_inputs.is_some(),
                    Lighting::Shadows => pipelines.scene.scene_with_shadows.is_some(),
                    Lighting::Surroundings => pipelines.scene.scene_with_surroundings.is_some(),
                };
                // A picture is drawn as something with holes.
                let holes = matches!(
                    extra,
                    Extra::Masked { .. }
                        | Extra::MaskedDepth
                        | Extra::Normals {
                            cut: NormalsCut::Mask
                        }
                );
                if !(wanted && there) || from == PICTURES && !holes {
                    continue;
                }
                let of = ExtraOf {
                    mode,
                    layout,
                    extra,
                };
                let sides = (kind.two_sided, kind.maps);
                let made = pipelines.extra(of, kind.root, sides, &mut |root, defs, desc| {
                    cx.register_pipeline(root, defs, desc)
                });
                let slot = self.known.get_mut(at);
                let slot = slot.and_then(|known| known.slots.get_mut(extra.at()));
                if let (Some(slot), Some(key)) = (slot, optional(made)?) {
                    *slot = Slot::Registered(key, false);
                }
            }
        }
        Ok(())
    }

    /// Makes room for the place `at`, and says it again.
    fn reserve(&mut self, at: usize) -> Result<usize, RenderError> {
        if self.known.len() <= at {
            let end = at.saturating_add(1).next_multiple_of(PLACES);
            self.known
                .try_reserve(end.saturating_sub(self.known.len()))
                .map_err(|_| RenderError::out_of_memory(end))?;
            self.known.resize(end, Known::default());
        }
        Ok(at)
    }

    /// Whether a view that wants `mode` should stay as it is for now.
    pub(crate) fn waits_for(&self, mode: Mode) -> bool {
        self.waiting.get(mode.index()).copied().unwrap_or(false)
    }

    /// Whether something is drawn without its finer shader in the frame of the last
    /// [`settle`](Self::settle), as that is not there yet.
    pub(crate) fn is_coarse(&self, mode: Mode) -> bool {
        self.coarse.get(mode.index()).copied().unwrap_or(false)
    }

    /// Whether settings that wait for their pipelines still lack one of these.
    pub(crate) const fn is_unprepared(&self) -> bool {
        self.unprepared
    }

    /// Notes that a view draws something with `of`, or will.
    pub(crate) fn need(
        &mut self,
        (kind, maps): (u32, bool),
        of: ExtraOf,
        when: When,
    ) -> Result<(), RenderError> {
        let at = self.reserve(place(source(kind, maps), of.mode, layout_at(of.layout)))?;
        self.asked
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let Some(known) = self.known.get_mut(at) else {
            return Ok(());
        };
        if known.now | known.soon | known.later == 0 {
            self.asked.push(at);
        }
        let bit = 1u128.wrapping_shl(of.extra.at() as u32);
        known.stand_ins |= if maps { 2 } else { 1 };
        match when {
            When::Now => known.now |= bit,
            When::Soon => known.soon |= bit,
            When::Later => known.later |= bit,
        }
        Ok(())
    }

    /// As [`need`](Self::need) for one with the surroundings that shadows fall on: a type that lacks it still
    /// gets those.
    pub(crate) fn need_surrounded(
        &mut self,
        look: (u32, bool),
        of: ExtraOf,
        shadowed: bool,
        when: When,
    ) -> Result<(), RenderError> {
        self.need(look, of, when)?;
        let at = place(source(look.0, look.1), of.mode, layout_at(of.layout));
        if shadowed && let Some(known) = self.known.get_mut(at) {
            known.shadowed |= 1u128.wrapping_shl(of.extra.at() as u32);
        }
        Ok(())
    }

    /// As [`need`](Self::need) for a fine one in a scene without surroundings: what is drawn until it is there
    /// has none, and is asked for on its own.
    pub(crate) fn need_bare(&mut self, look: (u32, bool), of: ExtraOf) -> Result<(), RenderError> {
        self.need(look, of, When::Soon)?;
        let at = place(source(look.0, look.1), of.mode, layout_at(of.layout));
        if let Some(known) = self.known.get_mut(at) {
            known.bare |= 1u128.wrapping_shl(of.extra.at() as u32);
        }
        Ok(())
    }

    /// Finds or makes everything that was asked for since the last call. What the views draw now is
    /// compiled now. What they wait for is compiled on the renderer's threads for work in the background; without
    /// them here, one pipeline in a frame.
    pub(crate) fn settle(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        types: &mut MaterialTypes,
        out: &mut ExtraPipelines,
    ) -> Result<(), RenderError> {
        out.rows.clear();
        self.waiting = [false; MODES];
        self.coarse = [false; MODES];
        self.unprepared = false;
        if self.asked.is_empty() {
            return Ok(());
        }
        out.rows
            .try_reserve(self.known.len())
            .map_err(|_| RenderError::out_of_memory(self.known.len()))?;
        out.rows.resize(self.known.len(), None);
        // The types first: what they lack is drawn as built in.
        self.asked.sort_unstable();
        let mut budget = 1u32;
        while let Some(at) = self.asked.pop() {
            let source = at.div_euclid(PLACES);
            let mode = Mode::ALL
                .get(at.div_euclid(LAYOUTS.len()).rem_euclid(MODES))
                .copied()
                .unwrap_or_default();
            let layout = LAYOUTS
                .get(at.rem_euclid(LAYOUTS.len()))
                .copied()
                .unwrap_or((true, false));
            let Some(known) = self.known.get_mut(at) else {
                continue;
            };
            let (mut now, mut soon) = (
                std::mem::take(&mut known.now),
                std::mem::take(&mut known.soon),
            );
            let mut later = std::mem::take(&mut known.later);
            let mut shadowed = std::mem::take(&mut known.shadowed);
            let mut bare = std::mem::take(&mut known.bare);
            let of = match built_in(source) {
                Some(kind) => TypeSource::Package(kind),
                None => types.source(source),
            };
            let mut row = Row {
                maps: match &of {
                    TypeSource::Package(kind) => kind.maps,
                    TypeSource::Program { maps, .. } => *maps,
                    TypeSource::None => false,
                },
                complete: !matches!(of, TypeSource::None),
                ..Row::EMPTY
            };
            // The finest first, then those with the surroundings: what lacks them needs others.
            let rank = |extra: &Extra| match extra {
                Extra::Fine { .. } => 0,
                _ if extra.without_surroundings().is_some() => 1,
                _ => 2,
            };
            let ordered = (0..3).flat_map(|of| Extra::all().filter(move |extra| rank(extra) == of));
            for extra in ordered.clone() {
                let bit = 1u128.wrapping_shl(extra.at() as u32);
                if (now | soon) & bit == 0 {
                    continue;
                }
                let of_extra = ExtraOf {
                    mode,
                    layout,
                    extra,
                };
                let found = match &of {
                    TypeSource::None => None,
                    TypeSource::Program { .. } => types.extra(cx, pipelines, source, of_extra)?,
                    TypeSource::Package(kind) => {
                        let slots = &mut known.slots;
                        let Some(slot) = slots.get_mut(extra.at()) else {
                            continue;
                        };
                        if matches!(slot, Slot::Unknown) {
                            *slot = register(cx, pipelines, kind, of_extra)?;
                        }
                        match slot {
                            Slot::Registered(key, compiled) => {
                                let key = *key;
                                if let Some(executor) = cx.executor() {
                                    *compiled = *compiled
                                        || now & bit == 0 && cx.start_pipelines([key], executor)?;
                                } else if !*compiled && now & bit == 0 && budget > 0 {
                                    budget = 0;
                                    *compiled = true;
                                }
                                *compiled |= now & bit != 0;
                                if *compiled {
                                    // Nothing for one that was: but while shaders are loaded again.
                                    cx.compile_now([key])?;
                                    cx.pipeline(key, None)
                                } else {
                                    let fine = extra.without_fine().is_some();
                                    let waiting = if fine {
                                        &mut self.coarse
                                    } else {
                                        &mut self.waiting
                                    };
                                    if let Some(waiting) = waiting.get_mut(mode.index()) {
                                        *waiting = true;
                                    }
                                    None
                                }
                            }
                            _ => {
                                if source >= TYPES && now & bit != 0 && !extra.can_wait() {
                                    let what = "no variant with ALPHA: drawn as built in";
                                    cx.skipped(
                                        "material type",
                                        1,
                                        RenderError::invalid(kind.root, what),
                                    );
                                }
                                None
                            }
                        }
                    }
                };
                // Until the one with probes is there, or where a type has none, the same without them.
                let mut twin = false;
                if found.is_none()
                    && let Some(instead) = extra.without_probes()
                {
                    let has = |of: Extra| known.slots.get(of.at()).copied();
                    let made = matches!(has(instead), Some(Slot::Registered(_, true)));
                    let lacks = !matches!(has(extra), Some(Slot::Registered(..)));
                    let instead = 1u128.wrapping_shl(instead.at() as u32);
                    twin = made || lacks;
                    if made || lacks && now & bit != 0 {
                        now |= instead;
                    } else if lacks {
                        soon |= instead;
                    }
                    if twin && shadowed & bit != 0 {
                        shadowed |= instead;
                    }
                    if twin && bare & bit != 0 {
                        bare |= instead;
                    }
                }
                // What is there now is asked for only where the fine one is not: that never holds up a frame.
                if found.is_none()
                    && !twin
                    && bare & bit == 0
                    && let Some(instead) = extra.without_fine()
                {
                    let instead = 1u128.wrapping_shl(instead.at() as u32);
                    now |= instead;
                    if shadowed & bit != 0 {
                        shadowed |= instead;
                    }
                }
                if found.is_none()
                    && !twin
                    && shadowed & bit != 0
                    && let Some(instead) = extra.without_surroundings()
                {
                    let instead = 1u128.wrapping_shl(instead.at() as u32);
                    if now & bit != 0 {
                        now |= instead;
                    } else if !matches!(known.slots.get(extra.at()), Some(Slot::Registered(..))) {
                        soon |= instead;
                    }
                }
                row.complete &= found.is_some() || extra.can_wait() || now & bit == 0;
                if let Some(place) = row.pipelines.get_mut(extra.at()) {
                    *place = found;
                }
            }
            // The same for later: nothing is drawn with it yet, so it only has to be on its way.
            let mut lacks_later = false;
            for extra in ordered.take(if later == 0 { 0 } else { Extra::COUNT }) {
                let bit = 1u128.wrapping_shl(extra.at() as u32);
                if later & bit == 0 {
                    continue;
                }
                let of_extra = ExtraOf {
                    mode,
                    layout,
                    extra,
                };
                let there = match &of {
                    TypeSource::None => None,
                    TypeSource::Program { .. } => {
                        match types.extra(cx, pipelines, source, of_extra)? {
                            Some(_) => Some(true),
                            None => types.extra_waits(source, of_extra).then_some(false),
                        }
                    }
                    TypeSource::Package(kind) => {
                        let Some(slot) = known.slots.get_mut(extra.at()) else {
                            continue;
                        };
                        if matches!(slot, Slot::Unknown) {
                            *slot = register(cx, pipelines, kind, of_extra)?;
                        }
                        match (slot, cx.executor()) {
                            (Slot::Registered(key, compiled), Some(executor)) => {
                                *compiled = *compiled || cx.start_pipelines([*key], executor)?;
                                Some(*compiled)
                            }
                            _ => None,
                        }
                    }
                };
                self.unprepared |= there == Some(false);
                if there.is_none() {
                    let instead = extra
                        .without_probes()
                        .or(extra.without_fine())
                        .or(extra.without_surroundings());
                    if let Some(instead) = instead {
                        later |= 1u128.wrapping_shl(instead.at() as u32);
                    } else {
                        lacks_later |= !extra.can_wait();
                    }
                }
            }
            let stand_ins = std::mem::take(&mut known.stand_ins);
            if now | soon != 0
                && let Some(place) = out.rows.get_mut(at)
            {
                *place = Some(row);
            }
            if row.complete && !lacks_later || source < TYPES {
                continue;
            }
            for extra in Extra::all() {
                let bit = 1u128.wrapping_shl(extra.at() as u32);
                let when = if now & bit != 0 && !row.complete {
                    When::Now
                } else if later & bit != 0 && lacks_later {
                    When::Later
                } else {
                    continue;
                };
                let of = ExtraOf {
                    mode,
                    layout,
                    extra,
                };
                for maps in [false, true] {
                    if stand_ins & (if maps { 2 } else { 1 }) != 0 {
                        self.need((0, maps), of, when)?;
                    }
                }
            }
            self.asked.sort_unstable();
        }
        Ok(())
    }
}

/// Registers the pipeline of a type from a package. Without a variant for the tier `Low` that for `Medium`.
fn register(
    cx: &mut PrepareContext<'_>,
    pipelines: &Pipelines,
    kind: &MaterialType,
    of: ExtraOf,
) -> Result<Slot, RenderError> {
    let mut of = of;
    if let Some(at) = of.extra.variant(of.mode) {
        let has = |cx: &PrepareContext<'_>, at: usize| {
            cx.shader_code(kind.root, &defs_of(kind.root, at)).is_ok()
        };
        if !has(cx, at) {
            if medium_variant(at) == at || !has(cx, medium_variant(at)) {
                return Ok(Slot::Missing);
            }
            of.mode = of.mode.medium();
        }
    }
    let sides = (kind.two_sided, kind.maps);
    let made = pipelines.extra(of, kind.root, sides, &mut |root, defs, desc| {
        cx.register_pipeline(root, defs, desc)
    });
    match made {
        Ok(key) => Ok(Slot::Registered(key, false)),
        Err(error) if error.is_device_lost() => Err(error),
        Err(error) => {
            cx.skipped("pipeline", 1, error);
            Ok(Slot::Missing)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::VARIANTS;

    #[test]
    fn every_extra_has_its_own_place_and_its_variant_says_what_it_is() {
        let all: Vec<_> = Extra::all().collect();
        assert_eq!(all.len(), Extra::COUNT);
        for (at, extra) in all.into_iter().enumerate() {
            assert_eq!(extra.at(), at, "{extra:?}");
            for mode in Mode::ALL {
                let Some(variant) = extra.variant(mode) else {
                    continue;
                };
                let has = |name| VARIANTS[variant].iter().any(|(of, _)| *of == name);
                let value = matches!(extra, Extra::Value(_));
                let fine = extra.without_fine().is_some();
                let low = mode.is_low() && extra != Extra::BlendedIds && !value && !fine;
                assert_eq!(has("TIER_LOW"), low, "{extra:?}");
                assert_eq!(has("VIEWS"), value);
                let surrounded = extra.lighting() == Lighting::Surroundings;
                assert_eq!(has("SURROUNDINGS"), surrounded);
                assert_eq!(has("SHADOWS"), extra.lighting().is_far());
                let instead = extra.without_surroundings();
                let coarse = extra.without_fine();
                assert_eq!(instead.is_some(), surrounded && coarse.is_none());
                if let Extra::Fine { fine, .. } = extra {
                    let coarse = coarse.unwrap();
                    assert_eq!(coarse.with(fine), Some(extra));
                    let plain = fine.without_probes().unwrap_or(fine);
                    assert_eq!(has("PROBES"), plain != fine);
                    assert_eq!(has("LAYERS"), plain == Fine::Layers);
                    assert_eq!(has("PATTERNS"), fine == Fine::Patterns);
                    assert_eq!(has("TIER_HIGH"), plain != Fine::Patterns);
                    let of = coarse.variant(mode.medium()).unwrap();
                    let without: Vec<_> = VARIANTS[variant]
                        .iter()
                        .filter(|(name, _)| {
                            !matches!(*name, "TIER_HIGH" | "LAYERS" | "PATTERNS" | "PROBES")
                        })
                        .copied()
                        .collect();
                    assert_eq!(without, VARIANTS[of]);
                }
                assert_eq!(
                    has("TIER_HIGH") || has("PATTERNS") || has("PROBES"),
                    coarse.is_some()
                );
                assert!(instead.is_none_or(|of| of.lighting() == Lighting::Shadows));
                assert_eq!(has("INPUTS"), extra.lighting() == Lighting::Inputs);
                // The view of shadows finds the holes in the depth.
                let solid = matches!(
                    extra,
                    Extra::Shadowed { .. }
                        | Extra::Surrounded { .. }
                        | Extra::ShadowLight
                        | Extra::Fine {
                            form: Form::Whole | Form::Fade,
                            ..
                        }
                );
                let solid = solid || value;
                assert_eq!(has("ALPHA"), !solid);
                let medium = extra.variant(mode.medium()).unwrap();
                assert_eq!(medium_variant(variant), medium);
            }
        }
        for at in 0..8 {
            assert_eq!(medium_variant(at), at & 3);
        }
    }
}
